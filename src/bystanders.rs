//! Everyone else who was there during a duel, so its 3D view and minimap can show them.
use crate::{
    combat::{Duel, Kill, Shot},
    model::*,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Nobody aims by these tracks, so they need fewer samples than the two in the duel.
const STEP_MS: i64 = 40;
/// Someone without a position for this long has left the match.
const LEFT_MS: i64 = 1000;

pub struct Bystanders {
    /// By player: when they died (false) or came back (true), in order.
    lives: BTreeMap<Id, Vec<(i64, bool)>>,
}

impl Bystanders {
    pub fn new(parsed: &Parsed, kills: &[Kill]) -> Self {
        let mut lives: BTreeMap<Id, Vec<(i64, bool)>> = BTreeMap::new();
        for (t, id) in kills.iter().filter_map(|k| Some((k.t, k.victim?))) {
            lives.entry(id).or_default().push((t, false));
        }
        for e in parsed.events("valorant_revive") {
            if let Some(id) = integer(&e["player_state_net_guid"]) {
                lives.entry(id).or_default().push((timestamp(e), true));
            }
        }
        for rows in lives.values_mut() {
            rows.sort_unstable();
        }
        Self { lives }
    }

    /// When a player was alive between two times of a round.
    fn alive(&self, id: Id, round_start: i64, start: i64, end: i64) -> Vec<[i64; 2]> {
        let rows = self.lives.get(&id).map_or(&[][..], Vec::as_slice);
        let mut since = Some(start);
        let mut spans = Vec::new();
        for &(t, back) in rows.iter().filter(|(t, _)| (round_start..=end).contains(t)) {
            if back {
                since = since.or(Some(t.max(start)));
            } else if let Some(from) = since.take() {
                if t > start {
                    spans.push([from, t]);
                }
            }
        }
        spans.extend(since.map(|from| [from, end]));
        spans
    }

    /// Every other player who was alive during a clip: who, where, what they held and when they lived.
    #[allow(clippy::too_many_arguments)]
    pub fn between(
        &self,
        duel: &Duel,
        round_start: i64,
        start: i64,
        end: i64,
        players: &Players,
        tracks: &Tracks,
        stances: &Stances,
        held: &Held,
    ) -> Vec<Value> {
        let others = tracks
            .iter()
            .filter(|(&id, _)| id != duel.a && id != duel.b);
        others
            .filter_map(|(&id, track)| {
                let first = track.partition_point(|s| s.t <= start).saturating_sub(1);
                let last = track.partition_point(|s| s.t <= end);
                let mut rows: Vec<Sample> = Vec::new();
                for s in track
                    .get(first..last)?
                    .iter()
                    .filter(|s| s.t >= start - LEFT_MS)
                {
                    if rows.last().is_none_or(|kept| s.t - kept.t >= STEP_MS) {
                        rows.push(*s);
                    }
                }
                let alive = self.alive(id, round_start, start, end);
                if rows.is_empty() || alive.is_empty() {
                    return None;
                }
                let column = |value: &dyn Fn(&Sample) -> f64| -> Vec<f64> {
                    rows.iter().map(|s| round(value(s), 1)).collect()
                };
                Some(json!({
                    "player": players.by_id.get(&id)?,
                    "alive": alive,
                    "track": {
                        "t_ms": rows.iter().map(|s| s.t).collect::<Vec<_>>(),
                        "x": column(&|s| s.position.x),
                        "y": column(&|s| s.position.y),
                        "z": column(&|s| s.position.z),
                        "yaw": column(&|s| s.yaw),
                        "pitch": column(&|s| s.pitch),
                        "eye_height": column(&|s| stances.eye_height(track, s.t)),
                    },
                    "held": held.between(id, start, end),
                }))
            })
            .collect()
    }
}

/// The gunshots during a clip that aren't part of its duel, whoever fired them. `own` is where the duel's start.
pub fn other_shots(duel: &Duel, start: i64, own: i64, shots: &[Shot]) -> Vec<Value> {
    let during = shots.iter().filter(|s| (start..=duel.end()).contains(&s.t));
    during
        .filter_map(|s| {
            let shooter = s.shooter?;
            let eye = &s.e["eye"];
            if (shooter == duel.a || shooter == duel.b) && s.t >= own {
                return None;
            }
            Point::from_json(eye)?;
            Some(json!({"t_ms": s.t, "player_id": pid(shooter), "eye": eye,
                "directions": list(&s.e["directions"]), "weapon": s.e["weapon"], "hit": s.hit}))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dead_are_gone_until_revived() {
        let lives = [(1, vec![(50, false), (500, false), (700, true)])].into();
        let all = Bystanders { lives };
        assert_eq!(all.alive(1, 100, 400, 900), [[400, 500], [700, 900]]);
        assert_eq!(all.alive(1, 100, 600, 650), [] as [[i64; 2]; 0]);
        assert_eq!(all.alive(1, 100, 600, 900), [[700, 900]]);
        // Dying in the round before doesn't count, and nor does dying after the clip.
        assert_eq!(all.alive(1, 100, 200, 300), [[200, 300]]);
        assert_eq!(all.alive(2, 100, 200, 300), [[200, 300]]);
    }
}
