//! `insights.json`: what the aim, weapons, utility and economy pages are drawn from.
//!
//! These are per-event rows. Averages, medians and groupings are left to the viewer, which can
//! then filter by player, weapon or round without another run.

use crate::{
    aim_metrics::{FirstShot, Scene},
    combat::{Damage, Duel, Kill, Shot, KILL_MATCH_MS},
    model::{
        aim, integer, list, nearest, pid, round, round_at, text, timestamp, Event, Id, Parsed,
        Players, Point, Round, Stances, Tracks,
    },
    noise::Noise,
    sight::Walls,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// A blind this short, or a line of sight cut this briefly, changes nothing.
pub const FELT_MS: i64 = 500;

/// Guns and shields with their price in credits (patch 13.11). Two are agent abilities and
/// have no price. Weapon names come from uploads, so anything not listed here is ignored.
const ITEMS: &[(&str, Kind, Option<i64>)] = &[
    ("Classic", Kind::Sidearm, Some(0)),
    ("Shorty", Kind::Sidearm, Some(300)),
    ("Frenzy", Kind::Sidearm, Some(450)),
    ("Ghost", Kind::Sidearm, Some(500)),
    ("Bandit", Kind::Sidearm, Some(600)),
    ("Sheriff", Kind::Sidearm, Some(800)),
    ("Stinger", Kind::Primary, Some(1100)),
    ("Spectre", Kind::Primary, Some(1600)),
    ("Bucky", Kind::Primary, Some(850)),
    ("Judge", Kind::Primary, Some(1850)),
    ("Bulldog", Kind::Primary, Some(2050)),
    ("Guardian", Kind::Primary, Some(2250)),
    ("Phantom", Kind::Primary, Some(2900)),
    ("Vandal", Kind::Primary, Some(2900)),
    ("Warden", Kind::Primary, Some(2900)),
    ("Marshal", Kind::Primary, Some(950)),
    ("Outlaw", Kind::Primary, Some(2400)),
    ("Operator", Kind::Primary, Some(4700)),
    ("Ares", Kind::Primary, Some(1600)),
    ("Odin", Kind::Primary, Some(3200)),
    ("Headhunter", Kind::Ability, None),
    ("Tour de Force", Kind::Ability, None),
    ("Light Armor", Kind::Shield, Some(400)),
    ("Regen Shield", Kind::Shield, Some(650)),
    ("Heavy Armor", Kind::Shield, Some(1000)),
];

/// Effects the game counts for a cast. Anything else in an upload is ignored.
const EFFECTS: &[&str] = &[
    "AlliesBlinded",
    "AlliesHealed",
    "AlliesStimmed",
    "DamageDealt",
    "DamageReceived",
    "EnemiesBlinded",
    "EnemiesBlocked",
    "EnemiesDazed",
    "EnemiesDisplaced",
    "EnemiesNearsighted",
    "EnemiesRevealed",
    "EnemiesSeized",
    "EnemiesSlowed",
    "EnemiesSuppressed",
    "EnemiesVulnerabled",
    "HealingDone",
    "Kills",
];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Primary,
    Sidearm,
    Ability,
    Shield,
}

fn item(name: &str) -> Option<&'static (&'static str, Kind, Option<i64>)> {
    ITEMS.iter().find(|(known, _, _)| *known == name)
}

/// A gun's name, or "Melee" for the knife. `None` for abilities, falls and the spike.
pub fn gun(weapon: &Value) -> Option<&'static str> {
    let name = text(weapon)?;
    match name {
        "Ability_Melee_Base" => return Some("Melee"),
        // Damage from Chamber's ultimate still has the name of its game file.
        "Gun_Deadeye_X_Giantslayer_Prototype_FIreRatePrototype" => return Some("Tour de Force"),
        _ => (),
    }
    item(name)
        .filter(|(_, kind, _)| *kind != Kind::Shield)
        .map(|(name, _, _)| *name)
}

pub struct Inputs<'a> {
    pub parsed: &'a Parsed,
    pub players: &'a Players,
    pub tracks: &'a Tracks,
    pub stances: &'a Stances,
    pub rounds: &'a [Round],
    pub damage: &'a [Damage],
    pub shots: &'a [Shot<'a>],
    pub kills: &'a [Kill],
    pub duels: &'a [Duel],
    pub noise: &'a Noise,
    /// `None` without a mesh of the map.
    pub walls: Option<&'a Walls>,
    /// Whether the parser says who assisted. Older output doesn't.
    pub assists_known: bool,
}

pub fn build(input: &Inputs, engagements: Vec<Value>) -> Value {
    // The gun behind each kill, in the order of `input.kills`.
    let guns: Vec<_> = input
        .kills
        .iter()
        .map(|kill| killing_blow(kill, input.damage).and_then(|d| gun(&d.weapon)))
        .collect();
    json!({
        "schema": "vra.insights", "version": 1,
        "kills": kills(input, &guns), "weapons": weapons(input, &guns), "shots": duel_shots(input),
        "casts": casts(input), "economy": economy(input), "spikes": spikes(input),
        "engagements": engagements,
    })
}

fn metres(a: Point, b: Point) -> f64 {
    let delta = a.minus(b);
    round(delta.dot(delta).sqrt() / 100.0, 1)
}

fn place(point: Point) -> Value {
    json!({"x": round(point.x, 0), "y": round(point.y, 0)})
}

/// A position from an event. One that isn't on any map is dropped.
fn location(v: &Value) -> Option<Value> {
    number(&v["x"])?;
    number(&v["y"])?;
    Point::from_json(v).map(place)
}

pub fn killing_blow<'a>(kill: &Kill, damage: &'a [Damage]) -> Option<&'a Damage> {
    damage
        .iter()
        .filter(|d| {
            d.killed
                && Some(d.attacker) == kill.attacker
                && Some(d.victim) == kill.victim
                && d.t.abs_diff(kill.t) <= KILL_MATCH_MS as u64
        })
        .min_by_key(|d| d.t.abs_diff(kill.t))
}

fn kills(input: &Inputs, guns: &[Option<&str>]) -> Vec<Value> {
    let at = |id: Option<Id>, t| Some(nearest(input.tracks.get(&id?)?, t)?.position);
    input
        .kills
        .iter()
        .zip(guns)
        .map(|(kill, weapon)| {
            let (from, to) = (at(kill.attacker, kill.t), at(kill.victim, kill.t));
            json!({
                "t_ms": kill.t, "round": round_at(input.rounds, kill.t).map(|r| r.number),
                "attacker_id": kill.attacker.map(pid), "victim_id": kill.victim.map(pid),
                "weapon": weapon, "headshot": weapon.and(kill.headshot),
                "distance_m": from.zip(to).map(|(a, b)| metres(a, b)),
                "attacker_at": from.map(place), "victim_at": to.map(place),
            })
        })
        .collect()
}

#[derive(Default)]
struct Weapon {
    shots: usize,
    shots_hit: usize,
    kills: usize,
    damage: f64,
    /// Head, body, legs.
    hits: [usize; 3],
}

fn weapons(input: &Inputs, guns: &[Option<&'static str>]) -> Vec<Value> {
    let mut rows: BTreeMap<(Id, &str), Weapon> = BTreeMap::new();
    for shot in input.shots.iter().filter(|s| s.contested) {
        if let (Some(id), Some(name)) = (shot.shooter, gun(&shot.e["weapon"])) {
            let row = rows.entry((id, name)).or_default();
            row.shots += 1;
            row.shots_hit += usize::from(shot.hit);
        }
    }
    for hit in input.damage {
        let Some(name) = gun(&hit.weapon) else {
            continue;
        };
        let row = rows.entry((hit.attacker, name)).or_default();
        row.damage += hit.lost;
        if let Some(region) = ["head", "body", "legs"]
            .iter()
            .position(|region| hit.region == *region)
        {
            row.hits[region] += 1;
        }
    }
    for (kill, weapon) in input.kills.iter().zip(guns) {
        if let (Some(id), Some(name)) = (kill.attacker, *weapon) {
            rows.entry((id, name)).or_default().kills += 1;
        }
    }
    rows.into_iter()
        .map(|((id, weapon), row)| {
            json!({
                "player_id": pid(id), "weapon": weapon, "kills": row.kills,
                "damage": round(row.damage, 1), "shots": row.shots, "shots_hit": row.shots_hit,
                "head_hits": row.hits[0], "body_hits": row.hits[1], "leg_hits": row.hits[2],
            })
        })
        .collect()
}

/// Where a shot was aimed: error, yaw and pitch in degrees, then the distance in units.
type Aim = ([f64; 3], f64);

/// Whether `new` is a better reading of who a shot was aimed at than `old`.
fn closer(new: &Option<Aim>, old: &Option<Aim>) -> bool {
    match (new, old) {
        (Some((new, _)), Some((old, _))) => new[0] < old[0],
        (new, old) => new.is_some() && old.is_none(),
    }
}

/// A gunshot, the duel it belongs to, and its number among that player's shots in the duel.
pub struct DuelShot<'a> {
    pub duel: usize,
    pub shooter: Id,
    pub n: usize,
    pub weapon: &'static str,
    pub shot: &'a Shot<'a>,
    aim: Option<Aim>,
}

/// Every gunshot either player fired in a duel, with where the crosshair was.
///
/// Duels overlap when someone fights two people at once. A shot goes to the one duel whose
/// opponent was closest to the crosshair, so adding up rows never counts a shot twice.
/// `n` counts that player's shots within the duel, so `n = 1` is the first shot. The error is
/// the angle from the view to the opponent's head, as in the duel clips.
pub fn assign_shots<'a>(input: &'a Inputs) -> Vec<DuelShot<'a>> {
    let moves = |id: &Id| {
        input
            .parsed
            .tracks
            .keys()
            .any(|c| input.players.owners.get(c) == Some(id))
    };
    let moving: BTreeSet<Id> = input.tracks.keys().copied().filter(moves).collect();
    let measure = |shot: &Shot, target: Id| -> Option<Aim> {
        let track = input
            .tracks
            .get(&target)
            .filter(|_| moving.contains(&target))?;
        nearest(track, shot.t)?;
        let view = &shot.e["view"];
        let eye = Point::from_json(&shot.e["eye"])?;
        let head = input.stances.head(track, shot.t);
        let error = aim(view["yaw"].as_f64()?, view["pitch"].as_f64()?, eye, head)?;
        let delta = head.minus(eye);
        let distance = delta.dot(delta).sqrt();
        distance.is_finite().then_some((error, distance))
    };
    // Shot index to its duel index.
    let mut chosen: BTreeMap<usize, (usize, Option<Aim>)> = BTreeMap::new();
    for (i, duel) in input.duels.iter().enumerate() {
        let start = input.shots.partition_point(|s| s.t < duel.start());
        let during = input.shots.iter().enumerate().skip(start);
        for (index, shot) in during.take_while(|(_, s)| s.t <= duel.end()) {
            let Some(shooter) = shot.shooter.filter(|&id| id == duel.a || id == duel.b) else {
                continue;
            };
            if gun(&shot.e["weapon"]).is_none() {
                continue;
            }
            let measured = measure(shot, duel.other(shooter));
            let best = chosen.entry(index).or_insert((i, None));
            if closer(&measured, &best.1) {
                *best = (i, measured);
            }
        }
    }
    let mut order: Vec<_> = chosen.into_iter().collect();
    order.sort_by_key(|&(index, (duel, _))| (duel, index));
    let mut count: BTreeMap<(usize, Id), usize> = BTreeMap::new();
    let mut rows = Vec::new();
    for (index, (duel, measured)) in order {
        let shot = &input.shots[index];
        let (Some(shooter), Some(weapon)) = (shot.shooter, gun(&shot.e["weapon"])) else {
            continue;
        };
        let n = count.entry((duel, shooter)).or_default();
        *n += 1;
        rows.push(DuelShot {
            duel,
            shooter,
            n: *n,
            weapon,
            shot,
            aim: measured,
        });
    }
    rows
}

fn duel_shots(input: &Inputs) -> Vec<Value> {
    assign_shots(input)
        .into_iter()
        .filter_map(|s| {
            let ([error, yaw, pitch], distance) = s.aim?;
            Some(json!({
                "duel_id": duel_id(s.duel), "player_id": pid(s.shooter), "t_ms": s.shot.t,
                "round": round_at(input.rounds, s.shot.t).map(|r| r.number), "n": s.n,
                "weapon": s.weapon, "hit": s.shot.hit, "distance_m": round(distance / 100.0, 1),
                "error_deg": round(error, 2), "error_yaw_deg": round(yaw, 2),
                "error_pitch_deg": round(pitch, 2),
            }))
        })
        .collect()
}

fn duel_id(index: usize) -> String {
    format!("d{:03}", index + 1)
}

/// The aim metrics of each player in each duel, from the first shot that belongs to it.
pub fn engagements(input: &Inputs, scene: &Scene) -> BTreeMap<(usize, Id), Value> {
    assign_shots(input)
        .into_iter()
        .filter(|s| s.n == 1)
        .filter_map(|s| {
            let ([error, ..], distance) = s.aim?;
            let first = FirstShot {
                t: s.shot.t,
                weapon: s.weapon,
                hit: s.shot.hit,
                error,
                distance,
            };
            let round = round_at(input.rounds, s.shot.t);
            let start = round.map_or(0, |r| r.start);
            let duel = &input.duels[s.duel];
            let mut row = scene.engagement(duel, s.shooter, &first, input.kills, start)?;
            row["duel_id"] = json!(duel_id(s.duel));
            row["round"] = json!(round.map(|r| r.number));
            Some(((s.duel, s.shooter), row))
        })
        .collect()
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().filter(|v| v.is_finite() && v.abs() <= 1e7)
}

fn casts(input: &Inputs) -> Vec<Value> {
    let effect = |caster: Id, e: &Value| {
        let stat = text(&e["stat"])?;
        let stat = EFFECTS.iter().find(|known| **known == stat)?;
        // The game counts you among the allies you blinded.
        let own = |target: &&Value| {
            *stat == "AlliesBlinded" && integer(&target["player_state_net_guid"]) == Some(caster)
        };
        let myself = list(&e["targets"]).iter().filter(own).count() as f64;
        let value = number(&e["value"])? - myself;
        if myself > 0.0 && value <= 0.0 {
            return None;
        }
        let targets: Vec<_> = list(&e["targets"])
            .iter()
            .filter(|target| !own(target))
            .filter_map(|target| {
                let id = integer(&target["player_state_net_guid"])
                    .filter(|id| input.players.by_id.contains_key(id))?;
                Some(json!({"player_id": pid(id), "value": round(number(&target["value"])?, 2)}))
            })
            .take(input.players.by_id.len())
            .collect();
        Some(json!({"stat": stat, "value": round(value, 2), "targets": targets}))
    };
    let mut rows: Vec<_> = input
        .parsed
        .events("valorant_ability_cast")
        .filter_map(|e| {
            let id = input
                .players
                .owners
                .get(&integer(&e["character_net_guid"])?)?;
            let slot = text(&e["slot"])?;
            let slot = ["C", "Q", "E", "X"].into_iter().find(|s| *s == slot)?;
            let round = input
                .rounds
                .iter()
                .find(|r| Some(r.number) == e["round_number"].as_i64())?;
            let effects: Vec<_> = list(&e["effects"])
                .iter()
                .filter_map(|e| effect(*id, e))
                .take(EFFECTS.len())
                .collect();
            Some((
                timestamp(e),
                json!({
                    "t_ms": timestamp(e), "round": round.number, "player_id": pid(*id),
                    "slot": slot, "buy_phase": e["phase"] == "buy",
                    "at": location(&e["location"]), "effects": effects,
                }),
            ))
        })
        .collect();
    rows.sort_by_key(|(t, _)| *t);
    rows.into_iter().map(|(_, row)| row).collect()
}

fn economy(input: &Inputs) -> Vec<Value> {
    let mut rounds: BTreeMap<i64, BTreeMap<Id, Value>> = BTreeMap::new();
    for e in input.parsed.events("valorant_loadout") {
        let player =
            integer(&e["player_state_net_guid"]).filter(|id| input.players.by_id.contains_key(id));
        let (Some(id), Some(round)) = (player, round_at(input.rounds, timestamp(e))) else {
            continue;
        };
        let credits = |v: &Value| v.as_i64().filter(|v| (0..=1_000_000).contains(v));
        let items: Vec<_> = list(&e["items"])
            .iter()
            .filter_map(|name| item(text(name)?))
            .collect();
        let held = |kind| {
            let held = items.iter().find(|(_, k, _)| *k == kind);
            held.map(|(name, _, _)| *name)
        };
        let value: i64 = [Kind::Primary, Kind::Sidearm, Kind::Shield]
            .into_iter()
            .filter_map(|kind| item(held(kind)?)?.2)
            .sum();
        rounds.entry(round.number).or_default().insert(
            id,
            json!({
                "player_id": pid(id), "credits_start": credits(&e["credits_start"]),
                "credits_left": credits(&e["credits_left"]), "loadout_value": value,
                "primary": held(Kind::Primary), "sidearm": held(Kind::Sidearm),
                "shield": held(Kind::Shield),
            }),
        );
    }
    rounds
        .into_iter()
        .map(|(number, players)| {
            json!({"round": number, "players": players.into_values().collect::<Vec<_>>()})
        })
        .collect()
}

/// One row per round where the spike was planted.
fn spikes(input: &Inputs) -> Vec<Value> {
    let mut rows: BTreeMap<i64, Value> = BTreeMap::new();
    let mut events: Vec<&Event> = input.parsed.events("valorant_spike").collect();
    events.sort_by_key(|e| timestamp(e));
    for e in events {
        let t = timestamp(e);
        let Some(round) = round_at(input.rounds, t) else {
            continue;
        };
        let player = integer(&e["character_net_guid"])
            .and_then(|id| input.players.owners.get(&id))
            .map(|id| pid(*id));
        match e["event"].as_str() {
            Some("planted") => {
                let site = text(&e["site"])
                    .and_then(|site| ["A", "B", "C"].into_iter().find(|s| *s == site));
                rows.entry(round.number).or_insert_with(|| {
                    json!({
                        "round": round.number, "planted_ms": t, "planter_id": player,
                        "site": site, "at": location(&e["location"]),
                        "defused_ms": null, "defuser_id": null, "exploded_ms": null,
                    })
                });
            }
            Some(event @ ("defused" | "exploded")) => {
                if let Some(row) = rows.get_mut(&round.number) {
                    row[format!("{event}_ms")] = json!(t);
                    if event == "defused" {
                        row["defuser_id"] = json!(player);
                    }
                }
            }
            _ => (),
        }
    }
    rows.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shot_belongs_to_the_opponent_nearest_the_crosshair() {
        let aimed = |error| Some(([error, 0.0, 0.0], 10.0));
        assert!(closer(&aimed(1.2), &aimed(4.9)));
        assert!(!closer(&aimed(4.9), &aimed(1.2)));
        assert!(closer(&aimed(90.0), &None));
        assert!(!closer(&None, &None));
        assert!(!closer(&None, &aimed(90.0)));
    }

    #[test]
    fn only_known_guns_are_named() {
        assert_eq!(gun(&json!("Vandal")), Some("Vandal"));
        assert_eq!(gun(&json!("Ability_Melee_Base")), Some("Melee"));
        assert_eq!(gun(&json!("Heavy Armor")), None);
        assert_eq!(gun(&json!("GameObject_Phoenix_Q")), None);
        assert_eq!(gun(&Value::Null), None);
    }
}
