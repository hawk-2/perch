//! Each round told in order: who was there, who killed whom, trades, clutches and the chance of
//! winning. Everything that says something about a round starts from here.
//!
//! The rules behind each number (trade window, clutches, win chance) are in `docs/match-report.md`.

use crate::{
    habits,
    insights::{killing_blow, Inputs},
    model::{list, round, round_at, timestamp, took_part, Id},
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// A kill avenges a teammate if it comes this soon after the killer took them down.
pub const TRADE_MS: i64 = 5000;
/// Log-odds of the attackers winning at even numbers, before and after the plant: 48% and 60%.
const EVEN: f64 = -0.08;
const EVEN_PLANTED: f64 = 0.405;
/// How much being a player up is worth. Five against four wins 69%.
const EDGE: f64 = 4.39;
/// A round's end can be stamped a moment before the kill that ended it.
const SETTLED_MS: i64 = 250;
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Kill,
    /// Fall damage, the spike or a player's own ability.
    Death,
    Plant,
    Defuse,
    Explode,
    Revive,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Kill => "kill",
            Kind::Death => "death",
            Kind::Plant => "plant",
            Kind::Defuse => "defuse",
            Kind::Explode => "explode",
            Kind::Revive => "revive",
        }
    }
}

pub struct Moment {
    pub t: i64,
    pub kind: Kind,
    /// Who did it: the killer, planter or reviver.
    pub player: Option<Id>,
    /// Who it happened to.
    pub victim: Option<Id>,
    pub assists: Vec<Id>,
    pub weapon: Value,
    pub headshot: Value,
    pub wallbang: Option<bool>,
    pub first: bool,
    /// The kill in this round that this one avenged.
    pub trades: Option<usize>,
    /// Whether a teammate avenged the victim.
    pub traded: bool,
    /// Players alive on each team afterwards, by team.
    pub alive: BTreeMap<String, usize>,
    pub duel: Option<usize>,
    /// The attackers' chance of winning the round afterwards.
    pub chance: Option<f64>,
    /// For a kill: teammates of the victim who were close enough to answer it.
    pub near: Vec<Id>,
    /// Those of them who shot at the killer in time.
    pub tried: Vec<Id>,
}

impl Moment {
    fn new(t: i64, kind: Kind, player: Option<Id>, victim: Option<Id>) -> Self {
        Self {
            t,
            kind,
            player,
            victim,
            assists: Vec::new(),
            weapon: Value::Null,
            headshot: Value::Null,
            wallbang: None,
            first: false,
            trades: None,
            traded: false,
            alive: BTreeMap::new(),
            duel: None,
            chance: None,
            near: Vec::new(),
            tried: Vec::new(),
        }
    }

    pub fn is_death(&self) -> bool {
        matches!(self.kind, Kind::Kill | Kind::Death)
    }
}

pub struct Clutch {
    pub player: Id,
    pub enemies: usize,
    pub won: bool,
    pub t: i64,
}

/// One round, worked out from its events.
pub struct Story {
    pub number: i64,
    pub live: i64,
    pub live_known: bool,
    pub end: i64,
    pub winner: Option<String>,
    pub sides: BTreeMap<String, String>,
    pub present: BTreeSet<Id>,
    /// Alive when the round's last event was over.
    pub survivors: BTreeSet<Id>,
    pub moments: Vec<Moment>,
    pub clutches: Vec<Clutch>,
    /// Average loadout value per player, by team.
    pub loadouts: BTreeMap<String, f64>,
    pub score: BTreeMap<Id, i64>,
    pub damage: BTreeMap<Id, f64>,
    pub taken: BTreeMap<Id, f64>,
    /// Credits spent in the buy phase, for players whose credits are known.
    pub spent: BTreeMap<Id, i64>,
    /// Players on each team when the barriers drop.
    pub starting: BTreeMap<String, usize>,
    /// The attackers' chance when the barriers drop.
    pub opening: Option<f64>,
}

impl Story {
    pub fn kills(&self, id: Id) -> usize {
        self.moments
            .iter()
            .filter(|m| m.kind == Kind::Kill && m.player == Some(id))
            .count()
    }
    pub fn deaths(&self, id: Id) -> usize {
        self.moments
            .iter()
            .filter(|m| m.is_death() && m.victim == Some(id))
            .count()
    }
    pub fn assists(&self, id: Id) -> usize {
        self.moments
            .iter()
            .filter(|m| m.assists.contains(&id))
            .count()
    }
    /// Got a kill or an assist, survived, or was traded.
    pub fn kast(&self, id: Id) -> bool {
        self.survivors.contains(&id)
            || self.moments.iter().any(|m| {
                (m.kind == Kind::Kill && m.player == Some(id))
                    || m.assists.contains(&id)
                    || (m.victim == Some(id) && m.traded)
            })
    }
    pub fn first_kill(&self) -> Option<&Moment> {
        self.moments.iter().find(|m| m.first)
    }

    /// How much an event moved the round towards a team.
    pub fn swing(&self, index: usize, name: &str) -> Option<f64> {
        let before = match index.checked_sub(1) {
            Some(i) => self.moments[i].chance,
            None => self.opening,
        }?;
        let change = self.moments[index].chance? - before;
        Some(if on_side(self, "attack") == Some(name) {
            change
        } else {
            -change
        })
    }

    /// The best chance the losing team had, when, and the most players up they were.
    pub fn lost_from(&self) -> Option<(&str, f64, i64, i64)> {
        let loser = self
            .sides
            .keys()
            .find(|t| Some(*t) != self.winner.as_ref())?;
        self.winner.as_ref()?;
        let attacking = on_side(self, "attack") == Some(loser);
        let theirs = |attack: f64| if attacking { attack } else { 1.0 - attack };
        let moments = self
            .moments
            .iter()
            .filter_map(|m| Some((theirs(m.chance?), m.t)));
        let (best, t) = std::iter::once((theirs(self.opening?), self.live))
            .chain(moments)
            .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)))?;
        let during = self.moments.iter().filter(|m| m.t <= self.end);
        let counts = std::iter::once(&self.starting).chain(during.map(|m| &m.alive));
        let lead = counts.map(|alive| {
            let of = |ours: bool| -> usize {
                let teams = alive.iter().filter(|(t, _)| (*t == loser) == ours);
                teams.map(|(_, n)| n).sum()
            };
            of(true) as i64 - of(false) as i64
        });
        Some((loser, best, t, lead.max().unwrap_or(0).max(0)))
    }
}

pub fn team<'a>(input: &'a Inputs, id: Id) -> &'a str {
    &input.players.by_id[&id].team
}

/// The duel between these two that covers a moment.
pub fn duel_at(input: &Inputs, a: Id, b: Id, t: i64) -> Option<usize> {
    let covers = |d: &crate::combat::Duel| {
        (d.a.min(d.b), d.a.max(d.b)) == (a.min(b), a.max(b)) && d.start() <= t && t <= d.end()
    };
    (0..input.duels.len())
        .filter(|&i| covers(&input.duels[i]))
        .min_by_key(|&i| input.duels[i].last.abs_diff(t))
}

pub fn stories(input: &Inputs, insights: &Value) -> Vec<Story> {
    let mut out: Vec<Story> = input
        .rounds
        .iter()
        .map(|r| Story {
            number: r.number,
            live: r.live,
            live_known: r.live_known,
            end: r.doc["end_ms"].as_i64().unwrap_or(r.start),
            winner: r.winner.clone(),
            sides: r.doc["sides"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(team, side)| Some((team.clone(), side.as_str()?.to_owned())))
                .collect(),
            present: BTreeSet::new(),
            survivors: BTreeSet::new(),
            moments: Vec::new(),
            clutches: Vec::new(),
            loadouts: BTreeMap::new(),
            score: BTreeMap::new(),
            damage: BTreeMap::new(),
            taken: BTreeMap::new(),
            spent: BTreeMap::new(),
            starting: BTreeMap::new(),
            opening: None,
        })
        .collect();
    let index = |t| {
        let number = round_at(input.rounds, t)?.number;
        input.rounds.iter().position(|r| r.number == number)
    };
    let known =
        |v: &Value| crate::model::integer(v).filter(|id| input.players.by_id.contains_key(id));

    for (&id, track) in input.tracks {
        for (i, story) in out.iter_mut().enumerate() {
            if took_part(track, input.rounds, i) {
                story.present.insert(id);
            }
        }
    }
    for hit in input.damage.iter().filter(|d| d.attacker != d.victim) {
        if let Some(i) = index(hit.t) {
            *out[i].damage.entry(hit.attacker).or_default() += hit.lost;
            *out[i].taken.entry(hit.victim).or_default() += hit.lost;
        }
    }
    scores(input, &mut out, index);
    for row in list(&insights["economy"]) {
        let Some(story) = out
            .iter_mut()
            .find(|s| Some(s.number) == row["round"].as_i64())
        else {
            continue;
        };
        let mut values: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
        for player in list(&row["players"]) {
            let Some(id) = player["player_id"].as_str().and_then(parse_pid) else {
                continue;
            };
            let value = player["loadout_value"].as_f64().unwrap_or_default();
            values.entry(team(input, id)).or_default().push(value);
            let (start, left) = (&player["credits_start"], &player["credits_left"]);
            if let (Some(start), Some(left)) = (start.as_i64(), left.as_i64()) {
                story.spent.insert(id, (start - left).max(0));
            }
        }
        for (team, values) in values {
            let average = values.iter().sum::<f64>() / values.len() as f64;
            story.loadouts.insert(team.to_owned(), average);
        }
    }

    for kill in input.kills {
        let Some(i) = index(kill.t) else { continue };
        let killer = kill.attacker.filter(|_| {
            // Dying to yourself or a teammate isn't an enemy's kill.
            match (kill.attacker, kill.victim) {
                (Some(a), Some(v)) => {
                    a != v && (team(input, a) != team(input, v) || team(input, a) == "unknown")
                }
                _ => false,
            }
        });
        let kind = if killer.is_some() {
            Kind::Kill
        } else {
            Kind::Death
        };
        let mut moment = Moment::new(kill.t, kind, killer, kill.victim);
        moment.assists = kill.assists.clone();
        if let Some(killer) = killer {
            let blow = killing_blow(kill, input.damage);
            moment.weapon = json!(blow.and_then(|d| crate::insights::gun(&d.weapon)));
            moment.headshot = json!(kill.headshot.filter(|_| !moment.weapon.is_null()));
            moment.wallbang = blow.and_then(|d| d.wallbang);
            moment.duel = kill.victim.and_then(|v| duel_at(input, killer, v, kill.t));
        }
        out[i].moments.push(moment);
    }
    for e in input.parsed.events("valorant_revive") {
        let (Some(i), Some(player)) = (index(timestamp(e)), known(&e["player_state_net_guid"]))
        else {
            continue;
        };
        let by = known(&e["reviver_player_state_net_guid"]);
        out[i]
            .moments
            .push(Moment::new(timestamp(e), Kind::Revive, by, Some(player)));
    }
    for spike in list(&insights["spikes"]) {
        let Some(story) = out
            .iter_mut()
            .find(|s| Some(s.number) == spike["round"].as_i64())
        else {
            continue;
        };
        let planter = spike["planter_id"].as_str().and_then(parse_pid);
        let defuser = spike["defuser_id"].as_str().and_then(parse_pid);
        for (key, kind, player) in [
            ("planted_ms", Kind::Plant, planter),
            ("defused_ms", Kind::Defuse, defuser),
            ("exploded_ms", Kind::Explode, None),
        ] {
            // The attackers can still plant after winning the round. That changes nothing.
            if let Some(t) = spike[key]
                .as_i64()
                .filter(|&t| kind != Kind::Plant || t <= story.end)
            {
                story.moments.push(Moment::new(t, kind, player, None));
            }
        }
    }
    for story in &mut out {
        tell(input, story);
        odds(input, story);
        habits::answer(input, story);
    }
    out
}

pub fn parse_pid(id: &str) -> Option<Id> {
    id.strip_prefix("p-")?.parse().ok()
}

/// Combat score won in each round. The game sends running totals.
fn scores(input: &Inputs, out: &mut [Story], index: impl Fn(i64) -> Option<usize>) {
    let mut rows: Vec<_> = input
        .parsed
        .events("valorant_score")
        .filter_map(|e| {
            let id = crate::model::integer(&e["player_state_net_guid"])
                .filter(|id| input.players.by_id.contains_key(id))?;
            let score = e["score"]
                .as_i64()
                .filter(|s| (0..=1_000_000).contains(s))?;
            Some((timestamp(e), id, score))
        })
        .collect();
    rows.sort_unstable();
    if rows.is_empty() {
        return;
    }
    for story in out.iter_mut() {
        story.score = story.present.iter().map(|&id| (id, 0)).collect();
    }
    let mut last: BTreeMap<Id, i64> = BTreeMap::new();
    for (t, id, score) in rows {
        let before = last.insert(id, score).unwrap_or(0);
        if let Some(i) = index(t) {
            *out[i].score.entry(id).or_default() += score - before;
        }
    }
}

/// Put a round's events in order, then follow who is alive to find trades and clutches.
fn tell(input: &Inputs, story: &mut Story) {
    // The game stamps an event it causes at the same time, so keep kills ahead of what follows.
    story.moments.sort_by_key(|m| (m.t, !m.is_death()));
    let mut alive = story.present.clone();
    let mut clutched = BTreeSet::new();
    let count = |alive: &BTreeSet<Id>, name: &str| {
        alive.iter().filter(|&&id| team(input, id) == name).count()
    };
    let teams: BTreeSet<String> = story
        .present
        .iter()
        .map(|&id| team(input, id).to_owned())
        .filter(|t| t != "unknown")
        .collect();
    story.starting = teams
        .iter()
        .map(|t| (t.clone(), count(&alive, t)))
        .collect();
    let first = story.moments.iter().position(|m| m.kind == Kind::Kill);
    if let Some(first) = first {
        story.moments[first].first = true;
    }
    for i in 0..story.moments.len() {
        let (t, kind, player, victim) = {
            let m = &story.moments[i];
            (m.t, m.kind, m.player, m.victim)
        };
        match (kind, victim) {
            (Kind::Revive, Some(id)) => {
                alive.insert(id);
                // Not the last one alive after all.
                let mine = team(input, id);
                story.clutches.retain(|c| team(input, c.player) != mine);
                clutched.retain(|&other| team(input, other) != mine);
            }
            (Kind::Kill | Kind::Death, Some(id)) => {
                alive.remove(&id);
                // The latest unavenged teammate this victim killed.
                let avenged = (0..i).rev().find(|&j| {
                    let earlier = &story.moments[j];
                    kind == Kind::Kill
                        && earlier.kind == Kind::Kill
                        && earlier.player == Some(id)
                        && t - earlier.t <= TRADE_MS
                });
                if let (Some(j), Some(_)) = (avenged, player) {
                    story.moments[i].trades = Some(j);
                    // One kill avenges everyone the victim took down inside the window.
                    for earlier in &mut story.moments[..i] {
                        if earlier.kind == Kind::Kill
                            && earlier.player == Some(id)
                            && t - earlier.t <= TRADE_MS
                        {
                            earlier.traded = true;
                        }
                    }
                }
            }
            _ => (),
        }
        story.moments[i].alive = teams
            .iter()
            .map(|t| (t.clone(), count(&alive, t)))
            .collect();
        if !story.moments[i].is_death() || t > story.end {
            continue;
        }
        for name in &teams {
            let enemies: usize = teams
                .iter()
                .filter(|t| *t != name)
                .map(|t| count(&alive, t))
                .sum();
            let mut mine = alive.iter().filter(|&&id| team(input, id) == name);
            if let (Some(&last), None, true) = (mine.next(), mine.next(), enemies > 0) {
                let team_size = count(&story.present, name);
                if team_size > 1 && clutched.insert(last) {
                    story.clutches.push(Clutch {
                        player: last,
                        enemies,
                        won: story.winner.as_deref() == Some(name),
                        t,
                    });
                }
            }
        }
    }
    story.survivors = alive;
}

/// The team on a side this round.
pub fn on_side<'a>(story: &'a Story, side: &str) -> Option<&'a str> {
    let team = story.sides.iter().find(|(_, s)| *s == side);
    team.map(|(team, _)| team.as_str())
}

/// The attackers' estimated chance of winning, from who is alive and whether the spike is down.
///
/// One match can't give these odds, so they come from published win rates over 130 million
/// ranked rounds. See "Win chance" in `docs/match-report.md`.
pub fn chance(attackers: usize, defenders: usize, planted: bool) -> f64 {
    if defenders == 0 {
        return 1.0;
    }
    if attackers == 0 && !planted {
        return 0.0;
    }
    let even = if planted { EVEN_PLANTED } else { EVEN };
    let edge = ((attackers + 1) as f64 / (defenders + 1) as f64).ln();
    1.0 / (1.0 + (-(even + EDGE * edge)).exp())
}

fn odds(input: &Inputs, story: &mut Story) {
    let (Some(attack), Some(defense)) = (on_side(story, "attack"), on_side(story, "defense"))
    else {
        return;
    };
    let (attack, defense) = (attack.to_owned(), defense.to_owned());
    let present = |name: &str| {
        story
            .present
            .iter()
            .filter(|&&id| team(input, id) == name)
            .count()
    };
    if present(&attack) == 0 || present(&defense) == 0 {
        return;
    }
    story.opening = Some(chance(present(&attack), present(&defense), false));
    let mut planted = false;
    let last = story
        .moments
        .iter()
        .rposition(|m| m.t <= story.end + SETTLED_MS);
    let result = story
        .winner
        .as_ref()
        .map(|w| f64::from(u8::from(*w == attack)));
    for i in 0..story.moments.len() {
        let m = &mut story.moments[i];
        planted |= m.kind == Kind::Plant;
        let alive = |name: &str| m.alive.get(name).copied().unwrap_or(0);
        // The last event of the round is the one that decided it.
        let decided = Some(i) >= last || matches!(m.kind, Kind::Defuse | Kind::Explode);
        m.chance = result
            .filter(|_| decided)
            .or_else(|| Some(chance(alive(&attack), alive(&defense), planted)));
    }
}

/// `a / b`, or null when there's nothing to divide by. It keeps five decimals, so that rounding
/// it again for the screen gives the same number as rounding once.
pub fn per(a: f64, b: usize) -> Option<f64> {
    (b > 0).then(|| round(a / b as f64, 5))
}

pub fn duel_id(index: Option<usize>) -> Option<String> {
    index.map(|i| format!("d{:03}", i + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The formula against the published win rates it was fitted to.
    #[test]
    fn win_chance_matches_published_rates() {
        let near = |got: f64, published: f64| {
            assert!((got - published).abs() < 0.03, "{got} against {published}");
        };
        near(chance(5, 5, false), 0.48);
        near(chance(5, 4, false), 0.69);
        near(chance(4, 4, true), 0.60);
        near(chance(4, 5, true), 0.38);
        assert_eq!(chance(2, 0, false), 1.0);
        assert_eq!(chance(0, 2, false), 0.0);
        // The spike can still go off with no attacker left.
        assert!(chance(0, 1, true) > 0.0);
    }
}
