//! `terrain.json`: how high the floor is, worked out from where players walked.
//!
//! The viewer builds a stand-in 3D map for the duels from this and the minimap. Nothing here
//! comes from the game's files, so it can be published where extracted geometry can't.

use crate::{
    combat::Kill,
    model::{nearest, round_at, Id, Round, Sample, Stances, Tracks},
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The floor's height below a standing player's recorded position.
const POSITION_ABOVE_FLOOR: f64 = 100.0;
/// Crouching lowers the position by 20 while the eye drops 18.
const POSITION_DROP_PER_EYE: f64 = 20.0 / 18.0;
const EYE_STANDING: f64 = 76.0;
const CELL: f64 = 100.0;
/// Players with no body are parked 500 m below the map.
const LOWEST: f64 = -10_000.0;

fn floor(track: &[Sample], sample: &Sample, stances: &Stances) -> f64 {
    let dropped = (EYE_STANDING - stances.eye_height(track, sample.t)) * POSITION_DROP_PER_EYE;
    sample.position.z - POSITION_ABOVE_FLOOR + dropped
}

/// Floor heights on a 1 m grid, for the cells someone stood in. `step` is the sampling interval.
///
/// Jumps, boosts and falls put players above the floor and nothing puts them below it, so each
/// cell takes a low percentile of the heights seen. Where one walkway crosses another, that's
/// the lower one.
///
/// Time after a player's death in a round is skipped: a dead player's recorded position is their
/// spectator camera.
pub fn build(
    tracks: &Tracks,
    moving: &BTreeSet<Id>,
    stances: &Stances,
    kills: &[Kill],
    rounds: &[Round],
    step: i64,
) -> Value {
    let round_start = |t| round_at(rounds, t).map_or(0, |r| r.start);
    let mut deaths: BTreeMap<Id, Vec<i64>> = BTreeMap::new();
    for kill in kills {
        if let Some(victim) = kill.victim {
            deaths.entry(victim).or_default().push(kill.t);
        }
    }
    for times in deaths.values_mut() {
        times.sort_unstable();
    }
    let mut cells: BTreeMap<(i64, i64), Vec<f64>> = BTreeMap::new();
    for id in moving {
        let track = &tracks[id];
        let Some(last) = track.last() else { continue };
        let deaths = deaths.get(id).map_or(&[][..], Vec::as_slice);
        let dead = |t| {
            let last = deaths[..deaths.partition_point(|&d| d <= t)].last();
            last.is_some_and(|&d| d >= round_start(t))
        };
        for t in (0..=last.t).step_by(step as usize) {
            let sample = nearest(track, t).filter(|s| s.position.z > LOWEST && !dead(t));
            if let Some(s) = sample {
                let cell = |v: f64| (v / CELL).floor() as i64;
                cells
                    .entry((cell(s.position.x), cell(s.position.y)))
                    .or_default()
                    .push(floor(track, s, stances));
            }
        }
    }
    let (mut column, mut row, mut z) = (Vec::new(), Vec::new(), Vec::new());
    for ((x, y), mut heights) in cells {
        heights.sort_by(f64::total_cmp);
        column.push(x);
        row.push(y);
        z.push(heights[heights.len() / 5].round() as i64);
    }
    json!({"schema": "vra.terrain", "version": 1, "cell": CELL, "x": column, "y": row, "z": z})
}
