//! Line of sight through a map's collision mesh.
//!
//! The mesh is binary glTF in metres, with glTF x, y, z = game x, z, y. It never goes in this
//! repository: whoever runs the analysis passes a folder of meshes named after the maps.

use crate::model::Point;
use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};

const UNITS_PER_METRE: f64 = 100.0;
/// Triangles this close to either end of a line don't block it.
const END_MARGIN: f64 = 2.0;
/// Triangles in a leaf of the tree.
const LEAF: usize = 4;
/// Far more nesting than an exported map has. It also stops a node that contains itself.
const MAX_DEPTH: usize = 64;

type Vec3 = [f64; 3];
type Triangle = [Vec3; 3];

struct Node {
    min: Vec3,
    max: Vec3,
    /// A leaf holds `count` triangles from `first`. A branch has `count` 0, its left child next
    /// to it, and its right child at `first`.
    first: usize,
    count: usize,
}

/// A map's walls, in a bounding-box tree.
pub struct Walls {
    triangles: Vec<Triangle>,
    nodes: Vec<Node>,
}

/// The mesh of a map in `folder`, named as the viewer and the site builder name it: the display
/// name in lower case, with a dash for everything that isn't a letter or digit.
pub fn mesh_path(folder: &Path, map_name: &str) -> Option<PathBuf> {
    let words: Vec<_> = map_name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let path = folder.join(format!("{}.glb", words.join("-")));
    (!words.is_empty() && path.is_file()).then_some(path)
}

impl Walls {
    /// The walls in a binary glTF file.
    pub fn read(glb: &[u8]) -> Result<Self> {
        Ok(Self::new(Glb::open(glb)?.triangles()?))
    }

    pub fn new(mut triangles: Vec<Triangle>) -> Self {
        let mut nodes = Vec::new();
        if !triangles.is_empty() {
            let count = triangles.len();
            build(&mut triangles, 0, count, &mut nodes);
        }
        Self { triangles, nodes }
    }

    /// Whether the straight line between two points crosses no triangle.
    pub fn clear(&self, from: Point, to: Point) -> bool {
        self.crossings(from, to, |_| true).is_none()
    }

    /// The first thing on the straight line between two points.
    pub fn first_hit(&self, from: Point, to: Point) -> Option<Point> {
        let mut first = f64::INFINITY;
        self.crossings(from, to, |at| {
            first = first.min(at);
            false
        });
        first.is_finite().then_some(Point {
            x: from.x + first * (to.x - from.x),
            y: from.y + first * (to.y - from.y),
            z: from.z + first * (to.z - from.z),
        })
    }

    /// Pass how far along the line each triangle is crossed to `stop`, until it says to stop.
    /// Returns where it stopped.
    fn crossings(&self, from: Point, to: Point, mut stop: impl FnMut(f64) -> bool) -> Option<f64> {
        let start = [from.x, from.y, from.z];
        let line = sub([to.x, to.y, to.z], start);
        let length = dot(line, line).sqrt();
        if length <= 2.0 * END_MARGIN || self.nodes.is_empty() {
            return None;
        }
        let (near, far) = (END_MARGIN / length, 1.0 - END_MARGIN / length);
        let mut pending = vec![0];
        while let Some(i) = pending.pop() {
            let node = &self.nodes[i];
            if !crosses_box(start, line, node, near, far) {
                continue;
            }
            if node.count == 0 {
                pending.extend([i + 1, node.first]);
                continue;
            }
            let hit = self.triangles[node.first..node.first + node.count]
                .iter()
                .filter_map(|t| crossing(start, line, t))
                .find(|at| (near..=far).contains(at) && stop(*at));
            if hit.is_some() {
                return hit;
            }
        }
        None
    }
}

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn build(triangles: &mut [Triangle], first: usize, count: usize, nodes: &mut Vec<Node>) {
    let part = &mut triangles[first..first + count];
    let (mut min, mut max) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for corner in part.iter().flatten() {
        for axis in 0..3 {
            min[axis] = min[axis].min(corner[axis]);
            max[axis] = max[axis].max(corner[axis]);
        }
    }
    let index = nodes.len();
    nodes.push(Node {
        min,
        max,
        first,
        count,
    });
    if count <= LEAF {
        return;
    }
    let size = sub(max, min);
    let axis = (0..3).max_by(|&a, &b| size[a].total_cmp(&size[b])).unwrap();
    let centre = |t: &Triangle| t[0][axis] + t[1][axis] + t[2][axis];
    let half = count / 2;
    part.select_nth_unstable_by(half, |a, b| centre(a).total_cmp(&centre(b)));
    build(triangles, first, half, nodes);
    let right = nodes.len();
    build(triangles, first + half, count - half, nodes);
    nodes[index].first = right;
    nodes[index].count = 0;
}

fn crosses_box(start: Vec3, line: Vec3, node: &Node, mut near: f64, mut far: f64) -> bool {
    for axis in 0..3 {
        if line[axis] == 0.0 {
            if start[axis] < node.min[axis] || start[axis] > node.max[axis] {
                return false;
            }
            continue;
        }
        let a = (node.min[axis] - start[axis]) / line[axis];
        let b = (node.max[axis] - start[axis]) / line[axis];
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    near <= far
}

/// How far along the line it crosses the triangle, from either side (Möller and Trumbore).
fn crossing(start: Vec3, line: Vec3, [a, b, c]: &Triangle) -> Option<f64> {
    let (ab, ac) = (sub(*b, *a), sub(*c, *a));
    let p = cross(line, ac);
    let det = dot(ab, p);
    if det.abs() < 1e-9 {
        return None;
    }
    let from_a = sub(start, *a);
    let u = dot(from_a, p) / det;
    let q = cross(from_a, ab);
    let v = dot(line, q) / det;
    (u >= 0.0 && v >= 0.0 && u + v <= 1.0).then(|| dot(ac, q) / det)
}

/// A 4 by 4 matrix, by column as glTF has it.
type Matrix = [f64; 16];

const IDENTITY: Matrix = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| (0..4).map(|k| a[k * 4 + i % 4] * b[i / 4 * 4 + k]).sum())
}

struct Glb<'a> {
    json: Value,
    data: &'a [u8],
}

impl<'a> Glb<'a> {
    fn open(file: &'a [u8]) -> Result<Self> {
        ensure!(file.get(..4) == Some(b"glTF"), "not a binary glTF file");
        let chunk = |at: usize, kind: &[u8]| -> Result<&'a [u8]> {
            let size = file.get(at..at + 4).context("the file is cut short")?;
            let size = u32::from_le_bytes(size.try_into()?) as usize;
            ensure!(file.get(at + 4..at + 8) == Some(kind), "missing a chunk");
            file.get(at + 8..at + 8 + size)
                .context("the file is cut short")
        };
        let json = chunk(12, b"JSON")?;
        let data = chunk(20 + json.len(), b"BIN\0")?;
        Ok(Self {
            json: serde_json::from_slice(json)?,
            data,
        })
    }

    fn triangles(&self) -> Result<Vec<Triangle>> {
        let scene = self.json["scene"].as_u64().unwrap_or(0) as usize;
        let roots = self.json["scenes"][scene]["nodes"].as_array();
        let mut out = Vec::new();
        for node in roots.context("the scene has no nodes")? {
            self.node(node, &IDENTITY, 0, &mut out)?;
        }
        ensure!(!out.is_empty(), "the mesh has no triangles");
        Ok(out)
    }

    fn node(
        &self,
        index: &Value,
        parent: &Matrix,
        depth: usize,
        out: &mut Vec<Triangle>,
    ) -> Result<()> {
        ensure!(depth < MAX_DEPTH, "nodes are nested too deeply");
        let node = &self.json["nodes"][position(index)?];
        ensure!(node.is_object(), "missing node {index}");
        let matrix = multiply(parent, &local(node)?);
        if !node["mesh"].is_null() {
            let mesh = &self.json["meshes"][position(&node["mesh"])?];
            for primitive in mesh["primitives"].as_array().context("missing a mesh")? {
                self.primitive(primitive, &matrix, out)?;
            }
        }
        for child in node["children"].as_array().into_iter().flatten() {
            self.node(child, &matrix, depth + 1, out)?;
        }
        Ok(())
    }

    fn primitive(&self, primitive: &Value, matrix: &Matrix, out: &mut Vec<Triangle>) -> Result<()> {
        ensure!(
            primitive["mode"].as_u64().unwrap_or(4) == 4,
            "only triangle lists are supported"
        );
        let corners: Vec<Vec3> = self
            .accessor(&primitive["attributes"]["POSITION"], "VEC3")?
            .chunks_exact(3)
            .map(|p| {
                let to = |row: usize| {
                    let moved = matrix[row] * p[0]
                        + matrix[4 + row] * p[1]
                        + matrix[8 + row] * p[2]
                        + matrix[12 + row];
                    moved * UNITS_PER_METRE
                };
                [to(0), to(2), to(1)]
            })
            .collect();
        let order: Vec<usize> = if primitive["indices"].is_null() {
            (0..corners.len()).collect()
        } else {
            let indices = self.accessor(&primitive["indices"], "SCALAR")?;
            indices.into_iter().map(|i| i as usize).collect()
        };
        for [a, b, c] in order.as_chunks::<3>().0 {
            let corner = |i: &usize| corners.get(*i).copied().context("missing a corner");
            out.push([corner(a)?, corner(b)?, corner(c)?]);
        }
        Ok(())
    }

    /// Every number in an accessor, in order.
    fn accessor(&self, index: &Value, kind: &str) -> Result<Vec<f64>> {
        let accessor = &self.json["accessors"][position(index)?];
        ensure!(accessor["type"] == kind, "an accessor isn't {kind}");
        ensure!(
            accessor["sparse"].is_null(),
            "sparse accessors aren't supported"
        );
        let width = if kind == "VEC3" { 3 } else { 1 };
        let (size, read): (usize, fn(&[u8]) -> f64) = match accessor["componentType"].as_u64() {
            Some(5126) => (4, |b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]).into()),
            Some(5125) => (4, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]).into()),
            Some(5123) => (2, |b| u16::from_le_bytes([b[0], b[1]]).into()),
            Some(5121) => (1, |b| b[0].into()),
            other => bail!("component type {other:?} isn't supported"),
        };
        let view = &self.json["bufferViews"][position(&accessor["bufferView"])?];
        let optional = |v: &Value| v.as_u64().unwrap_or(0) as usize;
        let stride = match optional(&view["byteStride"]) {
            0 => size * width,
            stride => stride,
        };
        let start = optional(&view["byteOffset"]).saturating_add(optional(&accessor["byteOffset"]));
        let data = self
            .data
            .get(start..)
            .context("an accessor is out of range")?;
        let mut out = Vec::new();
        for i in 0..position(&accessor["count"])? {
            let row = i
                .checked_mul(stride)
                .and_then(|at| data.get(at..)?.get(..size * width))
                .context("an accessor is out of range")?;
            out.extend(row.chunks_exact(size).map(read));
        }
        Ok(out)
    }
}

fn position(v: &Value) -> Result<usize> {
    Ok(v.as_u64().context("expected an index")? as usize)
}

/// A node's own transform: a matrix, or a move, turn and scale.
fn local(node: &Value) -> Result<Matrix> {
    let numbers = |key: &str, default: &[f64]| -> Result<Vec<f64>> {
        let Some(values) = node[key].as_array() else {
            return Ok(default.to_vec());
        };
        let values: Vec<_> = values.iter().filter_map(Value::as_f64).collect();
        ensure!(values.len() == default.len(), "a node has a bad {key}");
        Ok(values)
    };
    if !node["matrix"].is_null() {
        let matrix = numbers("matrix", &IDENTITY)?;
        return Ok(std::array::from_fn(|i| matrix[i]));
    }
    let t = numbers("translation", &[0.; 3])?;
    let s = numbers("scale", &[1.; 3])?;
    let q = numbers("rotation", &[0., 0., 0., 1.])?;
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    Ok([
        (1. - 2. * (y * y + z * z)) * s[0],
        2. * (x * y + z * w) * s[0],
        2. * (x * z - y * w) * s[0],
        0.,
        2. * (x * y - z * w) * s[1],
        (1. - 2. * (x * x + z * z)) * s[1],
        2. * (y * z + x * w) * s[1],
        0.,
        2. * (x * z + y * w) * s[2],
        2. * (y * z - x * w) * s[2],
        (1. - 2. * (x * x + y * y)) * s[2],
        0.,
        t[0],
        t[1],
        t[2],
        1.,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn point(x: f64, y: f64, z: f64) -> Point {
        Point { x, y, z }
    }

    /// A 4 by 4 m wall in the glTF plane x = 0, moved 5 m along x and 1 m along z (game y) by its
    /// node, whose parent doubles the move.
    fn wall_glb() -> Vec<u8> {
        let corners: [f32; 12] = [0., 0., 0., 0., 4., 0., 0., 4., 4., 0., 0., 4.];
        let mut data: Vec<u8> = corners.iter().flat_map(|c| c.to_le_bytes()).collect();
        data.extend([0u16, 1, 2, 0, 2, 3].iter().flat_map(|i| i.to_le_bytes()));
        let mut json = json!({
            "scenes": [{"nodes": [0]}],
            "nodes": [{"children": [1], "scale": [2, 1, 1]}, {"mesh": 0, "translation": [2.5, 0, 1]}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "indices": 1}]}],
            "accessors": [{"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3"},
                          {"bufferView": 1, "componentType": 5123, "count": 6, "type": "SCALAR"}],
            "bufferViews": [{"byteLength": 48}, {"byteOffset": 48, "byteLength": 12}]
        })
        .to_string();
        while !json.len().is_multiple_of(4) {
            json.push(' ');
        }
        let mut glb = b"glTF\x02\0\0\0\0\0\0\0".to_vec();
        for (kind, chunk) in [(b"JSON", json.as_bytes()), (b"BIN\0", &data)] {
            glb.extend((chunk.len() as u32).to_le_bytes());
            glb.extend(kind);
            glb.extend(chunk);
        }
        glb
    }

    #[test]
    fn a_mesh_blocks_sight_where_the_game_has_the_wall() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("two-words.glb"), wall_glb()).unwrap();
        assert!(mesh_path(dir.path(), "Haven").is_none());
        assert!(mesh_path(dir.path(), "Two Words").is_some());
        assert!(mesh_path(dir.path(), "../two-words").is_some());
        let walls = Walls::read(&wall_glb()).unwrap();
        // The wall stands at game x = 500, y 100 to 500, z 0 to 400.
        let clear = |y, z| walls.clear(point(0., y, z), point(1000., y, z));
        assert!(!clear(300., 200.));
        assert!(!clear(110., 390.));
        assert!(clear(90., 200.));
        assert!(clear(300., 410.));
        // It doesn't matter past either end, or right at one.
        assert!(walls.clear(point(0., 300., 200.), point(499., 300., 200.)));
        assert!(walls.clear(point(501., 300., 200.), point(1000., 300., 200.)));
    }

    #[test]
    fn a_broken_mesh_is_an_error() {
        let glb = wall_glb();
        for cut in [0, 10, 40, glb.len() - 1] {
            assert!(Walls::read(&glb[..cut]).is_err());
        }
    }

    /// The tree must agree with testing every triangle.
    #[test]
    fn the_tree_finds_every_crossing() {
        let mut seed = 7u64;
        let mut random = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as f64 / (1u64 << 31) as f64 * 1000.0
        };
        let triangles: Vec<Triangle> = (0..300)
            .map(|_| {
                let at = [random(), random(), random()];
                std::array::from_fn(|_| at.map(|c| c + random() / 10.0))
            })
            .collect();
        let walls = Walls::new(triangles.clone());
        let mut blocked = 0;
        for _ in 0..500 {
            let (a, b) = (
                [random(), random(), random()],
                [random(), random(), random()],
            );
            let line = sub(b, a);
            let margin = END_MARGIN / dot(line, line).sqrt();
            let hit = triangles.iter().any(|t| {
                crossing(a, line, t).is_some_and(|at| (margin..=1.0 - margin).contains(&at))
            });
            blocked += usize::from(hit);
            assert_eq!(
                walls.clear(point(a[0], a[1], a[2]), point(b[0], b[1], b[2])),
                !hit
            );
        }
        assert!((50..450).contains(&blocked), "{blocked} of 500 blocked");
    }
}
