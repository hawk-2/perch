use crate::model::{
    aim, integer, nearest, number, pid, round, text, timestamp, took_part, Event, Id, Parsed,
    Players, Point, Round, Stances, Tracks,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub struct Damage {
    pub t: i64,
    pub attacker: Id,
    pub victim: Id,
    /// Health and shield the victim lost, as the game's score counts it. Older parser output
    /// only has what the hit was worth, which can be more than the health that was left.
    pub lost: f64,
    pub killed: bool,
    pub bone: Option<String>,
    pub origin: Option<Point>,
    pub direction: Option<Point>,
    pub impact: Option<Point>,
    pub weapon: Value,
    pub region: Value,
    pub wallbang: Option<bool>,
}

pub fn damage(parsed: &Parsed) -> Vec<Damage> {
    let clean = parsed.events("valorant_damage").next().is_some();
    let kind = if clean {
        "valorant_damage"
    } else {
        "rpc_received"
    };
    let mut out: Vec<_> = parsed
        .events(kind)
        .filter_map(|e| {
            let d = if clean {
                Damage {
                    t: timestamp(e),
                    attacker: integer(&e["attacker_character_net_guid"])?,
                    victim: integer(&e["victim_character_net_guid"])?,
                    lost: number(if e["damage_taken"].is_null() {
                        &e["damage"]
                    } else {
                        &e["damage_taken"]
                    }),
                    killed: e["killed"] == true,
                    bone: bone(&e["bone"]),
                    origin: Point::from_json(&e["origin"]),
                    direction: Point::from_json(&e["direction"]),
                    impact: Point::from_json(&e["impact"]),
                    weapon: e["weapon"].clone(),
                    region: e["region"].clone(),
                    wallbang: e["wallbang"].as_bool(),
                }
            } else {
                let p = &e["payload"];
                let weapon = text(&p["DamageType"]["path"]).and_then(|path| {
                    let leaf = path.rsplit('/').next()?.split('.').next()?;
                    let name = leaf.strip_prefix("DmgType_").unwrap_or(leaf);
                    (!name.is_empty()).then_some(name)
                });
                Damage {
                    t: timestamp(e),
                    attacker: integer(&p["EventInstigatorPawn"]["net_guid"])
                        .filter(|&id| id != 0)?,
                    victim: integer(&e["actor_net_guid"])?,
                    lost: number(&p["DamageDealt"]),
                    killed: p["DamageKilledTarget"] == true,
                    bone: bone(&p["DamagedBone"]),
                    origin: Point::from_json(&p["DamageOrigin"]),
                    direction: Point::from_json(&p["DamageDirection"]),
                    impact: Point::from_json(&p["DamageImpactLocation"]),
                    weapon: json!(weapon),
                    region: Value::Null,
                    wallbang: None,
                }
            };
            Some(d)
        })
        .collect();
    out.sort_by_key(|d| d.t);
    out
}

fn bone(v: &Value) -> Option<String> {
    (!v.is_null()).then(|| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
}

/// How far a kill's time may be from the hit that caused it. In a full 13.11 match, vrfkit's kills
/// come 8 to 9 ms before the hit.
pub const KILL_MATCH_MS: i64 = 250;

pub struct Kill {
    pub t: i64,
    pub attacker: Option<Id>,
    pub victim: Option<Id>,
    pub headshot: Option<bool>,
    pub assists: Vec<Id>,
}

pub fn kills(parsed: &Parsed, players: &Players, damage: &[Damage]) -> (bool, Vec<Kill>) {
    let mut kills: Vec<_> = parsed
        .events("valorant_kill")
        .map(|e| {
            let t = timestamp(e);
            let attacker = players.owner(e, "killer");
            let victim = players.owner(e, "victim");
            let headshot = e["headshot"].as_bool().or_else(|| {
                let (attacker, victim) = (attacker?, victim?);
                damage
                    .iter()
                    .find(|d| {
                        d.killed
                            && d.attacker == attacker
                            && d.victim == victim
                            && d.t.abs_diff(t) <= KILL_MATCH_MS as u64
                    })
                    .and_then(|d| text(&d.region).map(|region| region == "head"))
            });
            let assists = crate::model::list(&e["assist_player_state_net_guids"])
                .iter()
                .filter_map(integer)
                .filter(|id| players.by_id.contains_key(id))
                .take(players.by_id.len())
                .collect();
            Kill {
                t,
                attacker,
                victim,
                headshot,
                assists,
            }
        })
        .collect();
    kills.sort_by_key(|k| k.t);
    if !kills.is_empty() {
        return (true, kills);
    }
    (
        false,
        damage
            .iter()
            .filter(|d| d.killed)
            .map(|d| Kill {
                t: d.t,
                attacker: Some(d.attacker),
                victim: Some(d.victim),
                headshot: text(&d.region).map(|region| region == "head"),
                assists: Vec::new(),
            })
            .collect(),
    )
}

pub struct Shot<'a> {
    pub e: &'a Event,
    pub t: i64,
    pub shooter: Option<Id>,
    pub hit: bool,
    /// Whether there was anyone to shoot at: the round was on and an enemy was alive.
    pub contested: bool,
}

pub fn shots<'a>(parsed: &'a Parsed, players: &Players, damage: &[Damage]) -> Vec<Shot<'a>> {
    let mut shots: Vec<_> = parsed
        .events("valorant_shot_fired")
        .map(|e| Shot {
            e,
            t: timestamp(e),
            shooter: players.owner(e, "shooter"),
            hit: false,
            contested: true,
        })
        .collect();
    let mut shooters: HashMap<Id, Vec<(i64, usize, Point)>> = HashMap::new();
    for (i, s) in shots.iter().enumerate() {
        if let (Some(id), Some(eye)) = (s.shooter, Point::from_json(&s.e["eye"])) {
            shooters.entry(id).or_default().push((s.t, i, eye));
        }
    }
    for candidates in shooters.values_mut() {
        candidates.sort_by_key(|s| s.0);
    }
    // A bullet that goes through one player into another does damage twice, at the same time and
    // from the same place. So do a shotgun's pellets. Either way it was one shot.
    let mut matched = HashSet::new();
    for d in damage {
        let (Some(origin), Some(candidates)) = (d.origin, shooters.get(&d.attacker)) else {
            continue;
        };
        let place = [origin.x, origin.y, origin.z].map(f64::to_bits);
        if !matched.insert((d.attacker, d.t, place)) {
            continue;
        }
        let end = candidates.partition_point(|s| s.0 <= d.t);
        let hit = candidates[..end]
            .iter()
            .rev()
            .take_while(|s| d.t - s.0 <= 300)
            .find(|(_, i, eye)| {
                let delta = origin.minus(*eye);
                !shots[*i].hit && delta.dot(delta) <= 400.0
            });
        if let Some(&(_, i, _)) = hit {
            shots[i].hit = true;
        }
    }
    shots.sort_by_key(|s| s.t);
    shots
}

/// Mark the shots nobody could have been hit by: in the buy phase, after the round, or with every
/// enemy dead. People empty their guns at walls then, which says nothing about their aim.
pub fn contest(
    shots: &mut [Shot],
    parsed: &Parsed,
    players: &Players,
    tracks: &Tracks,
    kills: &[Kill],
    rounds: &[Round],
) {
    let team = |id: Id| players.by_id[&id].team.as_str();
    // Deaths and revives: when, who, and whether it left them alive.
    let mut lives: Vec<_> = kills
        .iter()
        .filter_map(|k| Some((k.t, k.victim?, false)))
        .collect();
    lives.extend(parsed.events("valorant_revive").filter_map(|e| {
        let id = integer(&e["player_state_net_guid"])?;
        Some((timestamp(e), id, true))
    }));
    lives.sort_unstable();
    // Someone who left is nobody to shoot at. Practice bots have no track and stay.
    let gone: Vec<BTreeSet<Id>> = (0..rounds.len())
        .map(|i| {
            let left = tracks.iter().filter(|(_, t)| !took_part(t, rounds, i));
            left.map(|(&id, _)| id).collect()
        })
        .collect();
    for shot in shots {
        let Some(shooter) = shot.shooter.filter(|&id| team(id) != "unknown") else {
            continue;
        };
        if rounds.is_empty() {
            continue;
        }
        let i = rounds.partition_point(|r| r.start <= shot.t);
        shot.contested = i.checked_sub(1).is_some_and(|i| {
            let round = &rounds[i];
            // The last round has no end if the replay stops in the middle of it.
            let end = round.doc["end_ms"].as_i64().filter(|&t| t > round.start);
            let end = end.unwrap_or(i64::MAX);
            // The kill event can come just before the shot that did it.
            let before = shot.t - KILL_MATCH_MS;
            let alive = |id: Id| {
                let mut mine = lives.iter().rev();
                mine.find(|&&(t, who, _)| who == id && t < before)
                    .is_none_or(|&(t, _, alive)| alive || t < round.start)
            };
            (round.live..=end.saturating_add(KILL_MATCH_MS)).contains(&shot.t)
                && players
                    .by_id
                    .keys()
                    .any(|&id| team(id) != team(shooter) && !gone[i].contains(&id) && alive(id))
        });
    }
}

pub struct Duel {
    pub a: Id,
    pub b: Id,
    pub hits: Vec<usize>,
    pub first: i64,
    pub last: i64,
    pub kill: Option<(Id, Id)>,
}

impl Duel {
    /// Where a duel's own shots are counted from. Its clip can start earlier, at first sight.
    pub fn start(&self) -> i64 {
        (self.first - 1500).max(0)
    }
    pub fn end(&self) -> i64 {
        self.last + 800
    }
    pub fn other(&self, id: Id) -> Id {
        if self.a == id {
            self.b
        } else {
            self.a
        }
    }

    pub fn subject(&self, moving: &BTreeSet<Id>, damage: &[Damage]) -> Id {
        match (moving.contains(&self.a), moving.contains(&self.b)) {
            (true, false) => self.a,
            (false, true) => self.b,
            _ => {
                if let Some((_, victim)) = self.kill {
                    return victim;
                }
                let taken = |id| {
                    self.hits
                        .iter()
                        .map(|&i| &damage[i])
                        .filter(|d| d.victim == id)
                        .map(|d| d.lost)
                        .sum::<f64>()
                };
                if taken(self.b) > taken(self.a) {
                    self.b
                } else {
                    self.a
                }
            }
        }
    }

    pub fn importance(
        &self,
        damage: &[Damage],
        subject: Id,
        lost: Option<bool>,
        last: bool,
    ) -> f64 {
        let died = self.kill.is_some_and(|(_, victim)| victim == subject);
        let fraction = (self.hits.iter().map(|&i| damage[i].lost).sum::<f64>() / 150.0).min(1.0);
        if lost == Some(true) && died {
            return if last {
                1.0
            } else {
                round(0.85 + 0.1 * fraction, 3)
            };
        }
        round(0.2 + if died { 0.4 } else { 0.0 } + 0.2 * fraction, 3)
    }
}

pub fn duels(
    damage: &[Damage],
    round: impl Fn(i64) -> Option<i64>,
    authoritative: bool,
    kills: &[Kill],
) -> Vec<Duel> {
    let mut open: HashMap<(Id, Id), Duel> = HashMap::new();
    let mut done = Vec::new();
    // Keep the same final ordering for still-open pairs with tied start times.
    let mut order = Vec::new();
    for (i, d) in damage.iter().enumerate() {
        if d.attacker == d.victim {
            continue;
        }
        let pair = (d.attacker.min(d.victim), d.attacker.max(d.victim));
        let current = open.entry(pair).or_insert_with(|| {
            order.push(pair);
            Duel {
                a: pair.0,
                b: pair.1,
                hits: Vec::new(),
                first: d.t,
                last: d.t,
                kill: None,
            }
        });
        if d.t - current.last > 2000 || round(d.t) != round(current.last) {
            done.push(std::mem::replace(
                current,
                Duel {
                    a: pair.0,
                    b: pair.1,
                    hits: Vec::new(),
                    first: d.t,
                    last: d.t,
                    kill: None,
                },
            ));
        }
        current.hits.push(i);
        current.last = d.t;
        if d.killed {
            if !authoritative {
                current.kill = Some((d.attacker, d.victim));
            }
            done.push(open.remove(&pair).unwrap());
            order.retain(|&item| item != pair);
        }
    }
    done.extend(order.into_iter().filter_map(|pair| open.remove(&pair)));
    done.sort_by_key(|d| d.first);
    if authoritative {
        for d in &mut done {
            d.kill = kills
                .iter()
                .filter_map(|k| {
                    let (a, v) = (k.attacker?, k.victim?);
                    (((a, v) == (d.a, d.b) || (v, a) == (d.a, d.b))
                        && (d.first - KILL_MATCH_MS..=d.end()).contains(&k.t)
                        && round(k.t) == round(d.first))
                    .then_some((k.t.abs_diff(d.last), a, v))
                })
                .min_by_key(|&(distance, _, _)| distance)
                .map(|(_, a, v)| (a, v));
        }
    }
    done
}

pub fn clip_shots(
    duel: &Duel,
    start: i64,
    damage: &[Damage],
    shots: &[Shot],
    tracks: &Tracks,
    moving: &BTreeSet<Id>,
    stances: &Stances,
) -> Vec<Value> {
    if shots.is_empty() {
        return duel
            .hits
            .iter()
            .filter_map(|&i| {
                let d = &damage[i];
                Some(
                    json!({"t_ms": d.t, "player_id": pid(d.attacker), "eye": d.origin?,
                        "directions": [d.direction?], "weapon": d.weapon, "hit": true}),
                )
            })
            .collect();
    }
    shots.iter().filter_map(|s| {
        let shooter = s.shooter.filter(|&g| g == duel.a || g == duel.b)?;
        let eye = &s.e["eye"];
        if !(start..=duel.end()).contains(&s.t) || eye.as_object().is_none_or(|v| v.is_empty()) {
            return None;
        }
        let target = duel.other(shooter);
        let view = &s.e["view"];
        let error = (|| {
            if !moving.contains(&target) { return None; }
            let track = &tracks[&target];
            nearest(track, s.t)?;
            aim(view["yaw"].as_f64()?, view["pitch"].as_f64()?, Point::from_json(eye)?, stances.head(track, s.t))
        })();
        Some(json!({"t_ms": s.t, "player_id": pid(shooter), "eye": eye, "directions": crate::model::list(&s.e["directions"]),
                    "weapon": s.e["weapon"], "hit": eye.get("z").map(|_| s.hit),
                    "error_deg": error.map(|e| e[0]), "error_yaw_deg": error.map(|e| e[1]), "error_pitch_deg": error.map(|e| e[2])}))
    }).collect()
}

#[derive(Default)]
struct Stat {
    dealt: f64,
    taken: f64,
    hits: usize,
    kills: usize,
    deaths: usize,
    shots: usize,
    shots_hit: usize,
    headshot_kills: Option<usize>,
    head_hits: usize,
    known_hits: usize,
    played: BTreeSet<i64>,
}

pub fn stats(
    players: &Players,
    tracks: &Tracks,
    damage: &[Damage],
    kills: &[Kill],
    shots: &[Shot],
    rounds: &[Round],
) -> BTreeMap<String, Value> {
    let mut stats: BTreeMap<_, Stat> = players
        .by_id
        .keys()
        .map(|&id| (id, Stat::default()))
        .collect();
    let mark = |s: &mut Stat, t| {
        if let Some(r) = crate::model::round_at(rounds, t) {
            s.played.insert(r.number);
        }
    };
    for (&id, track) in tracks {
        // A player who left can have a last position in the next buy phase.
        for s in track {
            if crate::model::round_at(rounds, s.t).is_some_and(|r| s.t >= r.live) {
                mark(stats.get_mut(&id).unwrap(), s.t);
            }
        }
    }
    for d in damage {
        let s = stats.get_mut(&d.attacker).unwrap();
        mark(s, d.t);
        // Fall damage and other damage to yourself isn't damage dealt.
        if d.attacker != d.victim {
            s.dealt += d.lost;
        }
        s.hits += 1;
        if matches!(d.region.as_str(), Some("head" | "body" | "legs")) {
            s.known_hits += 1;
            s.head_hits += usize::from(d.region == "head");
        }
        let s = stats.get_mut(&d.victim).unwrap();
        mark(s, d.t);
        s.taken += d.lost;
    }
    for k in kills {
        // Dying to your own damage is a death, not a kill.
        let killer = k.attacker.filter(|_| k.attacker != k.victim);
        if let Some(s) = killer.and_then(|a| stats.get_mut(&a)) {
            s.kills += 1;
            mark(s, k.t);
            if let Some(headshot) = k.headshot {
                *s.headshot_kills.get_or_insert(0) += usize::from(headshot);
            }
        }
        if let Some(s) = k.victim.and_then(|v| stats.get_mut(&v)) {
            s.deaths += 1;
            mark(s, k.t);
        }
    }
    for shot in shots {
        if let Some(s) = shot.shooter.and_then(|id| stats.get_mut(&id)) {
            s.shots += usize::from(shot.contested);
            s.shots_hit += usize::from(shot.hit && shot.contested);
            mark(s, shot.t);
        }
    }
    stats.into_iter().map(|(id, s)| {
        let played = s.played.len();
        (pid(id), json!({"damage_dealt": s.dealt, "damage_taken": s.taken, "hits": s.hits,
            "kills": s.kills, "deaths": s.deaths, "damage": s.dealt, "rounds_played": (!rounds.is_empty()).then_some(played),
            "adr": (played > 0).then(|| s.dealt / played as f64),
            "shots": (!shots.is_empty()).then_some(s.shots), "shots_hit": (!shots.is_empty()).then_some(s.shots_hit),
            "accuracy": (s.shots > 0).then(|| s.shots_hit as f64 / s.shots as f64),
            "headshot_kills": s.headshot_kills, "headshot_rate": (s.known_hits > 0).then(|| s.head_hits as f64 / s.known_hits as f64)}))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Player;
    use serde_json::json;

    fn player(id: Id, team: &str) -> Player {
        Player {
            player_id: pid(id),
            character_guids: Vec::new(),
            team: team.into(),
            agent: Value::Null,
        }
    }

    #[test]
    fn shots_with_nobody_to_hit_are_marked() {
        let players = players();
        let shot = |t: i64| json!({"type": "valorant_shot_fired", "time_ms": t, "shooter_character_net_guid": 10});
        let parsed = Parsed {
            manifest: Value::Null,
            tracks: Tracks::new(),
            events: [500, 2000, 5100, 6000, 8000, 21_000]
                .map(shot)
                .into_iter()
                .chain([json!({"type": "valorant_revive", "time_ms": 7000,
                    "player_state_net_guid": 2})])
                .collect(),
        };
        let kills = [Kill {
            t: 5000,
            attacker: Some(1),
            victim: Some(2),
            headshot: None,
            assists: Vec::new(),
        }];
        let rounds = [Round {
            number: 1,
            start: 0,
            live: 1000,
            live_known: true,
            winner: None,
            doc: json!({"end_ms": 20_000}),
        }];
        let mut shots = shots(&parsed, &players, &[]);
        contest(
            &mut shots,
            &parsed,
            &players,
            &Tracks::new(),
            &kills,
            &rounds,
        );
        // Buy phase, fight, the shot that did it, nobody left, revived, over.
        let contested: Vec<_> = shots.iter().map(|s| s.contested).collect();
        assert_eq!(contested, [false, true, true, false, true, false]);
    }

    fn players() -> Players {
        Players {
            by_id: BTreeMap::from([(1, player(1, "Blue")), (2, player(2, "Red"))]),
            owners: BTreeMap::from([(10, 1), (20, 2)]),
            fallback: false,
        }
    }

    fn damage(t: i64, killed: bool, region: Value) -> Damage {
        Damage {
            t,
            attacker: 1,
            victim: 2,
            lost: 100.0,
            killed,
            bone: None,
            origin: None,
            direction: None,
            impact: None,
            weapon: Value::Null,
            region,
            wallbang: None,
        }
    }

    /// vrfkit stamps a kill 8 to 9 ms before the hit that caused it.
    #[test]
    fn one_shot_kill_stamped_before_its_hit_decides_the_duel() {
        let winner = |kill_at: i64| {
            let kills = [Kill {
                t: kill_at,
                attacker: Some(1),
                victim: Some(2),
                headshot: None,
                assists: Vec::new(),
            }];
            let damage = [damage(5000, true, Value::Null)];
            duels(&damage, |_| Some(1), true, &kills)[0].kill
        };
        assert_eq!(winner(4991), Some((1, 2)));
        assert_eq!(winner(4000), None);
    }

    /// Two bullets, 100 ms apart, from someone standing still. The second one goes through
    /// one player into another.
    #[test]
    fn a_bullet_through_two_players_is_one_hit() {
        let eye = json!({"x": 0, "y": 0, "z": 176});
        let shot = |t: i64| {
            json!({"type": "valorant_shot_fired", "time_ms": t,
                "shooter_character_net_guid": 10, "eye": eye})
        };
        let parsed = Parsed {
            manifest: Value::Null,
            tracks: Tracks::new(),
            events: vec![shot(1000), shot(1100)],
        };
        let hit = |t: i64, victim: Id| Damage {
            victim,
            origin: Point::from_json(&eye),
            ..damage(t, false, json!("body"))
        };
        let landed = |damage: &[Damage]| -> Vec<bool> {
            let shots = shots(&parsed, &players(), damage);
            shots.iter().map(|s| s.hit).collect()
        };
        assert_eq!(landed(&[hit(1100, 2), hit(1100, 3)]), [false, true]);
        assert_eq!(landed(&[hit(1000, 2), hit(1100, 2)]), [true, true]);
    }

    #[test]
    fn kills_sort_and_infer_headshots_from_killing_damage() {
        let parsed = Parsed {
            manifest: Value::Null,
            tracks: Tracks::new(),
            events: vec![
                json!({"type": "valorant_kill", "time_ms": 2000,
                    "killer_character_net_guid": 10, "victim_character_net_guid": 20}),
                json!({"type": "valorant_kill", "time_ms": 1000,
                    "killer_character_net_guid": 10, "victim_character_net_guid": 20,
                    "headshot": false}),
            ],
        };
        let damage = vec![
            damage(980, true, json!("head")),
            damage(1980, true, json!("body")),
        ];
        let (authoritative, kills) = kills(&parsed, &players(), &damage);
        assert!(authoritative);
        assert_eq!(kills[0].t, 1000);
        assert_eq!(kills[0].headshot, Some(false));
        assert_eq!(kills[1].headshot, Some(false));
    }

    #[test]
    fn headshot_inference_uses_the_matching_killing_blow() {
        let parsed = Parsed {
            manifest: Value::Null,
            tracks: Tracks::new(),
            events: vec![json!({"type": "valorant_kill", "time_ms": 1000,
                "killer_character_net_guid": 10, "victim_character_net_guid": 20})],
        };
        let damage = vec![
            damage(900, false, json!("body")),
            damage(980, true, json!("head")),
            damage(800, false, json!("head")),
        ];
        let (_, kills) = kills(&parsed, &players(), &damage);
        assert_eq!(kills[0].headshot, Some(true));
    }
}
