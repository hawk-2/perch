//! What players could be heard doing. The rules are in `docs/findings.md`.
//!
//! The replay records every step, jump and landing the game played aloud, so these aren't guessed
//! from speed. How far each one carries isn't in the replay, and the game doesn't publish it.

use crate::{
    combat::Shot,
    ground::units,
    insights::{gun, Inputs},
    model::{integer, position, text, timestamp, Event, Id, Parsed, Players},
};
use std::collections::{BTreeMap, BTreeSet};

/// How far footsteps carry, in units. Published guesses run from 30 m to 50 m. This is the lowest,
/// so an enemy inside it could very likely hear them.
pub const EARSHOT: f64 = 3000.0;

/// Steps are counted in stretches this long, and it takes this many to be noticed.
pub const STRETCH_MS: i64 = 500;
pub const STRETCHES: usize = 3;

/// The steps positions are read on: the rows every browser upload keeps.
const GRID_MS: i64 = 125;

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub enum Kind {
    Step,
    Jump,
    Land,
    Ability,
    Shot,
}

#[derive(Clone, Copy, Debug)]
pub struct Sound {
    pub t: i64,
    pub kind: Kind,
}

impl Sound {
    /// The time to read positions at for it.
    pub fn at(&self) -> i64 {
        self.t.div_euclid(GRID_MS) * GRID_MS
    }
}

/// Every sound each player made, in order.
pub struct Noise {
    by: BTreeMap<Id, Vec<Sound>>,
    /// Whether the parser recorded footsteps. Older output doesn't have them.
    pub known: bool,
}

impl Noise {
    pub fn new(parsed: &Parsed, players: &Players, shots: &[Shot]) -> Self {
        let mut by: BTreeMap<Id, Vec<Sound>> = BTreeMap::new();
        let mut add = |id: Option<Id>, t, kind| {
            if let Some(id) = id {
                by.entry(id).or_default().push(Sound { t, kind });
            }
        };
        let owner = |e: &Event| {
            let body = integer(&e["character_net_guid"])?;
            players.owners.get(&body).copied()
        };
        let mut known = false;
        for e in parsed.events("valorant_noise") {
            let kind = match text(&e["kind"]) {
                Some("step") => Kind::Step,
                Some("jump") => Kind::Jump,
                Some("land") => Kind::Land,
                _ => continue,
            };
            known = true;
            add(owner(e), timestamp(e), kind);
        }
        for e in parsed.events("valorant_ability_cast") {
            add(owner(e), timestamp(e), Kind::Ability);
        }
        for shot in shots {
            if gun(&shot.e["weapon"]).is_some_and(|gun| gun != "Melee") {
                add(shot.shooter, shot.t, Kind::Shot);
            }
        }
        for sounds in by.values_mut() {
            sounds.sort_by_key(|s| (s.t, s.kind));
        }
        Self { by, known }
    }

    /// The sounds a player made from one time up to, and not at, another.
    pub fn between(&self, id: Id, from: i64, to: i64) -> &[Sound] {
        let all = self.by.get(&id).map_or(&[][..], Vec::as_slice);
        let first = all.partition_point(|s| s.t < from);
        let last = all.partition_point(|s| s.t < to);
        &all[first..last.max(first)]
    }

    /// The sounds one player made within earshot of another, without gunshots, which carry across
    /// the map. Walls don't count: the game plays footsteps through them.
    pub fn heard(&self, input: &Inputs, maker: Id, by: Id, from: i64, to: i64) -> Vec<Sound> {
        let (Some(theirs), Some(ears)) = (input.tracks.get(&maker), input.tracks.get(&by)) else {
            return Vec::new();
        };
        let near = |t: i64| units(position(theirs, t), position(ears, t)) <= EARSHOT;
        let sounds = self.between(maker, from, to).iter().copied();
        sounds
            .filter(|s| s.kind != Kind::Shot && near(s.at()))
            .collect()
    }
}

/// How long one player could hear another's steps in a stretch of time, in milliseconds. Zero when
/// it was too short to be noticed.
pub fn heard_steps(input: &Inputs, maker: Id, by: Id, from: i64, to: i64) -> i64 {
    let sounds = input.noise.heard(input, maker, by, from, to);
    let steps = sounds.iter().filter(|s| s.kind != Kind::Ability);
    let stretches: BTreeSet<_> = steps.map(|s| s.t.div_euclid(STRETCH_MS)).collect();
    if stretches.len() < STRETCHES {
        return 0;
    }
    stretches.len() as i64 * STRETCH_MS
}
