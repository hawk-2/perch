//! A stretch a player spent away from the team, and what they got out of it. `gyre` finds the
//! lurks; the rules are in `docs/findings.md`.

use crate::{
    ground::units,
    habits::{alive_before, apart as metres_apart},
    insights::Inputs,
    model::{aim, nearest, position, Id, Point},
    noise::{Kind as Noise, Sound},
    story::{team, Kind, Story},
    watch::HALF_VIEW_DEG,
};

/// Fewer steps than this, about a second of running, are easy to miss. One jump isn't.
pub const STEPS: usize = 3;
/// How often movement and sight are read inside a lurk.
pub const FINE_MS: i64 = 250;
/// Noise and enemy sightings this long before the end of a lurk can have cost it.
pub const NOISE_MS: i64 = 10_000;
/// An enemy saw the lurker for this long, before the fight began.
pub const SPOTTED_MS: i64 = 500;
/// Health and shield taken off enemies that make time alone worth it: a third of what a player with
/// full shields has.
const HURT: f64 = 50.0;
/// An enemy this close to a lurker was kept from the team, if every teammate of the lurker was
/// further than `CLOSE_M` from them, and `CLOSER` times as far as the lurker.
const CLOSE_M: f64 = 20.0;
const CLOSER: f64 = 1.5;
const PULL_M: f64 = 30.0;
/// An enemy who went further from the lurker than this after noticing them wasn't kept.
const LEFT_M: f64 = 5.0;

/// An enemy who knew of a player and stayed near them while the rest of the team fought.
pub struct Pull {
    pub enemy: Id,
    /// When the team fought.
    pub t: i64,
    /// Whether they had heard the player. Otherwise they saw them.
    pub heard: bool,
}

/// What a player got out of being away from the team.
pub struct Impact {
    pub kills: usize,
    pub damage: f64,
    /// Each enemy once, the first time.
    pub pulled: Vec<Pull>,
}

impl Impact {
    pub fn any(&self) -> bool {
        self.kills > 0 || self.damage >= HURT || !self.pulled.is_empty()
    }
}

/// Whether one player has another in view and near the middle of the screen.
fn sees(input: &Inputs, id: Id, target: Id, t: i64) -> bool {
    let (Some(mine), Some(theirs)) = (input.tracks.get(&id), input.tracks.get(&target)) else {
        return false;
    };
    let (Some(sample), Some(walls)) = (nearest(mine, t), input.walls) else {
        return false;
    };
    let mut eye = sample.position;
    eye.z += input.stances.eye_height(mine, sample.t);
    let head = input.stances.head(theirs, t);
    let level = Point { z: eye.z, ..head };
    let aimed = aim(sample.yaw, 0.0, eye, level);
    aimed.is_some_and(|error| error[0] <= HALF_VIEW_DEG) && walls.clear(eye, head)
}

/// What a player did between two times, while the team was somewhere else.
pub fn impact(input: &Inputs, story: &Story, id: Id, from: i64, to: i64) -> Impact {
    let side = team(input, id);
    let foe = |other: Id| team(input, other) != side;
    let during = from..=to;
    let kills = story
        .moments
        .iter()
        .filter(|m| m.kind == Kind::Kill && m.player == Some(id) && m.victim.is_some_and(foe));
    let hurt = input.damage.iter();
    let hurt = hurt.filter(|d| d.attacker == id && during.contains(&d.t) && foe(d.victim));
    let mut pulled: Vec<Pull> = Vec::new();
    for fight in story.moments.iter().filter(|m| during.contains(&m.t)) {
        let (Kind::Kill, Some(killer), Some(victim)) = (fight.kind, fight.player, fight.victim)
        else {
            continue;
        };
        let t = fight.t;
        let alive = alive_before(story, t);
        // Someone else's fight, while the player could still be one enemy's worry.
        if killer == id || victim == id || !alive.contains(&id) || foe(killer) == foe(victim) {
            continue;
        }
        for &enemy in alive.iter().filter(|&&other| foe(other)) {
            if enemy == killer || enemy == victim || pulled.iter().any(|p| p.enemy == enemy) {
                continue;
            }
            let away = |who: Id| metres_apart(input, who, enemy, t);
            let Some(mine) = away(id).filter(|&m| m <= PULL_M) else {
                continue;
            };
            // Someone about as close to a teammate is in the team's fight, or about to be.
            let theirs = CLOSE_M.max(mine * CLOSER);
            let mut mates = alive.iter().filter(|&&m| m != id && !foe(m));
            if mates.any(|&mate| away(mate).is_some_and(|m| m <= theirs)) {
                continue;
            }
            let since = from.max(t - NOISE_MS);
            let sounds = input.noise.heard(input, id, enemy, since, t);
            let heard = loud(&sounds).then(|| sounds[0].at());
            let seen: Vec<_> = grid(since, t, FINE_MS)
                .filter(|&t| sees(input, enemy, id, t))
                .collect();
            let seen = (seen.len() as i64 * FINE_MS >= SPOTTED_MS).then(|| seen[0]);
            let Some(knew) = heard.into_iter().chain(seen).min() else {
                continue;
            };
            let here = position(&input.tracks[&id], t);
            let gap = |t: i64| units(position(&input.tracks[&enemy], t), here) / 100.0;
            if gap(t) <= gap(knew) + LEFT_M {
                pulled.push(Pull {
                    enemy,
                    t,
                    heard: heard == Some(knew),
                });
            }
        }
    }
    Impact {
        kills: kills.filter(|m| during.contains(&m.t)).count(),
        damage: hurt.map(|d| d.lost).fold(0.0, |sum, lost| sum + lost),
        pulled,
    }
}

/// One player away from the team, from one time to another.
pub struct Lurk<'a> {
    pub story: &'a Story,
    pub player: Id,
    pub from: i64,
    pub to: i64,
}

impl Lurk<'_> {
    pub fn covers(&self, player: Id, t: i64) -> bool {
        self.player == player && (self.from..=self.to).contains(&t)
    }
}

/// Times from the first to the last, `step` apart.
pub fn grid(from: i64, to: i64, step: i64) -> impl Iterator<Item = i64> {
    (from.div_euclid(step)..=to.div_euclid(step))
        .map(move |i| i * step)
        .filter(move |&t| t >= from)
}

/// Whether sounds are enough to notice.
pub fn loud(sounds: &[Sound]) -> bool {
    sounds.len() >= STEPS || sounds.iter().any(|s| s.kind != Noise::Step)
}
