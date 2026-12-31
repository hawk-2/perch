//! What a player and their teammates had checked at a moment.
//!
//! An angle is a direction an enemy could come out from: a place in the player's view, next to one
//! that isn't, that an enemy has had time to run to. It is checked if the player or a living
//! teammate had it on screen in the last few seconds. None of this uses where the enemies were.

use crate::{
    ground::{raised, units, Ground, HEAD},
    habits::alive_before,
    insights::Inputs,
    model::{nearest, Id, Point},
    sight::Walls,
    story::{team, Story},
};
use std::collections::{BTreeMap, BTreeSet};

/// How often views are read when looking back. A multiple of the 125 ms every upload keeps.
const STEP_MS: i64 = 250;
/// An enemy seen this recently is accounted for. After that they could be anywhere.
pub const RECENT_MS: i64 = 15_000;
/// A check is worth this long. After that an enemy could have walked back in.
pub const FRESH_MS: i64 = 5000;
/// Half the width of what counts as on screen, in degrees. The game shows 51.5 to each side.
pub const HALF_VIEW_DEG: f64 = 45.0;
/// Running with a knife out, in units per millisecond.
const RUN: f64 = 0.675;
/// Further than this, an angle isn't one to check.
const RANGE: f64 = 4000.0;
/// Enemies this close would be heard and seen whichever way the player faces.
const TOUCH: f64 = 300.0;
/// Directions this wide count as one angle.
const SECTOR_DEG: f64 = 30.0;

pub struct Watch<'a> {
    pub input: &'a Inputs<'a>,
    pub walls: &'a Walls,
    pub ground: Ground,
    /// How far every place is from where a side waits for the barriers, in units.
    reach: BTreeMap<String, BTreeMap<usize, f64>>,
}

/// Who had something on screen, and when.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    pub t: i64,
    pub by: Id,
}

/// One direction a player can be shot from.
pub struct Angle {
    /// Head height at the closest place in it that decides its state.
    pub to: Point,
    /// The latest look at it, if one is recent enough. `None` is unchecked.
    pub checked: Option<Look>,
}

/// Where a player's eyes are and which way they face.
#[derive(Clone, Copy)]
pub struct Eye {
    pub at: Point,
    pub yaw: f64,
    pub pitch: f64,
}

impl Eye {
    /// Whether a point is within the middle of the screen, measured level with the ground.
    pub fn on_screen(&self, to: Point) -> bool {
        let (dx, dy) = (to.x - self.at.x, to.y - self.at.y);
        let (sin, cos) = self.yaw.to_radians().sin_cos();
        let ahead = dx * cos + dy * sin;
        let edge = HALF_VIEW_DEG.to_radians().cos();
        ahead > 0.0 && ahead * ahead >= edge * edge * (dx * dx + dy * dy)
    }
}

/// Times to look back through from just before `t`, latest first.
fn back(t: i64, length: i64) -> impl Iterator<Item = i64> {
    let last = (t - 1).div_euclid(STEP_MS);
    (0..=length / STEP_MS)
        .map(move |i| (last - i) * STEP_MS)
        .take_while(move |&at| at >= t - length)
}

fn side<'a>(story: &'a Story, team: &str) -> &'a str {
    story.sides.get(team).map_or("", String::as_str)
}

impl<'a> Watch<'a> {
    pub fn new(input: &'a Inputs<'a>, walls: &'a Walls, stories: &[Story]) -> Self {
        let at = |id: Id, t: i64| Some(nearest(input.tracks.get(&id)?, t)?.position);
        let walked = stories.iter().flat_map(|s| {
            s.present.iter().flat_map(move |&id| {
                // Dead players' cameras fly through walls.
                let died = s
                    .moments
                    .iter()
                    .find(|m| m.is_death() && m.victim == Some(id));
                let until = died.map_or(s.end, |m| m.t);
                back(until, until - s.live).filter_map(move |t| at(id, t))
            })
        });
        let ground = Ground::new(walls, walked);
        let mut starts: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        for story in stories {
            for &id in &story.present {
                let places = starts
                    .entry(side(story, team(input, id)).to_owned())
                    .or_default();
                // The end of the buy phase, when players wait at the barriers.
                places.extend(back(story.live + 1, FRESH_MS).filter_map(|t| ground.at(at(id, t)?)));
            }
        }
        let reach = starts
            .into_iter()
            .map(|(side, places)| (side, ground.within(places, f64::INFINITY)))
            .collect();
        Self {
            input,
            walls,
            ground,
            reach,
        }
    }

    /// How far every place is from where a side waited for the barriers, in units.
    pub fn start_walks(&self, side: &str) -> Option<&BTreeMap<usize, f64>> {
        self.reach.get(side)
    }

    pub fn eye(&self, id: Id, t: i64) -> Option<Eye> {
        let track = self.input.tracks.get(&id)?;
        let sample = nearest(track, t)?;
        Some(Eye {
            at: raised(
                sample.position,
                self.input.stances.eye_height(track, sample.t),
            ),
            yaw: sample.yaw,
            pitch: sample.pitch,
        })
    }

    pub fn place(&self, id: Id, t: i64) -> Option<usize> {
        self.ground
            .at(nearest(self.input.tracks.get(&id)?, t)?.position)
    }

    pub fn mates(&self, story: &Story, id: Id, t: i64) -> Vec<Id> {
        let mine = team(self.input, id);
        let mut mates: Vec<_> = alive_before(story, t).into_iter().collect();
        mates.retain(|&other| other != id && team(self.input, other) == mine);
        mates
    }

    /// The last time before `t` that a player had a point in view and on screen.
    pub fn last_look(&self, story: &Story, id: Id, to: Point, t: i64, length: i64) -> Option<Look> {
        back(t, length.min(t - story.live))
            .find(|&at| {
                self.eye(id, at)
                    .is_some_and(|eye| eye.on_screen(to) && self.walls.clear(eye.at, to))
            })
            .map(|t| Look { t, by: id })
    }

    /// The angles a player was open to at `t`, starting from where they looked and going round,
    /// and whether each had been checked by then.
    pub fn angles(&mut self, story: &Story, id: Id, t: i64) -> Vec<Angle> {
        let Some(eye) = self.eye(id, t) else {
            return Vec::new();
        };
        let mine = team(self.input, id);
        let enemy = story.sides.iter().find(|(team, _)| *team != mine);
        let Some(reach) = enemy.and_then(|(_, side)| self.reach.get(side)) else {
            return Vec::new();
        };
        let time = (t - story.live) as f64 * RUN;
        let count = (360.0 / SECTOR_DEG) as usize;
        let mut sectors = vec![Vec::new(); count];
        let open: Vec<bool> = self
            .ground
            .places
            .iter()
            .map(|place| {
                let head = raised(place.at, HEAD);
                units(eye.at, head) <= RANGE && self.walls.clear(eye.at, head)
            })
            .collect();
        for (&i, _) in reach.iter().filter(|(_, &far)| far <= time) {
            let head = raised(self.ground.places[i].at, HEAD);
            let far = units(eye.at, head);
            // Out in the open nobody can come out from anywhere. The edge of the range is no corner.
            let hides = |&(next, _): &(usize, f64)| {
                !open[next] && units(eye.at, self.ground.places[next].at) <= RANGE
            };
            if !open[i] || far < TOUCH || !self.ground.places[i].next.iter().any(hides) {
                continue;
            }
            let delta = head.minus(eye.at);
            let turn = delta.y.atan2(delta.x).to_degrees() - eye.yaw;
            let sector = (turn / SECTOR_DEG).round().rem_euclid(count as f64) as usize;
            sectors[sector].push((far, i));
        }
        // Everyone's view over the last few seconds. The player's own includes this moment.
        let mut views = Vec::new();
        for by in self.mates(story, id, t).into_iter().chain([id]) {
            let now = (by == id).then_some(t);
            for at in now.into_iter().chain(back(t, FRESH_MS.min(t - story.live))) {
                if let (Some(eye), Some(place)) = (self.eye(by, at), self.place(by, at)) {
                    views.push((Look { t: at, by }, eye, place));
                }
            }
        }
        // The latest look comes first, and the player's own before a teammate's.
        views.sort_by_key(|(look, ..)| (-look.t, look.by != id));
        let mut angles = Vec::new();
        for mut places in sectors {
            places.sort_by(|a, b| a.0.total_cmp(&b.0));
            let looks: Vec<_> = places
                .iter()
                .map(|&(_, i)| {
                    let head = raised(self.ground.places[i].at, HEAD);
                    let look = views.iter().find(|(_, eye, place)| {
                        eye.on_screen(head) && self.ground.sees(self.walls, *place, i)
                    });
                    (head, look.map(|(look, ..)| *look))
                })
                .collect();
            let missed = looks.iter().filter(|(_, look)| look.is_none()).count();
            let unchecked = missed * 2 > looks.len();
            let nearest = looks.iter().find(|(_, look)| look.is_none() == unchecked);
            angles.extend(nearest.map(|&(to, checked)| Angle { to, checked }));
        }
        angles
    }
}
