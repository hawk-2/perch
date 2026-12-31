//! Traps and sensors a team left behind to watch a way in, and whether they caught an enemy who
//! came past. Places and times are recorded in the replay. The rules are in `docs/findings.md`.

use crate::{
    ground::units,
    model::{integer, position, Id, Point},
    story::{parse_pid, team, Story},
    watch::Watch,
};
use serde_json::Value;

/// How often an enemy's place is read. The rows every browser upload keeps.
const STEP_MS: i64 = 125;
/// A trap this close to where an enemy walked was on their way, in units.
const HERE: f64 = 400.0;
/// Going off this close to them, it was them. It reaches further than the trap itself.
const CAUGHT: f64 = 800.0;
/// Past this, it was watching somewhere else.
const ELSEWHERE: f64 = 1500.0;

/// Abilities that stay and watch, with what going off leaves behind as an item of its own. Without
/// one, the replay doesn't say whether it noticed anyone.
const GUARDS: [(&str, Option<&str>); 8] = [
    ("Sonic Sensor", Some("blast")),
    ("Trademark", Some("field")),
    ("Chokehold", Some("field")),
    ("Shear", Some("barrier")),
    ("Trapwire", None),
    ("Alarmbot", None),
    ("Turret", None),
    ("Spycam", None),
];

/// What one trap did about an enemy, the most telling first.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Watched {
    /// It went off near them at this time.
    WentOff(i64),
    /// They walked right by it and it stayed quiet.
    Missed,
    /// They walked right by it. Whether it noticed isn't recorded.
    Passed,
    /// It was somewhere else.
    Elsewhere,
}

/// "a Trapwire", "an Alarmbot".
pub fn with_article(name: &str) -> String {
    let vowel = name.starts_with(['A', 'E', 'I', 'O', 'U']);
    format!("{} {name}", if vowel { "an" } else { "a" })
}

pub struct Trap {
    pub owner: Id,
    pub ability: &'static str,
    pub at: Point,
    pub watched: Watched,
}

/// A team's traps while an enemy was on the move from one time to another, most telling first.
pub fn traps(
    watch: &Watch,
    utility: &Value,
    story: &Story,
    side: &str,
    enemy: Id,
    (from, to): (i64, i64),
) -> Vec<Trap> {
    let input = watch.input;
    let Some(track) = input.tracks.get(&enemy) else {
        return Vec::new();
    };
    let items = utility["items"].as_array().map_or(&[][..], Vec::as_slice);
    let time = |item: &Value, name: &str| integer(&item[name]);
    let mut found = Vec::new();
    let mut near = false;
    for item in items {
        let guard = GUARDS.iter().find(|(name, _)| item["ability"] == *name);
        let (Some(&(ability, effect)), Some(owner), Some(at), Some(start), Some(end)) = (
            guard,
            item["player_id"].as_str().and_then(parse_pid),
            Point::from_json(&item["at"]),
            time(item, "start_ms"),
            time(item, "end_ms"),
        ) else {
            continue;
        };
        let stays = item["kind"] == "trap" || item["kind"] == "summon";
        let ours = input.players.by_id.contains_key(&owner) && team(input, owner) == side;
        // Placed in this round, which can be before the barriers drop, and there as they came.
        let begun = input.rounds.iter().find(|r| r.number == story.number);
        let this_round = begun.is_some_and(|r| start >= r.start);
        if !stays || !ours || !this_round || start >= to || end < from {
            continue;
        }
        let far = |t: i64| units(position(track, t), at);
        let went_off = effect.and_then(|kind| {
            items
                .iter()
                .filter(|e| {
                    e["kind"] == kind
                        && e["ability"] == ability
                        && e["player_id"] == item["player_id"]
                })
                .filter(|e| Point::from_json(&e["at"]).is_some_and(|p| units(p, at) <= HERE))
                .filter_map(|e| time(e, "start_ms"))
                .find(|t| (from..to).contains(t) && far(t / STEP_MS * STEP_MS) <= CAUGHT)
        });
        let times = start.max(from).div_euclid(STEP_MS) + 1..=end.min(to).div_euclid(STEP_MS);
        let closest = times
            .map(|i| far(i * STEP_MS))
            .fold(f64::INFINITY, f64::min);
        let watched = match went_off {
            Some(t) => Watched::WentOff(t),
            None if closest <= HERE && effect.is_some() => Watched::Missed,
            None if closest <= HERE => Watched::Passed,
            None if closest > ELSEWHERE && closest.is_finite() => Watched::Elsewhere,
            // Close, but not clearly on their way.
            None => {
                near |= closest.is_finite();
                continue;
            }
        };
        found.push(Trap {
            owner,
            ability,
            at,
            watched,
        });
    }
    // With one nearby, that another was elsewhere explains nothing.
    found.retain(|trap| !(near && trap.watched == Watched::Elsewhere));
    found.sort_by_key(|trap| match trap.watched {
        Watched::WentOff(t) => (0, -t),
        Watched::Missed => (1, 0),
        Watched::Passed => (2, 0),
        Watched::Elsewhere => (3, 0),
    });
    found
}
