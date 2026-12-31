//! What guides say about each map: the ways into every site and the spots enemies hold. It comes from
//! `data/clearing.json`.

use crate::{
    ground::{raised, BODY, HEAD},
    model::Point,
};
use serde::Deserialize;
use std::{collections::BTreeMap, sync::OnceLock};

const GUIDES: &str = include_str!("../data/clearing.json");
/// An enemy this close to a known spot was holding it, in units. Within the second they were near
/// enough to name the place by it. Higher or lower than the last is another floor.
pub const AT: f64 = 400.0;
const NEAR: f64 = 800.0;
const FLOOR: f64 = 200.0;

/// What is known about one map.
#[derive(Deserialize)]
struct Guide {
    spots: Vec<Spot>,
    ways: Vec<Way>,
}

/// A way for the attackers into a site or mid, seen from above.
#[derive(Deserialize)]
pub struct Way {
    /// "A", "B", "C" or "Mid".
    pub site: String,
    pub name: String,
    pub path: Vec<(f64, f64)>,
}

/// A place enemies often hold.
#[derive(Deserialize)]
pub struct Spot {
    pub name: String,
    pub site: String,
    /// On the floor. The height is unknown on a map without a mesh.
    pub at: (f64, f64, Option<f64>),
    /// Whether guides call it common, rather than one to know about.
    pub common: bool,
}

impl Spot {
    /// What to call it anywhere on the map.
    pub fn label(&self) -> String {
        if self.site.len() == 1 && !self.name.starts_with(&format!("{} ", self.site)) {
            format!("{} {}", self.site, self.name)
        } else {
            self.name.clone()
        }
    }

    /// Where the head of someone standing there is.
    pub fn head(&self) -> Option<Point> {
        let (x, y, z) = self.at;
        Some(Point { x, y, z: z? + HEAD })
    }
}

fn guide(map: &str) -> Option<&'static Guide> {
    static ALL: OnceLock<BTreeMap<String, Guide>> = OnceLock::new();
    let all = ALL.get_or_init(|| serde_json::from_str(GUIDES).expect("data/clearing.json"));
    all.get(map)
}

/// The common spots of a map, or none for one we don't know.
pub fn spots(map: &str) -> &'static [Spot] {
    guide(map).map_or(&[], |guide| &guide.spots)
}

/// The ways in of a map, or none for one we don't know.
pub fn ways(map: &str) -> &'static [Way] {
    guide(map).map_or(&[], |guide| &guide.ways)
}

/// The known spot closest to where someone stood, and how far from it they were.
pub fn closest(spots: &[Spot], stood: Point) -> Option<(&Spot, f64)> {
    let feet = raised(stood, -BODY);
    let far = |spot: &Spot| (spot.at.0 - feet.x).hypot(spot.at.1 - feet.y);
    spots
        .iter()
        .filter(|s| s.at.2.is_some_and(|z| (z - feet.z).abs() <= FLOOR))
        .map(|s| (s, far(s)))
        .filter(|&(_, far)| far <= NEAR)
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

/// The known spot someone was at: its name, whether guides call it common, and how far off they stood.
pub fn held(map: &str, stood: Point) -> Option<(String, bool, f64)> {
    let (spot, far) = closest(spots(map), stood)?;
    Some((spot.label(), spot.common, far))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spot(name: &str, x: f64, y: f64) -> Spot {
        Spot {
            name: name.into(),
            site: "A".into(),
            at: (x, y, Some(0.0)),
            common: true,
        }
    }

    fn at(x: f64, y: f64, z: f64) -> Point {
        Point { x, y, z }
    }

    #[test]
    fn a_place_is_named_by_the_closest_spot_on_the_same_floor() {
        let spots = [spot("Box", 0.0, 0.0), spot("Door", 500.0, 0.0)];
        let name = |x, z| closest(&spots, at(x, 0.0, z)).map(|(s, far)| (s.name.as_str(), far));
        assert_eq!(name(100.0, 100.0), Some(("Box", 100.0)));
        assert_eq!(name(300.0, 100.0), Some(("Door", 200.0)));
        assert_eq!(name(100.0, 500.0), None);
        assert_eq!(name(-900.0, 100.0), None);
    }

    /// Every step of every way in names a spot, and heights are there for every map with a mesh.
    #[test]
    fn the_guides_are_complete() {
        let all: BTreeMap<String, serde_json::Value> = serde_json::from_str(GUIDES).unwrap();
        assert_eq!(all.len(), 13);
        for (map, guide) in &all {
            let known = spots(map);
            assert!(known.len() >= 20, "{map}");
            let heights = known.iter().filter(|s| s.at.2.is_some()).count();
            let breeze = guide["name"] == "Breeze";
            assert_eq!(heights, if breeze { 0 } else { known.len() }, "{map}");
            for way in guide["ways"].as_array().unwrap() {
                let steps = way["steps"].as_array().unwrap();
                assert!(steps.len() >= 2, "{map} {}", way["name"]);
                for step in steps {
                    assert!((step["spot"].as_u64().unwrap() as usize) < known.len());
                }
            }
        }
        assert!(spots("/Game/Maps/Unknown/Unknown").is_empty());
    }
}
