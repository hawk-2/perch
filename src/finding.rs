//! One finding: what a player could have done better, or did well, at one moment. Any library can
//! make them; `analysis/src/findings.rs` collects them into `findings.json`.

use crate::{
    model::{Id, Point},
    watch::{Angle, Look},
};

/// What a finding is about. The viewer groups and draws by it.
#[derive(Clone, Copy, PartialEq)]
#[allow(dead_code)]
pub enum Topic {
    Angle,
    Choice,
    Aim,
}

#[derive(Clone, Copy, PartialEq)]
#[allow(dead_code)]
pub enum Tone {
    Fix,
    Good,
    Info,
}

/// Something to draw on the map.
#[derive(Clone)]
#[allow(dead_code)]
pub enum Mark {
    /// An angle or a line of sight. `state` is "unchecked", "checked" or "teammate"; for the last,
    /// `player` is the teammate who cleared it.
    Line {
        from: Point,
        to: Point,
        state: &'static str,
        player: Option<Id>,
    },
    /// A place. `state` is "stood", "better", "enemy", "trap" or "seen", where an enemy was last seen.
    Spot {
        at: Point,
        state: &'static str,
        player: Option<Id>,
    },
    /// A walk, and whose it was. `state` is "teammate", "enemy", or for the player's own "quiet" or
    /// "loud".
    Path {
        points: Vec<Point>,
        state: &'static str,
        player: Id,
    },
    /// A sound the player made, and how far it carried, in units.
    Sound { at: Point, radius: f64 },
    /// A corner to clear, by its place in the order, from 1. `at` is at head height.
    Step {
        at: Point,
        order: usize,
        name: String,
    },
    /// Where the crosshair should have been, at head height, and when.
    Aim { at: Point, t: i64 },
}

/// One cause of what happened, and whose it was. The text reads on from the player's name, or from
/// "You" for the player the finding is about. For `None`, nobody in particular, it's a sentence.
#[derive(Clone)]
pub struct Reason {
    pub player: Option<Id>,
    pub text: String,
}

#[derive(Clone)]
pub struct Finding {
    /// A stable name, such as "uncleared_angle". The list grows, so the viewer has a default icon.
    pub kind: &'static str,
    pub topic: Topic,
    pub tone: Tone,
    /// Who it is about.
    pub player: Id,
    pub opponent: Option<Id>,
    pub round: Option<i64>,
    /// Index of the duel it happened in.
    pub duel: Option<usize>,
    /// The moment to stop at, and when it was over if it lasted.
    pub t: i64,
    pub until: Option<i64>,
    /// 0 to 1.
    pub severity: f64,
    /// Under 40 characters.
    pub title: String,
    /// One short sentence on what happened.
    pub detail: String,
    /// One short sentence on what to do instead.
    pub better: Option<String>,
    /// Why it happened, the main cause first. Most findings say it all in `detail`.
    pub reasons: Vec<Reason>,
    /// The measurements behind it, by name.
    pub numbers: Vec<(&'static str, f64)>,
    pub marks: Vec<Mark>,
}

/// Lines from the player's eyes to each angle, coloured by who had checked it.
pub fn lines(eye: Point, angles: &[Angle], player: Id) -> Vec<Mark> {
    let line = |angle: &Angle| line(eye, angle.to, angle.checked, player);
    angles.iter().map(line).collect()
}

pub fn line(from: Point, to: Point, checked: Option<Look>, player: Id) -> Mark {
    let (state, by) = match checked {
        None => ("unchecked", None),
        Some(look) if look.by == player => ("checked", None),
        Some(look) => ("teammate", Some(look.by)),
    };
    Mark::Line {
        from,
        to,
        state,
        player: by,
    }
}

/// "1.5 s", or "12 s" when tenths don't matter.
pub fn seconds(ms: i64) -> String {
    let s = ms as f64 / 1000.0;
    if ms < 9500 {
        format!("{s:.1} s")
    } else {
        format!("{s:.0} s")
    }
}
