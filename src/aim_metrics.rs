//! Reaction time, overshoot and time to settle, one row per player per duel.
//!
//! The definitions and the trials behind every constant are in docs/metrics.md. They are
//! provisional: the math review (docs/math-review.md) hasn't happened yet.

use crate::{
    combat::{Damage, Duel, Kill},
    model::{aim_error, pid, position, round, Id, Point, Sample, Stances, Tracks},
    sight::Walls,
};
use serde_json::{json, Value};

/// Radius of a head, in game units. An error of one "head" is the angle this covers.
const HEAD_RADIUS: f64 = 10.0;
/// Losing sight for no longer than this doesn't end a sighting.
const SIGHT_GAP_MS: i64 = 100;
/// How long before a duel's first hit first sight is looked for. The browser's reducer
/// (parser/src/reduce.rs) keeps this much movement before every hit.
pub const SIGHT_LOOKBACK_MS: i64 = 6000;
/// The fight itself opens this long before first sight.
const LEAD_IN_MS: i64 = 1000;
/// The approach shown before first sight: as long as a check of an angle counts (`watch::FRESH_MS`),
/// so a clip holds every check the findings speak of.
const APPROACH_MS: i64 = 5000;
/// First sight is about this long before the first hit when there are no walls to work it out from.
const USUAL_SIGHT_MS: i64 = 1000;
/// Until a player moves this far, in units, or turns this many degrees, there is nothing to watch.
const STIRRED: f64 = 75.0;
const STIRRED_DEG: f64 = 10.0;
/// Shown before they do.
const STILL_LEAD_MS: i64 = 500;
/// Nothing in a round moves a player this far between two samples, in units.
const MOVED_AWAY: f64 = 10_000.0;
/// Turning toward the opponent: this fast, for this many samples in a row.
const TURN_DEG_PER_S: f64 = 30.0;
const TURN_SAMPLES: usize = 3;
/// A shorter "reaction" means the player was already turning before the opponent came into view.
const REACTION_FLOOR_MS: i64 = 100;
/// A crosshair closer than this at first sight was already aimed.
const PRE_AIM_DEG: f64 = 5.0;
/// Settled: within this many heads for this long.
const SETTLED_HEADS: f64 = 3.0;
const SETTLED_MS: i64 = 50;
/// How long after the first shot to wait for the crosshair to settle.
const SETTLE_WAIT_MS: i64 = 1500;

/// Everyone's movement, and the map's walls when there is a mesh.
pub struct Scene<'a> {
    pub tracks: &'a Tracks,
    pub stances: &'a Stances,
    pub walls: Option<&'a Walls>,
}

/// One player's crosshair against one opponent.
#[derive(Clone, Copy)]
pub struct View<'a> {
    pub player: &'a [Sample],
    pub opponent: &'a [Sample],
    pub stances: &'a Stances,
}

/// The first shot a player fired in a duel.
pub struct FirstShot {
    pub t: i64,
    pub weapon: &'static str,
    pub hit: bool,
    /// Total error in degrees, and the distance to the head in game units.
    pub error: f64,
    pub distance: f64,
}

fn heads(error: f64, distance: f64) -> f64 {
    error / (HEAD_RADIUS / distance.max(1.0)).atan().to_degrees()
}

impl View<'_> {
    pub fn eye(&self, s: &Sample) -> Point {
        let mut eye = s.position;
        eye.z += self.stances.eye_height(self.player, s.t);
        eye
    }

    fn head(&self, t: i64) -> Point {
        self.stances.head(self.opponent, t)
    }

    /// Total, yaw and pitch error in degrees, then the distance to the head.
    pub fn error(&self, s: &Sample) -> Option<([f64; 3], f64)> {
        let (eye, head) = (self.eye(s), self.head(s.t));
        let delta = head.minus(eye);
        Some((
            aim_error(s.yaw, s.pitch, eye, head)?,
            delta.dot(delta).sqrt(),
        ))
    }

    /// Whether the opponent's head or the middle of their body is in plain view.
    pub fn sees(&self, walls: &Walls, s: &Sample) -> bool {
        let eye = self.eye(s);
        walls.clear(eye, self.head(s.t)) || walls.clear(eye, position(self.opponent, s.t))
    }

    /// When the sighting that holds at `t` began, looking no further back than `earliest`.
    pub fn first_sight(&self, walls: &Walls, t: i64, earliest: i64) -> Option<i64> {
        let mut seen = t;
        let mut first = None;
        let end = self.player.partition_point(|s| s.t <= t);
        for s in self.player[..end].iter().rev() {
            if s.t < earliest || seen - s.t > SIGHT_GAP_MS {
                break;
            }
            if self.sees(walls, s) {
                seen = s.t;
                first = Some(s.t);
            }
        }
        first
    }

    /// How fast the player's own turning closes the error from one sample to the next, in degrees
    /// per second. Both players are held in place, so neither one's movement counts.
    fn closing_speed(&self, from: &Sample, to: &Sample) -> Option<f64> {
        let (eye, head) = (self.eye(from), self.head(from.t));
        let before = aim_error(from.yaw, from.pitch, eye, head)?[0];
        let after = aim_error(to.yaw, to.pitch, eye, head)?[0];
        (to.t > from.t).then(|| (before - after) * 1000.0 / (to.t - from.t) as f64)
    }

    /// The sample where the player starts turning toward the opponent, between two times.
    fn onset(&self, from: i64, until: i64) -> Option<usize> {
        let first = self.player.partition_point(|s| s.t < from);
        let last = self.player.partition_point(|s| s.t < until);
        (first..last).find(|&i| {
            self.player
                .get(i..=i + TURN_SAMPLES)
                .is_some_and(|samples| {
                    samples.windows(2).all(|pair| {
                        self.closing_speed(&pair[0], &pair[1])
                            .is_some_and(|speed| speed >= TURN_DEG_PER_S)
                    })
                })
        })
    }

    fn flick(&self, onset: usize, shot: i64, end: i64) -> Option<Value> {
        let start = &self.player[onset];
        let ([_, from_side, _], _) = self.error(start)?;
        // The far side of the head, from the first crossing to the next or the shot.
        let past = self.player[onset..]
            .iter()
            .take_while(|s| s.t < shot)
            .filter_map(|s| self.error(s))
            .map(|([_, yaw, _], distance)| (yaw, distance))
            .skip_while(|(yaw, _)| yaw * from_side >= 0.0)
            .take_while(|(yaw, _)| yaw * from_side < 0.0)
            .max_by(|a, b| a.0.abs().total_cmp(&b.0.abs()));
        let past = past
            .map(|(yaw, distance)| (yaw.abs(), heads(yaw.abs(), distance)))
            .filter(|&(_, heads)| heads >= 1.0);
        let settled = self.settled(onset, end.min(shot + SETTLE_WAIT_MS));

        let last = self.player.partition_point(|s| s.t < shot).max(onset + 1) - 1;
        let last = &self.player[last];
        let bearing = |s: &Sample| {
            let delta = self.head(s.t).minus(self.eye(s));
            delta.y.atan2(delta.x).to_degrees()
        };
        let turn = |from: f64, to: f64| ((to - from + 180.0).rem_euclid(360.0) - 180.0).abs();
        Some(json!({
            "onset_ms": start.t,
            "turned_deg": round(turn(start.yaw, last.yaw), 2),
            "target_moved_deg": round(turn(bearing(start), bearing(last)), 2),
            "overshoot_deg": round(past.map_or(0.0, |p| p.0), 2),
            "overshoot_heads": round(past.map_or(0.0, |p| p.1), 2),
            "overshoot_side": past.map(|_| if from_side > 0.0 { "right" } else { "left" }),
            "settle_ms": settled.map(|t| t - start.t),
            "fired_early": settled.is_none_or(|t| shot < t),
        }))
    }

    /// When the crosshair first comes to rest on the opponent.
    fn settled(&self, onset: usize, end: i64) -> Option<i64> {
        let mut since = None;
        for s in self.player[onset..].iter().take_while(|s| s.t <= end) {
            let on = self
                .error(s)
                .is_some_and(|([total, ..], distance)| heads(total, distance) <= SETTLED_HEADS);
            if !on {
                since = None;
                continue;
            }
            let start = *since.get_or_insert(s.t);
            if s.t - start >= SETTLED_MS {
                return Some(start);
            }
        }
        None
    }
}

impl<'a> Scene<'a> {
    pub fn view(&self, player: Id, opponent: Id) -> Option<View<'a>> {
        Some(View {
            player: self.tracks.get(&player)?,
            opponent: self.tracks.get(&opponent)?,
            stances: self.stances,
        })
    }

    /// When the sighting a duel's first hit belongs to began, for whichever player saw the other
    /// first. `None` without walls to look past, or when neither had sight at the first hit.
    pub fn duel_sight(&self, duel: &Duel, round_start: i64) -> Option<i64> {
        let earliest = round_start.max(duel.first - SIGHT_LOOKBACK_MS);
        [(duel.a, duel.b), (duel.b, duel.a)]
            .into_iter()
            .filter_map(|(player, opponent)| {
                let view = self.view(player, opponent)?;
                view.first_sight(self.walls?, duel.first, earliest)
            })
            .min()
    }

    /// When the sighting `player` had of `opponent` at `t` began. `None` without walls, or when
    /// there was no sight at `t`.
    pub fn first_sight(&self, player: Id, opponent: Id, t: i64, earliest: i64) -> Option<i64> {
        self.view(player, opponent)?
            .first_sight(self.walls?, t, earliest)
    }

    /// The metrics of the player who fired `shot` at `opponent`.
    pub fn engagement(
        &self,
        duel: &Duel,
        player: Id,
        shot: &FirstShot,
        kills: &[Kill],
        round_start: i64,
    ) -> Option<Value> {
        let opponent = duel.other(player);
        let view = self.view(player, opponent)?;
        let earliest = round_start.max(duel.first - SIGHT_LOOKBACK_MS);
        // Nobody aims at, or as, a dead player.
        let death = kills
            .iter()
            .filter(|k| k.t >= shot.t && (k.victim == Some(player) || k.victim == Some(opponent)))
            .map(|k| k.t)
            .min();
        let end = death.map_or(duel.end(), |t| t.min(duel.end()));

        let sight = self
            .walls
            .and_then(|walls| view.first_sight(walls, shot.t, earliest));
        let at_sight = sight.and_then(|t| {
            let i = view.player.partition_point(|s| s.t < t);
            view.error(view.player.get(i)?)
        });
        let mut flick = None;
        let mut reaction = None;
        let outcome = match (self.walls, sight, at_sight) {
            (None, ..) => "no_map",
            (_, Some(seen), Some(([error, ..], _))) => {
                let onset = view.onset(seen, shot.t).filter(|_| error >= PRE_AIM_DEG);
                flick = onset.and_then(|i| view.flick(i, shot.t, end));
                match onset.map(|i| view.player[i].t - seen) {
                    _ if error < PRE_AIM_DEG => "pre_aimed",
                    None => "no_turn",
                    Some(delay) if delay < REACTION_FLOOR_MS => "already_turning",
                    Some(delay) => {
                        reaction = Some(delay);
                        "measured"
                    }
                }
            }
            _ => "no_sight",
        };
        Some(json!({
            "player_id": pid(player), "opponent_id": pid(opponent),
            "weapon": shot.weapon, "first_shot_ms": shot.t, "hit": shot.hit,
            "distance_m": round(shot.distance / 100.0, 1),
            "first_shot_error_deg": round(shot.error, 2),
            "first_shot_error_heads": round(heads(shot.error, shot.distance), 2),
            "first_sight_ms": sight,
            "placement_deg": at_sight.map(|(e, _)| round(e[0], 2)),
            "placement_heads": at_sight.map(|(e, distance)| round(heads(e[0], distance), 2)),
            "reaction": outcome, "reaction_ms": reaction, "flick": flick,
        }))
    }
}

/// When the fight in a duel starts: 1.5 s before the first hit, or earlier to show first sight. Its
/// shots are counted from here.
pub fn fight_start(duel: &Duel, sight: Option<i64>, round_start: i64) -> i64 {
    let limit = round_start.max(duel.first - SIGHT_LOOKBACK_MS);
    let start = sight.map_or(duel.start(), |t| {
        (t - LEAD_IN_MS).max(limit).min(duel.start())
    });
    start.max(round_start.min(duel.first))
}

/// When this player was last put somewhere else on the map before `t`, as happens between rounds.
/// The steps abilities make are far shorter.
pub fn moved_away(track: &[Sample], t: i64) -> Option<i64> {
    let rows = &track[..track.partition_point(|s| s.t <= t)];
    let far = |pair: &&[Sample]| {
        let (a, b) = (&pair[0].position, &pair[1].position);
        (b.x - a.x).hypot(b.y - a.y) > MOVED_AWAY
    };
    let recent = &rows[rows.partition_point(|s| s.t < t - SIGHT_LOOKBACK_MS)..];
    recent.windows(2).rev().find(far).map(|pair| pair[1].t)
}

/// When one player's way into the fight starts, which is when to start watching them. It is
/// `APPROACH_MS` before first sight, or later when they were still in another fight, or hadn't
/// moved or turned yet. Never after `fight` or before the barriers drop.
pub fn approach_start(
    duel: &Duel,
    player: Id,
    track: &[Sample],
    damage: &[Damage],
    sight: Option<i64>,
    live: i64,
    fight: i64,
) -> i64 {
    let sight = sight.unwrap_or(duel.first - USUAL_SIGHT_MS);
    let mut from = (sight - APPROACH_MS)
        .max(duel.first - SIGHT_LOOKBACK_MS)
        .max(live);
    let opponent = duel.other(player);
    let others = damage.iter().filter(|d| {
        (d.attacker == player && d.victim != opponent)
            || (d.victim == player && d.attacker != opponent)
    });
    let busy = others.map(|d| d.t).filter(|t| (from..fight).contains(t));
    from = busy.max().unwrap_or(from);
    let rows = &track[track.partition_point(|s| s.t < from)..];
    let stirred = rows.first().and_then(|start| {
        rows.iter().find(|s| {
            let turn = (s.yaw - start.yaw + 180.0).rem_euclid(360.0) - 180.0;
            let (dx, dy) = (
                s.position.x - start.position.x,
                s.position.y - start.position.y,
            );
            dx.hypot(dy) >= STIRRED || turn.abs() >= STIRRED_DEG
        })
    });
    from.max(stirred.map_or(fight, |s| s.t - STILL_LEAD_MS))
        .min(fight)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Parsed;

    /// Player 1 stands at the origin and looks along `yaw(t)`, sampled every 10 ms for 5 s.
    /// Player 2 stands 10 m away along x, behind a wall until `appears`. The first shot is at
    /// 3000 ms and the first hit at 3200 ms.
    fn engagement(yaw: impl Fn(i64) -> f64, appears: i64, kills: &[Kill]) -> Value {
        let track = |id: Id, at: &dyn Fn(i64) -> (f64, f64, f64)| -> Vec<Sample> {
            (0..=500)
                .map(|i| {
                    let (x, y, yaw) = at(i * 10);
                    Sample {
                        t: i * 10,
                        character: id,
                        position: Point { x, y, z: 100.0 },
                        yaw,
                        // Level with the head, 5 above the eye.
                        pitch: (5.0f64 / 1000.0).atan().to_degrees(),
                    }
                })
                .collect()
        };
        let tracks = Tracks::from([
            (1, track(1, &|t| (0., 0., yaw(t)))),
            // Out of sight means far behind the wall at y = 5000.
            (
                2,
                track(2, &|t| (1000., if t < appears { 9000. } else { 0. }, 180.)),
            ),
        ]);
        let stances = Stances::new(&Parsed {
            manifest: Value::Null,
            tracks: Tracks::new(),
            events: Vec::new(),
        });
        let far = 1e5;
        let walls = Walls::new(vec![[
            [-far, 5000., -far],
            [far, 5000., -far],
            [0., 5000., far],
        ]]);
        let duel = Duel {
            a: 1,
            b: 2,
            hits: Vec::new(),
            first: 3200,
            last: 3400,
            kill: None,
        };
        let shot = FirstShot {
            t: 3000,
            weapon: "Vandal",
            hit: false,
            error: 1.0,
            distance: 1000.0,
        };
        let scene = Scene {
            tracks: &tracks,
            stances: &stances,
            walls: Some(&walls),
        };
        scene.engagement(&duel, 1, &shot, kills, 0).unwrap()
    }

    /// Straight lines between (time, yaw) corners.
    fn path(corners: &'static [(i64, f64)]) -> impl Fn(i64) -> f64 {
        move |t| {
            let i = corners.partition_point(|c| c.0 <= t);
            if i == 0 || i == corners.len() {
                return corners[i.min(corners.len() - 1)].1;
            }
            let ((t0, a), (t1, b)) = (corners[i - 1], corners[i]);
            a + (b - a) * (t - t0) as f64 / (t1 - t0) as f64
        }
    }

    #[test]
    fn a_flick_is_timed_from_first_sight() {
        // In view at 2000. Turns at 2250 from 20 degrees off to 3 past, then back on by 2700.
        let yaw = path(&[(2250, -20.), (2480, 3.), (2600, 3.), (2700, 0.)]);
        let row = engagement(yaw, 2000, &[]);
        assert_eq!(row["first_sight_ms"], 2000);
        assert_eq!(row["placement_deg"], 20.0);
        assert_eq!(row["reaction"], "measured");
        assert_eq!(row["reaction_ms"], 250);
        let flick = &row["flick"];
        assert_eq!(flick["onset_ms"], 2250);
        assert_eq!(flick["turned_deg"], 20.0);
        assert_eq!(flick["target_moved_deg"], 0.0);
        assert_eq!(flick["overshoot_deg"], 3.0);
        // A head is 0.57 degrees at 10 m.
        assert_eq!(flick["overshoot_heads"], 5.24);
        assert_eq!(flick["overshoot_side"], "right");
        // Three heads is 1.72 degrees: crossed at 2643, held from the sample after.
        assert_eq!(flick["settle_ms"], 400);
        assert_eq!(flick["fired_early"], false);
    }

    #[test]
    fn reactions_that_are_not_reactions_are_named() {
        let still = |yaw: f64| engagement(move |_| yaw, 2000, &[]);
        assert_eq!(still(3.0)["reaction"], "pre_aimed");
        assert_eq!(still(20.0)["reaction"], "no_turn");
        assert_eq!(still(20.0)["flick"], Value::Null);
        let turning = path(&[(2050, 20.), (2400, 0.)]);
        let row = engagement(turning, 2000, &[]);
        assert_eq!(row["reaction"], "already_turning");
        assert_eq!(row["reaction_ms"], Value::Null);
        assert_eq!(row["flick"]["onset_ms"], 2050);
        // Appears only after the shot.
        assert_eq!(engagement(|_| 20.0, 3100, &[])["reaction"], "no_sight");
    }

    #[test]
    fn a_crosshair_cannot_settle_on_a_dead_player() {
        // Fires on the move at 3000 and only comes to rest at 3300.
        let yaw = || path(&[(2800, -30.), (3300, 0.)]);
        let row = engagement(yaw(), 2000, &[]);
        assert_eq!(row["flick"]["fired_early"], true);
        assert!(row["flick"]["settle_ms"].is_i64());
        let kill = Kill {
            t: 3200,
            attacker: Some(3),
            victim: Some(2),
            headshot: None,
            assists: Vec::new(),
        };
        let row = engagement(yaw(), 2000, &[kill]);
        assert_eq!(row["flick"]["settle_ms"], Value::Null);
        assert_eq!(row["flick"]["fired_early"], true);
    }

    #[test]
    fn a_clip_opens_before_first_sight_and_never_before_its_round() {
        let duel = Duel {
            a: 1,
            b: 2,
            hits: Vec::new(),
            first: 10_000,
            last: 10_000,
            kill: None,
        };
        assert_eq!(fight_start(&duel, None, 0), 8500);
        assert_eq!(fight_start(&duel, Some(9700), 0), 8500);
        assert_eq!(fight_start(&duel, Some(8000), 0), 7000);
        assert_eq!(fight_start(&duel, Some(8000), 7500), 7500);
        assert_eq!(fight_start(&duel, Some(4100), 0), 4000);
        assert_eq!(fight_start(&duel, Some(9700), 9600), 9600);
    }

    /// Standing still at first, then walking from `from`.
    fn walk(from: i64) -> Vec<Sample> {
        (0..1300)
            .map(|i| {
                let t = i * 8;
                Sample {
                    t,
                    character: 1,
                    position: Point {
                        x: (t - from).max(0) as f64 * 0.5,
                        y: 0.0,
                        z: 0.0,
                    },
                    yaw: 0.0,
                    pitch: 0.0,
                }
            })
            .collect()
    }

    #[test]
    fn an_approach_starts_five_seconds_out_or_when_there_is_something_to_watch() {
        let duel = Duel {
            a: 1,
            b: 2,
            hits: Vec::new(),
            first: 10_000,
            last: 10_000,
            kill: None,
        };
        let from = |track: &[Sample], damage: &[Damage], sight, live| {
            approach_start(&duel, 1, track, damage, sight, live, 8000)
        };
        let moving = walk(0);
        assert_eq!(from(&moving, &[], Some(9500), 0), 4500);
        assert_eq!(from(&moving, &[], None, 0), 4000);
        assert_eq!(from(&moving, &[], Some(6000), 0), 4000);
        assert_eq!(from(&moving, &[], Some(9500), 7000), 7000);
        // They stood still until 7 s, and moved 0.75 m by 7.15 s.
        assert_eq!(from(&walk(7000), &[], Some(9500), 0), 6652);
        assert_eq!(from(&walk(20_000), &[], Some(9500), 0), 8000);
    }

    #[test]
    fn a_clip_leaves_out_where_players_wait_between_rounds() {
        let mut track = walk(0);
        assert_eq!(moved_away(&track, 10_000), None);
        for sample in &mut track[..1000] {
            sample.position.x -= 50_000.0;
        }
        assert_eq!(moved_away(&track, 10_000), Some(8000));
        assert_eq!(moved_away(&track, 7000), None);
    }
}
