//! Where a player can stand, how far apart those places are, and which can see each other.
//!
//! The map's mesh says where the walls and floors are, but not which floors a player can reach.
//! So the ground starts from places where someone walked in this match and spreads from there, a
//! step or a jump at a time, until walls stop it.

use crate::{model::Point, sight::Walls};
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, VecDeque};

/// Width of one place, in game units.
const CELL: f64 = 150.0;
/// The recorded position is the middle of the body, this far above the floor when standing.
pub const BODY: f64 = 100.0;
/// Head height above the floor, standing. Eyes are close enough to it to use one number, which
/// makes sight between two places the same both ways.
pub const HEAD: f64 = 180.0;
/// The highest a player can jump up, and the furthest drop that still counts as one step.
const JUMP: f64 = 120.0;
const DROP: f64 = 150.0;
/// Floors this close in height are the same floor.
const SAME_FLOOR: f64 = 60.0;
/// Heights a body needs clear to walk from one place to the next.
const BODY_CLEAR: [f64; 2] = [60.0, 130.0];
/// Haven has 2,600. The limit is for a mesh with no outer walls: sight between places takes a byte
/// a pair, and a browser has to hold it.
const MAX_PLACES: usize = 8_000;

pub struct Place {
    /// The middle of its floor.
    pub at: Point,
    /// Places one step away, with the distance in units.
    pub next: Vec<(usize, f64)>,
}

pub struct Ground {
    pub places: Vec<Place>,
    columns: BTreeMap<(i64, i64), Vec<usize>>,
    /// Whether two places see each other: 0 for not looked up yet, 1 for no, 2 for yes.
    seen: Vec<u8>,
}

pub fn raised(p: Point, by: f64) -> Point {
    Point { z: p.z + by, ..p }
}

pub fn units(a: Point, b: Point) -> f64 {
    let delta = a.minus(b);
    delta.dot(delta).sqrt()
}

fn column(p: Point) -> (i64, i64) {
    ((p.x / CELL).floor() as i64, (p.y / CELL).floor() as i64)
}

fn middle((x, y): (i64, i64), z: f64) -> Point {
    let at = |i: i64| (i as f64 + 0.5) * CELL;
    Point {
        x: at(x),
        y: at(y),
        z,
    }
}

/// Every place within `limit` units of the nearest of `from`, where `next` has the steps.
fn spread<'a>(
    next: impl Fn(usize) -> &'a Vec<(usize, f64)>,
    from: impl IntoIterator<Item = usize>,
    limit: f64,
) -> BTreeMap<usize, f64> {
    // Whole units, so the heap has an order.
    let start = from.into_iter().map(|i| (std::cmp::Reverse(0u64), i));
    let mut queue: BinaryHeap<_> = start.collect();
    let mut found = BTreeMap::new();
    while let Some((std::cmp::Reverse(far), i)) = queue.pop() {
        if found.contains_key(&i) {
            continue;
        }
        found.insert(i, far as f64);
        for &(j, step) in next(i) {
            let far = far + step.round() as u64;
            if far as f64 <= limit && !found.contains_key(&j) {
                queue.push((std::cmp::Reverse(far), j));
            }
        }
    }
    found
}

impl Ground {
    /// `walked` is where players were, as recorded: the middle of the body.
    pub fn new(walls: &Walls, walked: impl Iterator<Item = Point>) -> Self {
        let mut ground = Self {
            places: Vec::new(),
            columns: BTreeMap::new(),
            seen: Vec::new(),
        };
        let mut queue = VecDeque::new();
        let mut tried = BTreeSet::new();
        for p in walked {
            let key = column(p);
            if !tried.insert((key, (p.z / BODY).round() as i64)) {
                continue;
            }
            let centre = middle(key, p.z);
            if !walls.clear(p, centre) {
                continue;
            }
            // The mesh also has nothing under a player who is off the map.
            let floor = walls.first_hit(raised(centre, 20.0), raised(centre, -250.0));
            if let Some(floor) = floor.filter(|f| ground.find(key, f.z).is_none()) {
                queue.push_back(ground.add(key, floor));
            }
        }
        while let Some(i) = queue.pop_front() {
            let from = ground.places[i].at;
            let (x, y) = column(from);
            for (dx, dy) in [
                (1, 0),
                (-1, 0),
                (0, 1),
                (0, -1),
                (1, 1),
                (1, -1),
                (-1, 1),
                (-1, -1),
            ] {
                let key = (x + dx, y + dy);
                let centre = middle(key, from.z);
                let Some(floor) = walls.first_hit(raised(centre, JUMP), raised(centre, -DROP))
                else {
                    continue;
                };
                let level = from.z.max(floor.z);
                let fits = BODY_CLEAR.iter().all(|height| {
                    let z = level + height;
                    walls.clear(Point { z, ..from }, Point { z, ..floor })
                });
                if !fits {
                    continue;
                }
                let j = match ground.find(key, floor.z) {
                    Some(j) => j,
                    None if ground.places.len() >= MAX_PLACES => continue,
                    None => {
                        let j = ground.add(key, floor);
                        queue.push_back(j);
                        j
                    }
                };
                let far = units(from, ground.places[j].at);
                ground.places[i].next.push((j, far));
            }
        }
        let count = ground.places.len();
        ground.seen = vec![0; count * count];
        ground
    }

    fn add(&mut self, key: (i64, i64), at: Point) -> usize {
        let i = self.places.len();
        self.places.push(Place {
            at,
            next: Vec::new(),
        });
        self.columns.entry(key).or_default().push(i);
        i
    }

    fn find(&self, key: (i64, i64), z: f64) -> Option<usize> {
        let off = |i: usize| (self.places[i].at.z - z).abs();
        let here = self.columns.get(&key)?.iter().copied();
        here.filter(|&i| off(i) <= SAME_FLOOR)
            .min_by(|&a, &b| off(a).total_cmp(&off(b)))
    }

    /// The place a player is at, from their recorded position. Someone in the air or on a ledge
    /// is at the closest one.
    pub fn at(&self, position: Point) -> Option<usize> {
        let feet = raised(position, -BODY);
        let (x, y) = column(feet);
        (-1..=1)
            .flat_map(|dx| (-1..=1).map(move |dy| (x + dx, y + dy)))
            .filter_map(|key| self.columns.get(&key))
            .flatten()
            .copied()
            .map(|i| (units(self.places[i].at, feet), i))
            .filter(|(far, _)| *far <= 2.0 * CELL)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, i)| i)
    }

    /// Whether players standing at two places would see each other's heads.
    pub fn sees(&mut self, walls: &Walls, a: usize, b: usize) -> bool {
        let count = self.places.len();
        let slot = a.min(b) * count + a.max(b);
        if self.seen[slot] == 0 {
            let head = |i: usize| raised(self.places[i].at, HEAD);
            self.seen[slot] = 1 + u8::from(walls.clear(head(a), head(b)));
        }
        self.seen[slot] == 2
    }

    /// Every place within a walk of `limit` units from the nearest of `from`, with the length of
    /// the walk.
    pub fn within(
        &self,
        from: impl IntoIterator<Item = usize>,
        limit: f64,
    ) -> BTreeMap<usize, f64> {
        spread(|i| &self.places[i].next, from, limit)
    }

    /// Every place that the nearest of `to` can be reached from, with the length of the walk. It
    /// isn't `within`, as nobody climbs back up a drop.
    pub fn towards(&self, to: impl IntoIterator<Item = usize>) -> BTreeMap<usize, f64> {
        let mut before = vec![Vec::new(); self.places.len()];
        for (i, place) in self.places.iter().enumerate() {
            for &(j, step) in &place.next {
                before[j].push((i, step));
            }
        }
        spread(|i| &before[i], to, f64::INFINITY)
    }

    /// The shortest way from `to` back to where a walk started, `walk` being what `within` found.
    pub fn way(&self, walk: &BTreeMap<usize, f64>, to: usize) -> Vec<Point> {
        let mut here = to;
        let mut points = Vec::new();
        while let Some(&far) = walk.get(&here) {
            points.push(self.places[here].at);
            // A step can be one-way, such as a drop, so look at who leads here.
            let closer = walk
                .iter()
                .filter(|(_, &before)| before < far)
                .flat_map(|(&i, &before)| {
                    let steps = self.places[i].next.iter();
                    steps
                        .filter(|(j, _)| *j == here)
                        .map(move |(_, step)| (before + step.round(), i))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            let Some((_, i)) = closer else { break };
            here = i;
        }
        points
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two 9 m rooms at different heights, with a wall between them that has a gap at one end.
    fn rooms(step: f64) -> Ground {
        let quad = |a: [f64; 3], b: [f64; 3], c: [f64; 3], d: [f64; 3]| [[a, b, c], [a, c, d]];
        let floor = |x: f64, z: f64| {
            quad(
                [x, 0., z],
                [x + 900., 0., z],
                [x + 900., 900., z],
                [x, 900., z],
            )
        };
        let wall = quad(
            [900., 0., -500.],
            [900., 600., -500.],
            [900., 600., 900.],
            [900., 0., 900.],
        );
        let parts = floor(0., 0.).into_iter().chain(floor(900., step));
        let walls = Walls::new(parts.chain(wall).collect());
        let start = Point {
            x: 100.,
            y: 100.,
            z: 100.,
        };
        Ground::new(&walls, [start].into_iter())
    }

    fn place(ground: &Ground, x: f64, y: f64, z: f64) -> Option<usize> {
        ground.at(Point { x, y, z: z + BODY })
    }

    #[test]
    fn ground_spreads_through_gaps_and_up_steps_but_not_walls_or_cliffs() {
        let ground = rooms(90.0);
        assert_eq!(ground.places.len(), 72);
        let near = place(&ground, 825., 75., 0.).unwrap();
        let far = place(&ground, 975., 75., 90.).unwrap();
        // Next to each other, but the way is round the end of the wall.
        let walk = ground.within([near], f64::INFINITY);
        assert!((1300.0..1450.0).contains(&walk[&far]), "{}", walk[&far]);
        let way = ground.way(&walk, far);
        assert!(way.iter().any(|p| p.y > 600.0));
        assert_eq!(units(way[way.len() - 1], ground.places[near].at), 0.0);

        assert_eq!(rooms(200.0).places.len(), 36);
    }
}
