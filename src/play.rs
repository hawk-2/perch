//! The play a team ran in a round, as `gyre` reads it: its phases, how each ended and who did
//! what. Only the shape is here, so that any library can use a play without knowing how it was read.

use crate::model::Id;
use serde_json::Value;
use std::collections::BTreeMap;

/// Deaths and damage this long before and after a hit belong to it.
pub const BEFORE_MS: i64 = 2000;
pub const AFTER_MS: i64 = 3000;
pub const EXECUTE_PLAYERS: usize = 3;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Outcome {
    Planted,
    Won,
    Wiped,
    ForcedOff,
    Fake,
    PulledOut,
    Time,
}

impl Outcome {
    pub fn name(self) -> &'static str {
        match self {
            Outcome::Planted => "planted",
            Outcome::Won => "won",
            Outcome::Wiped => "wiped",
            Outcome::ForcedOff => "forced_off",
            Outcome::Fake => "fake",
            Outcome::PulledOut => "pulled_out",
            Outcome::Time => "time",
        }
    }

    /// Whether the attackers went away again.
    pub fn left(self) -> bool {
        matches!(
            self,
            Outcome::ForcedOff | Outcome::Fake | Outcome::PulledOut
        )
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sure {
    Clear,
    Likely,
    Unclear,
}

impl Sure {
    pub fn name(self) -> &'static str {
        match self {
            Sure::Clear => "clear",
            Sure::Likely => "likely",
            Sure::Unclear => "unclear",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Role {
    Entry,
    Group,
    Split,
    Lurk,
    Fake,
    Late,
    Out,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Role::Entry => "entry",
            Role::Group => "group",
            Role::Split => "split",
            Role::Lurk => "lurk",
            Role::Fake => "fake",
            Role::Late => "late",
            Role::Out => "out",
        }
    }
}

/// A stretch of the round.
pub struct Phase {
    pub kind: &'static str,
    pub site: Option<String>,
    pub from: i64,
    pub to: i64,
    /// When they stepped onto the site, or got closest to it.
    pub go: i64,
    pub who: Vec<Id>,
    pub ways: Vec<(String, Vec<Id>)>,
    pub style: &'static str,
    pub util: usize,
    pub lost: usize,
    pub killed: usize,
    pub damage: f64,
    pub on_site: usize,
    /// When everyone was still in place: `go`, or the first death if that came before.
    pub set: i64,
    /// From the first death to the end of it.
    pub fight_ms: i64,
    pub outcome: Option<Outcome>,
    pub sure: Sure,
    pub reasons: Vec<String>,
    pub roles: BTreeMap<Id, Role>,
}

impl Phase {
    pub fn new(kind: &'static str, site: Option<String>, from: i64, to: i64) -> Self {
        Self {
            kind,
            site,
            from,
            to,
            go: from,
            set: from,
            who: Vec::new(),
            ways: Vec::new(),
            style: "none",
            util: 0,
            lost: 0,
            killed: 0,
            damage: 0.0,
            on_site: 0,
            fight_ms: 0,
            outcome: None,
            sure: Sure::Clear,
            reasons: Vec::new(),
            roles: BTreeMap::new(),
        }
    }

    pub fn site(&self) -> &str {
        self.site.as_deref().unwrap_or("site")
    }

    pub fn is_hit(&self) -> bool {
        self.kind == "hit"
    }

    /// Whether they went for a site, or showed themselves at its entrance.
    pub fn went(&self) -> bool {
        self.is_hit() || self.kind == "show"
    }

    /// Whether a moment is part of it.
    pub fn covers(&self, t: i64) -> bool {
        (self.from - BEFORE_MS..=self.to + AFTER_MS).contains(&t)
    }

    pub fn role(&self, id: Id) -> Option<Role> {
        self.roles.get(&id).copied()
    }

    /// How they left, for a title. It doesn't take a side when it's too close to call.
    pub fn gone(&self) -> String {
        let site = self.site();
        match self.outcome {
            Some(Outcome::ForcedOff) if self.sure != Sure::Unclear => format!("Forced off {site}"),
            Some(Outcome::Fake) if self.sure != Sure::Unclear => format!("{site} fake"),
            Some(Outcome::Fake | Outcome::PulledOut)
                if self.kind == "show" || self.on_site == 0 =>
            {
                format!("Showed {site}")
            }
            _ => format!("Left {site}"),
        }
    }

    /// What players call it.
    pub fn label(&self) -> String {
        let name = match self.style {
            "contact" if self.who.len() < EXECUTE_PLAYERS => "hit",
            "contact" => "contact play",
            style => style,
        };
        format!("{} {name}", self.site())
    }
}

/// One round's play.
pub struct Play {
    pub round: i64,
    pub phases: Vec<Phase>,
    pub doc: Value,
}

impl Play {
    /// The hit that a moment is part of.
    pub fn hit(&self, t: i64) -> Option<&Phase> {
        let mut hits = self
            .phases
            .iter()
            .filter(|p| p.is_hit() && !p.roles.is_empty());
        hits.find(|p| p.covers(t))
    }

    /// The last hit by the group during a stretch of the round.
    pub fn hit_during(&self, from: i64, to: i64) -> Option<&Phase> {
        let mut hits = self
            .phases
            .iter()
            .filter(|p| p.is_hit() && !p.roles.is_empty());
        hits.rfind(|p| p.from <= to && p.to >= from)
    }

    pub fn doc(&self) -> &Value {
        &self.doc
    }
}
