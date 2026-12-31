//! Where players stand and how they move: what only a replay shows.
//!
//! Positions are read on the 125 ms grid that `overview.json` uses, or within two seconds of a
//! shot. Those are the rows a browser upload keeps, so both kinds of upload give the same answer.

use crate::{
    combat::Shot,
    insights::{gun, Inputs},
    model::{aim, nearest, position, round, Id, Point, Sample},
    story::{per, team, Kind, Moment, Story, TRADE_MS},
};
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// A teammate further away than this can't answer a death in time.
pub const ALONE_M: f64 = 15.0;
/// Faster than this while shooting counts as moving, in metres a second.
/// A quarter of the 5.4 m/s a player runs with a rifle: the game's own dead zone for accuracy.
pub const MOVING_MPS: f64 = 1.35;
/// No map is this wide. A teammate further away is in another place, such as Iso's arena.
const OFF_MAP_M: f64 = 200.0;
/// A shot this close to the killer's head was meant for them, in degrees.
const AIMED_DEG: f64 = 10.0;
/// A shot after a pause this long opens a new burst.
const BURST_GAP_MS: i64 = 500;
/// The stretch before a shot that its speed is measured over.
const SPEED_WINDOW_MS: i64 = 60;
/// Deaths this close together are the same spot.
const SPOT_M: f64 = 6.0;
/// Guns that lose little by moving up close, within this many metres (docs/guns.md).
const SMGS: [&str; 2] = ["Spectre", "Stinger"];
const SMG_CLOSE_M: f64 = 15.0;
const STEP_MS: i64 = 125;
/// Teammate distance is averaged over one sample a second.
const SPACING_STEP_MS: i64 = 1000;
/// Further than this between two samples is a teleport or a respawn, not running.
const LONGEST_STEP_M: f64 = 2.5;

fn metres(a: Point, b: Point) -> f64 {
    let delta = a.minus(b);
    delta.dot(delta).sqrt() / 100.0
}

fn at(input: &Inputs, id: Id, t: i64) -> Option<Point> {
    Some(nearest(input.tracks.get(&id)?, t)?.position)
}

/// Who was alive just before a moment in the round.
pub fn alive_before(story: &Story, t: i64) -> BTreeSet<Id> {
    let mut alive = story.present.clone();
    for m in story.moments.iter().take_while(|m| m.t < t) {
        match (m.kind, m.victim) {
            (Kind::Revive, Some(id)) => {
                alive.insert(id);
            }
            (Kind::Kill | Kind::Death, Some(id)) => {
                alive.remove(&id);
            }
            _ => (),
        }
    }
    alive
}

/// Whether a player's team had more players alive just before a moment.
pub fn was_ahead(input: &Inputs, story: &Story, id: Id, t: i64) -> bool {
    let alive = alive_before(story, t);
    let mine = team(input, id);
    let ours = alive.iter().filter(|&&p| team(input, p) == mine).count();
    ours > alive.len() - ours && t <= story.end
}

/// Metres to the closest living teammate. `None` for the last one standing.
pub fn nearest_teammate(input: &Inputs, story: &Story, id: Id, t: i64) -> Option<f64> {
    let me = at(input, id, t)?;
    alive_before(story, t)
        .into_iter()
        .filter(|&other| other != id && team(input, other) == team(input, id))
        .filter_map(|other| Some(metres(me, at(input, other, t)?)))
        .filter(|&d| d < OFF_MAP_M)
        .min_by(f64::total_cmp)
}

/// How often it is checked whether a player is still alone.
const ALONE_STEP_MS: i64 = 500;

/// Whether no living teammate is close enough to answer for a player.
fn alone(input: &Inputs, story: &Story, id: Id, t: i64) -> bool {
    nearest_teammate(input, story, id, t).is_none_or(|away| away > ALONE_M)
}

/// Since when a player who is alone at `t` has been, in this round.
pub fn alone_since(input: &Inputs, story: &Story, id: Id, t: i64) -> i64 {
    let before = (1..).map(|i| t - i * ALONE_STEP_MS);
    before
        .take_while(|&t| t >= story.live && alone(input, story, id, t))
        .last()
        .unwrap_or(t)
}

/// Until when a player who is alone at `t` stays so, or the round ends.
pub fn alone_until(input: &Inputs, story: &Story, id: Id, t: i64) -> i64 {
    let after = (1..).map(|i| t + i * ALONE_STEP_MS);
    after
        .take_while(|&t| t <= story.end && alone(input, story, id, t))
        .last()
        .unwrap_or(t)
}

/// Metres between two players. `None` when one of them is off the map.
pub fn apart(input: &Inputs, a: Id, b: Id, t: i64) -> Option<f64> {
    Some(metres(at(input, a, t)?, at(input, b, t)?)).filter(|&d| d < OFF_MAP_M)
}

/// Whether a player is in Iso's arena: away from everyone but the one other player in it.
pub fn elsewhere(input: &Inputs, id: Id, t: i64) -> bool {
    let others = input.tracks.keys().filter(|&&other| other != id);
    let known: Vec<_> = others
        .filter(|&&other| at(input, other, t).is_some())
        .collect();
    let near = known
        .iter()
        .filter(|&&&other| apart(input, id, other, t).is_some());
    known.len() > 2 && near.count() <= 1
}

/// For each kill, find the victim's teammates who could have answered it and who tried.
pub fn answer(input: &Inputs, story: &mut Story) {
    for i in 0..story.moments.len() {
        let m = &story.moments[i];
        let (Kind::Kill, Some(killer), Some(victim)) = (m.kind, m.player, m.victim) else {
            continue;
        };
        let Some(place) = at(input, victim, m.t) else {
            continue;
        };
        let close = |id: Id| at(input, id, m.t).is_some_and(|p| metres(place, p) <= ALONE_M);
        let near: Vec<_> = alive_before(story, m.t)
            .into_iter()
            .filter(|&id| id != victim && team(input, id) == team(input, victim) && close(id))
            .collect();
        let window = m.t..=m.t + TRADE_MS;
        let first = input.shots.partition_point(|s| s.t < m.t);
        let shots = input.shots[first..]
            .iter()
            .take_while(|s| window.contains(&s.t));
        let tried = |id: Id| {
            let hit = |d: &crate::combat::Damage| {
                d.attacker == id && d.victim == killer && window.contains(&d.t)
            };
            input.damage.iter().any(hit)
                || shots
                    .clone()
                    .filter(|s| s.shooter == Some(id))
                    .any(|s| aimed_at(input, s, killer).is_some_and(|e| e <= AIMED_DEG))
        };
        let tried = near.iter().copied().filter(|&id| tried(id)).collect();
        story.moments[i].near = near;
        story.moments[i].tried = tried;
    }
}

/// Degrees between a shot's crosshair and a player's head.
fn aimed_at(input: &Inputs, shot: &Shot, target: Id) -> Option<f64> {
    let track = input.tracks.get(&target)?;
    nearest(track, shot.t)?;
    let view = &shot.e["view"];
    let eye = Point::from_json(&shot.e["eye"])?;
    let head = input.stances.head(track, shot.t);
    Some(aim(view["yaw"].as_f64()?, view["pitch"].as_f64()?, eye, head)?[0])
}

/// A place a player keeps dying in, with the deaths there.
pub struct Spot<'a> {
    pub centre: Point,
    pub side: String,
    pub deaths: Vec<(&'a Story, &'a Moment)>,
}

/// Places where a player died at least twice on the same side, busiest first.
pub fn death_spots<'a>(input: &Inputs, stories: &'a [Story], id: Id) -> Vec<Spot<'a>> {
    let mut left: Vec<_> = deaths(stories, id)
        .filter_map(|(s, m)| {
            let side = s.sides.get(team(input, id)).cloned().unwrap_or_default();
            Some((s, m, at(input, id, m.t)?, side))
        })
        .collect();
    let mut spots = Vec::new();
    loop {
        let near = |i: usize| -> Vec<usize> {
            let (_, _, centre, side) = &left[i];
            (0..left.len())
                .filter(|&j| left[j].3 == *side && metres(*centre, left[j].2) <= SPOT_M)
                .collect()
        };
        // The earliest death wins a tie, so the answer doesn't depend on order.
        let best = (0..left.len()).map(near).rev().max_by_key(Vec::len);
        let Some(members) = best.filter(|m| m.len() >= 2) else {
            break;
        };
        let count = members.len() as f64;
        let sum = |axis: fn(&Point) -> f64| {
            members.iter().map(|&i| axis(&left[i].2)).sum::<f64>() / count
        };
        spots.push(Spot {
            centre: Point {
                x: sum(|p| p.x),
                y: sum(|p| p.y),
                z: sum(|p| p.z),
            },
            side: left[members[0]].3.clone(),
            deaths: members.iter().map(|&i| (left[i].0, left[i].1)).collect(),
        });
        let mut i = 0;
        left.retain(|_| {
            i += 1;
            !members.contains(&(i - 1))
        });
    }
    spots
}

/// Deaths to an enemy in rounds the player took part in, with the round each came in.
pub fn deaths(stories: &[Story], id: Id) -> impl Iterator<Item = (&Story, &Moment)> {
    stories.iter().flat_map(move |s| {
        let moments = s.moments.iter();
        moments
            .filter(move |m| m.kind == Kind::Kill && m.victim == Some(id))
            .filter(move |_| s.present.contains(&id))
            .map(move |m| (s, m))
    })
}

pub fn positioning(input: &Inputs, stories: &[Story], id: Id) -> Value {
    let mut apart = Vec::new();
    let mut run = 0.0;
    let mut alive_ms = 0;
    // Without the barriers there is no telling the round from the buy phase before it.
    let there = |s: &&Story| s.present.contains(&id) && s.live_known;
    let mine: Vec<_> = stories.iter().filter(there).collect();
    for story in &mine {
        // Follow the player from the barriers dropping to their first death or the round's end.
        let died = story
            .moments
            .iter()
            .find(|m| m.is_death() && m.victim == Some(id));
        let until = died.map_or(story.end, |m| m.t).min(story.end);
        alive_ms += (until - story.live).max(0);
        let first = story.live.div_euclid(STEP_MS) + 1;
        let mut last = None;
        for t in (first..=until.div_euclid(STEP_MS)).map(|i| i * STEP_MS) {
            let here = at(input, id, t);
            if let (Some(a), Some(b)) = (last, here) {
                run += Some(metres(a, b))
                    .filter(|d| *d <= LONGEST_STEP_M)
                    .unwrap_or(0.0);
            }
            last = here;
            if t % SPACING_STEP_MS == 0 {
                apart.extend(nearest_teammate(input, story, id, t));
            }
        }
    }
    let killed: Vec<_> = deaths(stories, id).collect();
    let distances: Vec<_> = killed
        .iter()
        .filter_map(|(s, m)| nearest_teammate(input, s, id, m.t))
        .collect();
    let ranges = |mine: fn(&Moment) -> Option<Id>| -> Option<f64> {
        let all: Vec<_> = stories
            .iter()
            .flat_map(|s| &s.moments)
            .filter(|m| m.kind == Kind::Kill && mine(m) == Some(id))
            .filter_map(|m| {
                Some(metres(
                    at(input, m.player?, m.t)?,
                    at(input, m.victim?, m.t)?,
                ))
            })
            .collect();
        median(all).map(|v| round(v, 1))
    };
    let spots: Vec<_> = death_spots(input, stories, id)
        .iter()
        .map(|spot| {
            json!({"x": round(spot.centre.x, 0), "y": round(spot.centre.y, 0),
                "side": Some(&spot.side).filter(|s| !s.is_empty()), "deaths": spot.deaths.len(),
                "rounds": spot.deaths.iter().map(|(s, _)| s.number).collect::<Vec<_>>()})
        })
        .collect();
    json!({
        "teammate_m": per(apart.iter().sum(), apart.len()),
        "teammate_m_at_death": median(distances.clone()).map(|v| round(v, 1)),
        "deaths_alone": distances.iter().filter(|&&d| d > ALONE_M).count(),
        "deaths_with_teammates": distances.len(),
        "alive_s": per(alive_ms as f64 / 1000.0, mine.len()),
        "distance_m": per(run, mine.len()),
        "kill_range_m": ranges(|m| m.player), "death_range_m": ranges(|m| m.victim),
        "death_spots": spots,
    })
}

pub fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    let high = *values.get(mid)?;
    Some(if values.len() % 2 == 1 {
        high
    } else {
        (values[mid - 1] + high) / 2.0
    })
}

/// A gunshot with how the shooter was moving.
pub struct Step {
    pub t: i64,
    pub hit: bool,
    /// Metres a second over the ground.
    pub speed: f64,
    pub crouched: bool,
    /// The first shot of a burst.
    pub opening: bool,
}

/// Speed over the ground just before a shot, in metres a second.
pub fn speed(track: &[Sample], t: i64) -> Option<f64> {
    let from = t - SPEED_WINDOW_MS;
    // Both ends need a real sample: between far-apart rows a straight line says nothing.
    let close = |t: i64| nearest(track, t).filter(|s| s.t.abs_diff(t) <= SPEED_WINDOW_MS as u64);
    if close(from)?.character != close(t)?.character {
        return None;
    }
    let (a, b) = (position(track, from), position(track, t));
    Some((b.x - a.x).hypot(b.y - a.y) / 100.0 / (SPEED_WINDOW_MS as f64 / 1000.0))
}

/// Whether being on the move spoils a shot from this far away.
pub fn moving_costs(gun: &str, distance_m: f64) -> bool {
    gun != "Melee" && !(SMGS.contains(&gun) && distance_m <= SMG_CLOSE_M)
}

pub fn steps(input: &Inputs, id: Id) -> Vec<Step> {
    let Some(track) = input.tracks.get(&id) else {
        return Vec::new();
    };
    let mut last = i64::MIN / 2;
    input
        .shots
        .iter()
        .filter(|s| s.shooter == Some(id))
        .filter(|s| gun(&s.e["weapon"]).is_some_and(|gun| gun != "Melee"))
        .filter_map(|s| {
            let opening = s.t - last >= BURST_GAP_MS;
            last = s.t;
            s.contested.then_some(())?;
            Some(Step {
                opening,
                t: s.t,
                hit: s.hit,
                speed: speed(track, s.t)?,
                crouched: input.stances.name(track, s.t) == "crouch",
            })
        })
        .collect()
}

pub fn movement(input: &Inputs, id: Id) -> Value {
    let steps = steps(input, id);
    let group = |keep: &dyn Fn(&Step) -> bool| {
        let shots: Vec<_> = steps.iter().filter(|s| keep(s)).collect();
        let hits = shots.iter().filter(|s| s.hit).count();
        json!({"shots": shots.len(), "hits": hits, "accuracy": per(hits as f64, shots.len())})
    };
    let moving = steps.iter().filter(|s| s.speed > MOVING_MPS).count();
    let crouched = steps.iter().filter(|s| s.crouched).count();
    json!({
        "shots": steps.len(),
        "moving_rate": per(moving as f64, steps.len()),
        "crouched_rate": per(crouched as f64, steps.len()),
        "opening": {
            "still": group(&|s| s.opening && s.speed <= MOVING_MPS),
            "moving": group(&|s| s.opening && s.speed > MOVING_MPS),
        },
        "still": group(&|s| s.speed <= MOVING_MPS), "moving": group(&|s| s.speed > MOVING_MPS),
        "standing": group(&|s| !s.crouched), "crouched": group(&|s| s.crouched),
    })
}
