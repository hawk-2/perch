use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::BufRead,
};

pub type Id = i64;
pub type Event = Value;
pub type Tracks = BTreeMap<Id, Vec<Sample>>;

#[derive(Debug)]
pub struct ParserOutputError(pub String);
impl std::fmt::Display for ParserOutputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ParserOutputError {}

pub fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
pub fn integer(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.parse().ok())
}
pub fn number(v: &Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|v| v.is_finite())
        .unwrap_or_default()
}
pub fn timestamp(v: &Event) -> i64 {
    integer(&v["time_ms"]).unwrap_or_default()
}
pub fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}
pub fn pid(id: Id) -> String {
    format!("p-{id}")
}
pub fn round(value: f64, digits: i32) -> f64 {
    // Decimal formatting rounds the original binary float, including ties to even.
    format!("{value:.precision$}", precision = digits as usize)
        .parse()
        .unwrap_or(value)
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Point {
    pub fn from_json(v: &Value) -> Option<Self> {
        let coordinate = |k| {
            v.get(k)
                .and_then(|c: &Value| c.as_f64().or_else(|| c.as_str()?.parse().ok()))
        };
        Some(Self {
            x: coordinate("x")?,
            y: coordinate("y")?,
            z: coordinate("z")?,
        })
    }
    pub fn minus(self, other: Self) -> Self {
        Self {
            x: self.x - other.x,
            y: self.y - other.y,
            z: self.z - other.z,
        }
    }
    pub fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }
}

#[derive(Clone, Copy)]
pub struct Sample {
    pub t: i64,
    pub character: Id,
    pub position: Point,
    pub yaw: f64,
    pub pitch: f64,
}

pub struct Parsed {
    pub manifest: Value,
    pub tracks: Tracks,
    pub events: Vec<Event>,
}

fn scan(
    name: &str,
    mut reader: impl BufRead,
    mut read: impl FnMut(&str) -> Result<()>,
) -> Result<()> {
    let mut line = String::new();
    let mut index = 0;
    while reader.read_line(&mut line)? != 0 {
        index += 1;
        if !line.trim().is_empty() {
            read(&line).with_context(|| format!("{name} line {index}"))?;
        }
        line.clear();
    }
    Ok(())
}

pub const DAMAGE_RPC: &str = "MulticastNotifyDamage_Point";

/// Limits on parser output. Uploads from the browser are untrusted, so the analysis checks
/// what it reads before doing any work that grows with it: `overview.json` holds one sample
/// per player every 125 ms up to the last time, so times and players are bounded.
pub const MAX_TIME_MS: i64 = 3 * 60 * 60 * 1000;
pub const MAX_CHARACTERS: usize = 4096;
pub const MAX_PLAYERS: usize = 32;
/// Map coordinates are within a few tens of thousands of units of the origin.
const MAX_COORDINATE: f64 = 1e7;

fn reject(message: String) -> anyhow::Error {
    ParserOutputError(message).into()
}

fn check_time(v: &Value, what: &str) -> Result<()> {
    if v.is_null() {
        return Ok(());
    }
    match integer(v) {
        Some(t) if (0..=MAX_TIME_MS).contains(&t) => Ok(()),
        _ => Err(reject(format!(
            "{what} {v} is not a time between 0 and {MAX_TIME_MS} ms"
        ))),
    }
}

fn check_point(p: Point) -> Result<()> {
    if [p.x, p.y, p.z]
        .iter()
        .all(|c| c.is_finite() && c.abs() <= MAX_COORDINATE)
    {
        Ok(())
    } else {
        Err(reject(format!(
            "position ({}, {}, {}) is out of range",
            p.x, p.y, p.z
        )))
    }
}

fn check_angle(v: &Value, what: &str) -> Result<()> {
    let angle = v.as_f64().or_else(|| v.as_str()?.parse().ok());
    if v.is_null() || angle.is_some_and(|a| a.is_finite() && a.abs() <= 1e6) {
        Ok(())
    } else {
        Err(reject(format!("{what} {v} is not an angle")))
    }
}
const EVENT_TYPES: &[&str] = &[
    "valorant_damage",
    "valorant_shot_fired",
    "valorant_kill",
    "valorant_player_character",
    "valorant_round_started",
    "valorant_round_ended",
    "valorant_crouch_changed",
    "valorant_equipped",
    "valorant_gun_state",
    "valorant_zoom",
    "valorant_charges",
    "valorant_ability_cast",
    "valorant_loadout",
    "valorant_spike",
    "valorant_round_phase",
    "valorant_score",
    "valorant_revive",
    "valorant_noise",
    "valorant_utility",
    "valorant_blind",
    "valorant_concuss",
    DAMAGE_RPC,
];

impl Parsed {
    /// Read the three parser files. The readers are dropped as soon as they are used up, which
    /// matters in the browser: movement is hundreds of megabytes held in memory.
    pub fn read(manifest: &[u8], movement: impl BufRead, events: impl BufRead) -> Result<Self> {
        let manifest: Value = serde_json::from_slice(manifest)?;
        if !manifest.is_object() {
            return Err(reject("manifest.json is not an object".into()));
        }
        check_time(&manifest["duration_ms"], "duration_ms")?;
        if list(&manifest["players"]).len() > MAX_PLAYERS {
            return Err(reject(format!(
                "more than {MAX_PLAYERS} players in the manifest"
            )));
        }
        if manifest["parse_status"] != "completed" {
            return Err(ParserOutputError(format!(
                "parser did not complete (parse_status={})",
                manifest["parse_status"]
            ))
            .into());
        }

        let mut tracks = Tracks::new();
        scan("movement.ndjson", movement, |line| {
            let m: Value = serde_json::from_str(line)?;
            check_time(&m["time_ms"], "movement time_ms")?;
            if let (Some(character), Some(position)) = (
                integer(&m["shooter_character_net_guid"]),
                Point::from_json(&m["position"]),
            ) {
                check_point(position)?;
                check_angle(&m["yaw"], "yaw")?;
                check_angle(&m["pitch"], "pitch")?;
                if !tracks.contains_key(&character) && tracks.len() >= MAX_CHARACTERS {
                    return Err(reject(format!(
                        "more than {MAX_CHARACTERS} characters move"
                    )));
                }
                let yaw = number(&m["yaw"]).rem_euclid(360.0);
                let pitch = number(&m["pitch"]).rem_euclid(360.0);
                let pitch = if pitch > 180.0 { pitch - 360.0 } else { pitch };
                tracks.entry(character).or_default().push(Sample {
                    t: timestamp(&m),
                    character,
                    position,
                    yaw,
                    pitch: pitch.clamp(-90.0, 90.0),
                });
            }
            Ok(())
        })?;
        let event_lines = events;
        let mut events = Vec::new();
        scan("events.ndjson", event_lines, |line| {
            if EVENT_TYPES.iter().any(|kind| line.contains(kind)) {
                let e: Value = serde_json::from_str(line)?;
                check_time(&e["time_ms"], "event time_ms")?;
                if EVENT_TYPES.contains(&e["type"].as_str().unwrap_or_default())
                    || (e["type"] == "rpc_received" && e["function_name"] == DAMAGE_RPC)
                {
                    events.push(e);
                }
            }
            Ok(())
        })?;
        Ok(Self {
            manifest,
            tracks,
            events,
        })
    }

    pub fn events(&self, kind: &'static str) -> impl Iterator<Item = &Event> {
        self.events.iter().filter(move |e| e["type"] == kind)
    }
}

#[derive(Serialize)]
pub struct Player {
    pub player_id: String,
    pub character_guids: Vec<Id>,
    pub team: String,
    pub agent: Value,
}

impl Player {
    fn new(id: Id, team: &str, agent: Value) -> Self {
        Self {
            player_id: pid(id),
            character_guids: Vec::new(),
            team: team.into(),
            agent,
        }
    }
}

pub struct Players {
    pub by_id: BTreeMap<Id, Player>,
    pub owners: BTreeMap<Id, Id>,
    pub fallback: bool,
}

impl Players {
    pub fn resolve(
        parsed: &Parsed,
        characters: BTreeSet<Id>,
        edges: impl Iterator<Item = (Id, Id)>,
    ) -> Self {
        let mut by_id = BTreeMap::new();
        let mut owners = BTreeMap::new();
        let mut order = Vec::new();
        for entry in list(&parsed.manifest["players"]) {
            if let Some(state) = integer(&entry["player_state_net_guid"]) {
                let agent = text(&entry["agent_display_name"]).or_else(|| text(&entry["agent"]));
                by_id.insert(
                    state,
                    Player::new(
                        state,
                        text(&entry["team"]).unwrap_or("unknown"),
                        json!(agent),
                    ),
                );
                for guid in list(&entry["character_net_guids"])
                    .iter()
                    .filter_map(integer)
                {
                    owners.insert(guid, state);
                    order.push(guid);
                }
            }
        }
        for e in parsed.events("valorant_player_character") {
            if let (Some(guid), Some(state)) = (
                integer(&e["character_net_guid"]),
                integer(&e["player_state_net_guid"]),
            ) {
                owners.insert(guid, state);
                order.push(guid);
                by_id
                    .entry(state)
                    .or_insert_with(|| Player::new(state, "unknown", Value::Null));
            }
        }
        order.extend(characters);
        let mut seen = BTreeSet::new();
        for guid in order.into_iter().filter(|guid| seen.insert(*guid)) {
            let owner = *owners.entry(guid).or_insert(guid);
            by_id
                .entry(owner)
                .or_insert_with(|| Player::new(owner, "unknown", Value::Null))
                .character_guids
                .push(guid);
        }
        let fallback = by_id.values().all(|p| p.team == "unknown");
        let mut players = Self {
            by_id,
            owners,
            fallback,
        };
        if fallback {
            players.infer_teams(edges);
        }
        players
    }

    fn infer_teams(&mut self, edges: impl Iterator<Item = (Id, Id)>) {
        let mut graph: BTreeMap<Id, BTreeSet<Id>> = BTreeMap::new();
        for (a, b) in edges {
            let (a, b) = (self.owners[&a], self.owners[&b]);
            if a != b {
                graph.entry(a).or_default().insert(b);
                graph.entry(b).or_default().insert(a);
            }
        }
        let mut roots: Vec<_> = graph.keys().copied().collect();
        roots.sort_by_key(|id| pid(*id));
        let mut colors = BTreeMap::new();
        for root in roots {
            if colors.contains_key(&root) {
                continue;
            }
            colors.insert(root, 0);
            let mut component = Vec::new();
            let mut queue = VecDeque::from([root]);
            let mut valid = true;
            while let Some(a) = queue.pop_front() {
                component.push(a);
                let expected = 1 - colors[&a];
                for &b in &graph[&a] {
                    match colors.entry(b) {
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            entry.insert(expected);
                            queue.push_back(b);
                        }
                        std::collections::btree_map::Entry::Occupied(entry) => {
                            valid &= *entry.get() == expected
                        }
                    }
                }
            }
            if valid {
                for id in component {
                    self.by_id.get_mut(&id).unwrap().team = format!("Team {}", colors[&id] + 1);
                }
            }
        }
    }

    pub fn owner(&self, event: &Event, role: &str) -> Option<Id> {
        integer(&event[format!("{role}_player_state_net_guid")])
            .filter(|id| self.by_id.contains_key(id))
            .or_else(|| {
                self.owners
                    .get(&integer(&event[format!("{role}_character_net_guid")])?)
                    .copied()
            })
    }
}

pub struct Round {
    pub number: i64,
    pub start: i64,
    /// When the barriers dropped, or `start` if the parser doesn't say.
    pub live: i64,
    /// Whether the parser says when the barriers dropped.
    pub live_known: bool,
    pub winner: Option<String>,
    pub doc: Value,
}

pub fn rounds(parsed: &Parsed) -> Vec<Round> {
    let mut starts = BTreeMap::new();
    let mut ends = BTreeMap::new();
    let mut ordered_events: Vec<&Event> = parsed
        .events
        .iter()
        .filter(|e| {
            matches!(
                e["type"].as_str(),
                Some("valorant_round_started") | Some("valorant_round_ended")
            )
        })
        .collect();
    ordered_events.sort_by_key(|e| timestamp(e));
    for e in ordered_events {
        let Some(n) = e["round_number"].as_i64().filter(|&n| n > 0) else {
            continue;
        };
        match e["type"].as_str() {
            Some("valorant_round_started") => {
                starts.entry(n).or_insert(timestamp(e));
            }
            Some("valorant_round_ended") => {
                ends.entry(n).or_insert(e);
            }
            _ => {}
        }
    }
    let mut starts = starts.into_iter().peekable();
    let mut rounds = Vec::new();
    while let Some((number, start)) = starts.next() {
        let e = ends.get(&number).copied().unwrap_or(&Value::Null);
        let end = if e.is_null() {
            starts.peek().map_or(start, |(_, t)| *t)
        } else {
            timestamp(e)
        };
        let side = match e["winning_team_role"].as_str() {
            Some("attacker") => "attack",
            Some("defender") => "defense",
            _ => "unknown",
        };
        let winner = text(&e["winning_team"]);
        let mut doc = json!({"number": number, "start_ms": start, "end_ms": end.max(start),
                            "winner_team": side, "end_reason": e["end_reason"]});
        if let Some(team) = winner {
            doc["winner_team_name"] = json!(team);
            let other_team = match team {
                "Blue" => "Red",
                "Red" => "Blue",
                _ => "",
            };
            if !other_team.is_empty() && side != "unknown" {
                let other_side = if side == "attack" {
                    "defense"
                } else {
                    "attack"
                };
                doc["sides"] = json!({(team): side, (other_team): other_side});
            }
        }
        rounds.push(Round {
            number,
            start,
            live: start,
            live_known: false,
            winner: winner.map(str::to_owned),
            doc,
        });
    }
    let mut phases: Vec<_> = parsed.events("valorant_round_phase").collect();
    phases.sort_by_key(|e| timestamp(e));
    let mut last = &Value::Null;
    for e in phases {
        let t = timestamp(e);
        let i = rounds.partition_point(|r: &Round| r.start <= t);
        // The game sometimes says "live" again in the middle of a round.
        if let (true, Some(i)) = (e["phase"] == "live", i.checked_sub(1)) {
            if !(rounds[i].live_known && *last == "live") {
                rounds[i].live = t;
                rounds[i].live_known = true;
            }
        }
        last = &e["phase"];
    }
    rounds
}

/// Hardly any change for at least this long means nobody is playing: even a player who holds one
/// angle moves the mouse. The game leaves someone who disconnected standing where they were, and
/// may turn them once when it moves or kills them.
const GONE_MS: i64 = 20_000;
const GONE_CHANGES: usize = 2;

/// Whether a player was there for a round: still in the replay once the barriers dropped, and not
/// left standing without moving or looking around for the whole of it.
pub fn took_part(track: &[Sample], rounds: &[Round], round: usize) -> bool {
    let next = rounds.get(round + 1).map_or(i64::MAX, |r| r.start);
    let rows = &track[track.partition_point(|s| s.t < rounds[round].live)..];
    let rows = &rows[..rows.partition_point(|s| s.t < next)];
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return false;
    };
    let changed = |pair: &&[Sample]| {
        let view = |s: &Sample| (s.position.x, s.position.y, s.yaw, s.pitch);
        view(&pair[0]) != view(&pair[1])
    };
    let changes = rows.windows(2).filter(changed).count();
    last.t - first.t < GONE_MS || changes > GONE_CHANGES
}

pub fn round_at(rounds: &[Round], t: i64) -> Option<&Round> {
    rounds
        .partition_point(|r| r.start <= t)
        .checked_sub(1)
        .map(|i| &rounds[i])
}

pub fn nearest(track: &[Sample], t: i64) -> Option<&Sample> {
    let i = track.partition_point(|s| s.t < t);
    i.checked_sub(1)
        .and_then(|j| track.get(j))
        .into_iter()
        .chain(track.get(i))
        .min_by_key(|s| s.t.abs_diff(t))
        .filter(|s| s.t.abs_diff(t) <= 500)
}

pub fn position(track: &[Sample], t: i64) -> Point {
    let i = track.partition_point(|s| s.t < t);
    if i == 0 {
        return track[0].position;
    }
    if i == track.len() {
        return track[i - 1].position;
    }
    let (a, b) = (track[i - 1], track[i]);
    let f = (t - a.t) as f64 / (b.t - a.t) as f64;
    Point {
        x: a.position.x + f * (b.position.x - a.position.x),
        y: a.position.y + f * (b.position.y - a.position.y),
        z: a.position.z + f * (b.position.z - a.position.z),
    }
}

// Heights are above the recorded position, the middle of the body: 100 above the floor standing,
// 80 crouched. Fitted to a full match; see docs/math-review.md.
const EYE_STANDING: f64 = 76.0;
const EYE_CROUCHED: f64 = 58.0;
/// How long the eye takes to slide between the two, at a steady speed.
const CROUCH_MS: f64 = 280.0;
/// The centre of the head above the eye, in either stance.
const HEAD_ABOVE_EYE: f64 = 5.0;

/// One crouch change: when, whether it's down, and the eye height at that moment.
struct Crouch {
    t: i64,
    down: bool,
    from: f64,
}

/// Crouch changes by character. Characters without any are taken to be standing.
pub struct Stances(BTreeMap<Id, Vec<Crouch>>);

impl Crouch {
    fn eye_height(&self, t: i64) -> f64 {
        let moved = (EYE_STANDING - EYE_CROUCHED) * (t - self.t) as f64 / CROUCH_MS;
        if self.down {
            (self.from - moved).max(EYE_CROUCHED)
        } else {
            (self.from + moved).min(EYE_STANDING)
        }
    }
}

impl Stances {
    pub fn new(parsed: &Parsed) -> Self {
        let mut changes: BTreeMap<Id, Vec<(i64, bool)>> = BTreeMap::new();
        for e in parsed.events("valorant_crouch_changed") {
            if let Some(id) = integer(&e["character_net_guid"]) {
                let change = (timestamp(e), e["crouching"] == true);
                changes.entry(id).or_default().push(change);
            }
        }
        Self(
            changes
                .into_iter()
                .map(|(id, mut changes)| {
                    changes.sort_unstable();
                    let mut out: Vec<Crouch> = Vec::with_capacity(changes.len());
                    for (t, down) in changes {
                        let from = out.last().map_or(EYE_STANDING, |last| last.eye_height(t));
                        out.push(Crouch { t, down, from });
                    }
                    (id, out)
                })
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The last crouch change by `t` of the character the player has at `t`.
    fn latest(&self, track: &[Sample], t: i64) -> Option<&Crouch> {
        // The last row at a duplicate timestamp supplies the character for that instant.
        let i = track.partition_point(|s| s.t <= t).saturating_sub(1);
        let changes = self.0.get(&track.get(i)?.character)?;
        changes[..changes.partition_point(|c| c.t <= t)].last()
    }

    pub fn name(&self, track: &[Sample], t: i64) -> &'static str {
        match self.latest(track, t) {
            Some(c) if c.down => "crouch",
            Some(_) => "stand",
            None => "unknown",
        }
    }

    pub fn eye_height(&self, track: &[Sample], t: i64) -> f64 {
        self.latest(track, t)
            .map_or(EYE_STANDING, |c| c.eye_height(t))
    }

    pub fn head(&self, track: &[Sample], t: i64) -> Point {
        let mut head = position(track, t);
        head.z += self.eye_height(track, t) + HEAD_ABOVE_EYE;
        head
    }
}

/// Something about each player that changes now and then, by player, under its name in a clip. Empty
/// in output from before the parser read it.
pub struct Held {
    name: &'static str,
    rows: BTreeMap<Id, Vec<(i64, Value)>>,
}

impl Held {
    /// What they had in their hands.
    pub fn items(parsed: &Parsed, players: &Players) -> Self {
        Self::new(parsed, players, "valorant_equipped", "item")
    }

    /// How far they were zoomed in: 0, 1 or 2.
    pub fn zooms(parsed: &Parsed, players: &Players) -> Self {
        Self::new(parsed, players, "valorant_zoom", "level")
    }

    /// Whether the gun in their hands could fire.
    pub fn guns(parsed: &Parsed, players: &Players) -> Self {
        Self::new(parsed, players, "valorant_gun_state", "state")
    }

    fn new(parsed: &Parsed, players: &Players, event: &'static str, name: &'static str) -> Self {
        let mut switches: BTreeMap<Id, Vec<(i64, Value)>> = BTreeMap::new();
        for e in parsed.events(event) {
            let owner =
                integer(&e["character_net_guid"]).and_then(|guid| players.owners.get(&guid));
            if let Some(&owner) = owner {
                let item = match name {
                    "level" => json!(integer(&e[name])),
                    _ => json!(text(&e[name])),
                };
                switches
                    .entry(owner)
                    .or_default()
                    .push((timestamp(e), item));
            }
        }
        for rows in switches.values_mut() {
            rows.sort_by_key(|&(t, _)| t);
        }
        Self {
            name,
            rows: switches,
        }
    }

    /// From when until when each player reloaded, for reloads that touch `start` to `end`. A reload
    /// keeps its own start and end, so it can be shown from the right moment. For `guns`.
    pub fn reloads(&self, start: i64, end: i64) -> BTreeMap<Id, Vec<[i64; 2]>> {
        let spans = |rows: &Vec<(i64, Value)>| {
            rows.windows(2)
                .filter(|pair| pair[0].1 == "reloading" && pair[1].0 > start && pair[0].0 < end)
                .map(|pair| [pair[0].0, pair[1].0])
                .collect::<Vec<_>>()
        };
        self.rows
            .iter()
            .map(|(&id, rows)| (id, spans(rows)))
            .filter(|(_, spans)| !spans.is_empty())
            .collect()
    }

    /// What it was at `start` and every change until `end`.
    pub fn between(&self, player: Id, start: i64, end: i64) -> Vec<Value> {
        let rows = self.rows.get(&player).map_or(&[][..], Vec::as_slice);
        let first = rows.partition_point(|&(t, _)| t <= start).saturating_sub(1);
        let last = rows.partition_point(|&(t, _)| t <= end);
        rows[first.min(last)..last]
            .iter()
            .map(|(t, value)| json!({"t_ms": t, self.name: value}))
            .collect()
    }
}

/// The angle from the view direction to `target`: total, then signed yaw and pitch.
pub fn aim(yaw: f64, pitch: f64, eye: Point, target: Point) -> Option<[f64; 3]> {
    aim_error(yaw, pitch, eye, target).map(|error| error.map(|e| round(e, 3)))
}

/// `aim` before rounding.
pub fn aim_error(yaw: f64, pitch: f64, eye: Point, target: Point) -> Option<[f64; 3]> {
    let delta = target.minus(eye);
    let norm = delta.dot(delta).sqrt();
    if norm == 0.0 {
        return None;
    }
    let (y, p) = (yaw.to_radians(), pitch.to_radians());
    let view = Point {
        x: p.cos() * y.cos(),
        y: p.cos() * y.sin(),
        z: p.sin(),
    };
    let total = (view.dot(delta) / (view.dot(view).sqrt() * norm))
        .clamp(-1.0, 1.0)
        .acos()
        .to_degrees();
    let h = (delta.y.atan2(delta.x).to_degrees() - yaw + 180.0).rem_euclid(360.0) - 180.0;
    let v = delta.z.atan2(delta.x.hypot(delta.y)).to_degrees()
        - ((pitch + 180.0).rem_euclid(360.0) - 180.0);
    total.is_finite().then_some([total, h, v])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reload_lasts_until_the_gun_does_something_else() {
        let row = |t: i64, state: &str| (t, json!(state));
        let guns = Held {
            name: "state",
            rows: BTreeMap::from([
                (
                    1,
                    vec![row(0, "ready"), row(500, "reloading"), row(3000, "ready")],
                ),
                (
                    2,
                    vec![
                        row(0, "ready"),
                        row(9000, "reloading"),
                        row(9500, "drawing"),
                    ],
                ),
            ]),
        };
        assert_eq!(
            guns.reloads(1000, 2000),
            BTreeMap::from([(1, vec![[500, 3000]])])
        );
        assert_eq!(
            guns.reloads(3000, 9100),
            BTreeMap::from([(2, vec![[9000, 9500]])])
        );
    }

    #[test]
    fn someone_left_standing_took_no_part() {
        let round = |start| Round {
            number: 1,
            start,
            live: start + 1000,
            live_known: true,
            winner: None,
            doc: Value::Null,
        };
        let rounds = [round(0), round(60_000)];
        let track = |yaw: fn(i64) -> f64, until: i64| -> Vec<Sample> {
            let row = |i: i64| Sample {
                t: i * 500,
                character: 1,
                position: Point {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
                yaw: yaw(i),
                pitch: 0.0,
            };
            (0..until / 500).map(row).collect()
        };
        assert!(!took_part(&track(|_| 0.0, 60_000), &rounds, 0));
        // Turned once by the game.
        assert!(!took_part(&track(|i| (i / 60) as f64, 60_000), &rounds, 0));
        // Holding an angle, but with a hand on the mouse.
        assert!(took_part(&track(|i| (i / 10) as f64, 60_000), &rounds, 0));
        // Dead before they moved.
        assert!(took_part(&track(|_| 0.0, 5000), &rounds, 0));
        assert!(!took_part(&track(|i| i as f64, 60_000), &rounds, 1));
    }
}
