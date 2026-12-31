//! Every time a player was hit, with who could see what when it began.

use crate::{
    aim_metrics::Scene,
    ground::units,
    habits::alive_before,
    insights::Inputs,
    model::{aim_error, nearest, text, Id, Point},
    story::{duel_at, team, Kind, Story},
    watch::{Eye, Watch, HALF_VIEW_DEG},
};

/// Hits further apart than this belong to different fights.
const PAUSE_MS: i64 = 2000;
/// How far before the first hit the fight can have begun. Browser uploads keep every movement
/// row for 6.5 s before a hit, so this and `STEP_IN_MS` have to fit in that.
const LOOKBACK_MS: i64 = 5000;
/// The stretch before first sight that says who moved into it.
pub const STEP_IN_MS: i64 = 750;
/// Moving less than this, in units, is standing still.
const STILL: f64 = 75.0;
/// Moving further than this in that stretch is a teleport or a dash into view, not a walk.
const LEAP: f64 = 1000.0;
/// From here round to the back, a player can't be expected to see someone coming.
const BESIDE_DEG: f64 = 90.0;
/// Looking away for less than this isn't enough to be snuck up on.
const JUST_MS: i64 = 1000;

/// Someone who fired or was hit this close to a moment had a fight of their own.
pub const BUSY_MS: i64 = 2000;
/// A crosshair this close to where an enemy appears was already on the angle, in degrees.
pub const READY_DEG: f64 = 5.0;
/// How often sight is sampled inside a fight. A multiple of the 125 ms every upload keeps.
pub const STEP_MS: i64 = 125;
/// A second enemy has to watch the player for this long to count.
const CROSSFIRE_MS: i64 = 250;

/// A player's view of an opponent as the opponent first came into sight.
pub struct Sighting {
    pub seen: i64,
    pub eye: Eye,
    /// Where the opponent's head was.
    pub spot: Point,
    /// Degrees from the crosshair to it.
    pub off: f64,
    /// Whether the player walked into view. If not, the opponent came to them.
    pub stepped: bool,
    /// Whether the opponent had to move for the two to see each other.
    pub came: bool,
}

/// One player being hit by one opponent, from the side of the player who was hit.
pub struct Fight<'a> {
    pub story: &'a Story,
    pub player: Id,
    pub opponent: Id,
    pub duel: Option<usize>,
    pub first: Sighting,
    /// The first hit the player took, and when they died or were last hit.
    pub hit: i64,
    pub end: i64,
    pub died: bool,
    /// For a death, how the killer saw the player come into view.
    pub won: Option<Sighting>,
    /// Whether the opponent came to the player from outside their screen.
    pub snuck_up: bool,
}

/// Whether the opponent came to the player from outside their screen. When both were moving, it has
/// to be from beside or behind them: ahead of them it's a corner they walked into. Someone who was
/// looking there a moment ago knew about it.
fn sneaked(watch: &Watch, story: &Story, player: Id, first: &Sighting) -> bool {
    first.off > HALF_VIEW_DEG
        && (!first.stepped || (first.came && first.off >= BESIDE_DEG))
        && watch
            .last_look(story, player, first.spot, first.seen, JUST_MS)
            .is_none()
}

/// The other enemy the player was trading hits with as this one arrived.
pub fn other_fight(watch: &Watch, fight: &Fight) -> Option<Id> {
    let input = watch.input;
    let (me, enemy) = (fight.player, fight.opponent);
    let window = fight.first.seen - BUSY_MS..=fight.hit;
    let hits = input.damage.iter().filter(|d| window.contains(&d.t));
    hits.filter_map(|d| match (d.attacker, d.victim) {
        (a, v) if a == me => Some(v),
        (a, v) if v == me => Some(a),
        _ => None,
    })
    .rfind(|&other| other != enemy && other != me && team(input, other) != team(input, me))
}

pub fn agent(input: &Inputs, id: Id) -> String {
    let agent = &input.players.by_id[&id].agent;
    text(agent).unwrap_or("a teammate").to_owned()
}

/// Fights in the order they happened. Ones where the walls say the two never saw each other, such
/// as shots through a wall, are left out.
pub fn fights<'a>(watch: &Watch, scene: &Scene, stories: &'a [Story]) -> Vec<Fight<'a>> {
    let input = watch.input;
    let mut found = Vec::new();
    for story in stories {
        for (i, hit) in input.damage.iter().enumerate() {
            let (player, opponent) = (hit.victim, hit.attacker);
            if hit.t < story.live
                || hit.t > story.end
                || team(input, player) == team(input, opponent)
            {
                continue;
            }
            let same = |j: &usize| {
                let d = &input.damage[*j];
                (d.victim, d.attacker) == (player, opponent)
            };
            let earlier = (0..i).rev().find(same);
            if earlier.is_some_and(|j| {
                let d = &input.damage[j];
                hit.t - d.t <= PAUSE_MS && !d.killed
            }) {
                continue;
            }
            let mut last = i;
            for j in (i + 1..input.damage.len()).filter(same) {
                if input.damage[last].killed || input.damage[j].t - input.damage[last].t > PAUSE_MS
                {
                    break;
                }
                last = j;
            }
            let end = input.damage[last].t;
            let killed = |m: &&crate::story::Moment| {
                m.kind == Kind::Kill
                    && m.victim == Some(player)
                    && m.t >= hit.t - PAUSE_MS
                    && m.t <= end + PAUSE_MS
            };
            let death = story.moments.iter().find(killed);
            let died = death.is_some_and(|m| m.player == Some(opponent));
            // Someone else finished it. That fight has its own row.
            if death.is_some() && !died {
                continue;
            }
            let earliest = story.live.max(hit.t - LOOKBACK_MS);
            let see = |a, b| sighting(watch, scene, (a, b), hit.t, earliest);
            let Some(first) = see(player, opponent) else {
                continue;
            };
            found.push(Fight {
                story,
                player,
                opponent,
                duel: duel_at(input, player, opponent, hit.t),
                snuck_up: sneaked(watch, story, player, &first),
                first,
                hit: hit.t,
                end: death.map_or(end, |m| m.t),
                died,
                won: died.then(|| see(opponent, player)).flatten(),
            });
        }
    }
    found
}

fn sighting(
    watch: &Watch,
    scene: &Scene,
    (player, opponent): (Id, Id),
    t: i64,
    earliest: i64,
) -> Option<Sighting> {
    let seen = scene.first_sight(player, opponent, t, earliest)?;
    let eye = watch.eye(player, seen)?;
    let track = watch.input.tracks.get(&opponent)?;
    let spot = watch.input.stances.head(track, seen);
    let before = watch.eye(player, seen - STEP_IN_MS)?;
    let came_from = watch.input.stances.head(track, seen - STEP_IN_MS);
    let moved = units(before.at, eye.at);
    Some(Sighting {
        seen,
        eye,
        spot,
        off: off(eye, spot)?,
        stepped: moved >= STILL && !watch.walls.clear(before.at, spot),
        came: moved < LEAP
            && units(came_from, spot) >= STILL
            && !watch.walls.clear(eye.at, came_from),
    })
}

/// Degrees from the crosshair to a point.
pub fn off(eye: Eye, to: Point) -> Option<f64> {
    Some(aim_error(eye.yaw, eye.pitch, eye.at, to)?[0])
}

/// Whether one player had another in view and on screen.
pub fn watches(watch: &Watch, id: Id, target: Id, t: i64) -> bool {
    let track = &watch.input.tracks[&target];
    let Some(eye) = watch.eye(id, t).filter(|_| nearest(track, t).is_some()) else {
        return false;
    };
    let head = watch.input.stances.head(track, t);
    eye.on_screen(head) && watch.walls.clear(eye.at, head)
}

/// Every sampled time in a stretch, first to last.
pub fn grid(from: i64, to: i64) -> impl Iterator<Item = i64> {
    (from.div_euclid(STEP_MS)..=to.div_euclid(STEP_MS))
        .map(|i| i * STEP_MS)
        .filter(move |&t| t >= from)
}

/// The other team's players still alive.
pub fn enemies(watch: &Watch, story: &Story, id: Id, t: i64) -> Vec<Id> {
    let mine = team(watch.input, id);
    let mut all: Vec<_> = alive_before(story, t).into_iter().collect();
    all.retain(|&other| team(watch.input, other) != mine);
    all
}

/// The other enemies who had the player in view during a fight, and for how long, longest first.
pub fn watchers(watch: &Watch, fight: &Fight) -> Vec<(i64, Id)> {
    let (player, end) = (fight.player, fight.end);
    let times: Vec<_> = grid(fight.first.seen, end).collect();
    let watched = |id: Id| {
        let seen = times.iter().filter(|&&t| watches(watch, id, player, t));
        seen.count() as i64 * STEP_MS
    };
    let mut others: Vec<_> = enemies(watch, fight.story, player, end)
        .into_iter()
        .filter(|&id| id != fight.opponent)
        .map(|id| (watched(id), id))
        .filter(|&(ms, _)| ms >= CROSSFIRE_MS)
        .collect();
    others.sort_by_key(|&(ms, id)| (-ms, id));
    others
}
