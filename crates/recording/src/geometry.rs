//! Map collision mesh (awpy-data `.mesh`, AWMH format) for geometry-aware camera planning.
//!
//! The format matches `src/lib/geometry.js` and the optional awpy-data geometry pack:
//! `"AWMH"`, u32 version 1, u32 vertex count, u32 triangle count, `f32[3*V]` vertices (Hammer
//! units, Z up) and `u32[3*T]` triangle vertex indices. Loading is local and read-only; the mesh
//! is parsed once into a compact AABB tree so clearance and line-of-sight queries stay cheap and
//! deterministic without a GPU. The camera candidate/clearance planning in `camera.rs` adapts
//! FragLight's `core/src/cinecam.rs` geometry checks (MIT, copyright BeanDx).

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};

pub type V3 = [f64; 3];

const MAGIC: &[u8; 4] = b"AWMH";
const VERSION: u32 = 1;
const MAX_VERTICES: usize = 8_000_000;
const MAX_TRIANGLES: usize = 12_000_000;
const LEAF: usize = 8;
const LEAF_MARKER: u32 = u32::MAX;

#[derive(Clone, Copy, Debug)]
struct Triangle {
    a: V3,
    b: V3,
    c: V3,
    centroid: V3,
    min: V3,
    max: V3,
}

#[derive(Clone, Copy, Debug)]
struct Node {
    min: V3,
    max: V3,
    left: u32,
    right: u32,
    start: u32,
    count: u32,
}

pub struct Mesh {
    tris: Vec<Triangle>,
    nodes: Vec<Node>,
    min: V3,
    max: V3,
}

impl std::fmt::Debug for Mesh {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mesh")
            .field("triangles", &self.tris.len())
            .field("nodes", &self.nodes.len())
            .finish()
    }
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn min3(a: V3, b: V3) -> V3 {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])]
}

fn max3(a: V3, b: V3) -> V3 {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])]
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let b = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_f32(bytes: &[u8], offset: usize) -> Option<f64> {
    let b = bytes.get(offset..offset + 4)?;
    Some(f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64)
}

fn triangle(a: V3, b: V3, c: V3) -> Triangle {
    let centroid = [
        (a[0] + b[0] + c[0]) / 3.0,
        (a[1] + b[1] + c[1]) / 3.0,
        (a[2] + b[2] + c[2]) / 3.0,
    ];
    Triangle {
        a,
        b,
        c,
        centroid,
        min: min3(a, min3(b, c)),
        max: max3(a, max3(b, c)),
    }
}

fn build(tris: Vec<Triangle>) -> Mesh {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for tri in &tris {
        min = min3(min, tri.min);
        max = max3(max, tri.max);
    }
    let mut order: Vec<u32> = (0..tris.len() as u32).collect();
    let mut nodes = Vec::new();
    let mut sorted = Vec::with_capacity(tris.len());
    build_node(&tris, &mut order, &mut nodes, &mut sorted);
    Mesh {
        tris: sorted,
        nodes,
        min,
        max,
    }
}

fn build_node(
    tris: &[Triangle],
    order: &mut [u32],
    nodes: &mut Vec<Node>,
    sorted: &mut Vec<Triangle>,
) -> u32 {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for &id in order.iter() {
        let tri = &tris[id as usize];
        min = min3(min, tri.min);
        max = max3(max, tri.max);
    }
    let index = nodes.len() as u32;
    if order.len() <= LEAF {
        let start = sorted.len() as u32;
        for &id in order.iter() {
            sorted.push(tris[id as usize]);
        }
        nodes.push(Node {
            min,
            max,
            left: LEAF_MARKER,
            right: 0,
            start,
            count: order.len() as u32,
        });
        return index;
    }
    let extent = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
    let axis = if extent[0] >= extent[1] && extent[0] >= extent[2] {
        0
    } else if extent[1] >= extent[2] {
        1
    } else {
        2
    };
    order.sort_unstable_by(|&a, &b| {
        tris[a as usize].centroid[axis]
            .total_cmp(&tris[b as usize].centroid[axis])
            .then_with(|| a.cmp(&b))
    });
    let mid = order.len() / 2;
    let (left_order, right_order) = order.split_at_mut(mid);
    nodes.push(Node {
        min,
        max,
        left: LEAF_MARKER,
        right: LEAF_MARKER,
        start: 0,
        count: 0,
    });
    let left = build_node(tris, left_order, nodes, sorted);
    let right = build_node(tris, right_order, nodes, sorted);
    nodes[index as usize].left = left;
    nodes[index as usize].right = right;
    index
}

fn aabb_hit(origin: V3, dir: V3, min: V3, max: V3, tmax: f64) -> bool {
    let mut lo = 0.0_f64;
    let mut hi = tmax;
    for axis in 0..3 {
        if dir[axis].abs() < 1e-12 {
            if origin[axis] < min[axis] || origin[axis] > max[axis] {
                return false;
            }
        } else {
            let inv = 1.0 / dir[axis];
            let mut t1 = (min[axis] - origin[axis]) * inv;
            let mut t2 = (max[axis] - origin[axis]) * inv;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            lo = lo.max(t1);
            hi = hi.min(t2);
            if lo > hi {
                return false;
            }
        }
    }
    true
}

fn segment_triangle(tri: &Triangle, origin: V3, dir: V3, tmax: f64, margin: f64) -> bool {
    let e1 = sub(tri.b, tri.a);
    let e2 = sub(tri.c, tri.a);
    let p = cross(dir, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-12 {
        return false;
    }
    let inv = 1.0 / det;
    let s = sub(origin, tri.a);
    let u = dot(s, p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return false;
    }
    let q = cross(s, e1);
    let v = dot(dir, q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return false;
    }
    let dist = dot(e2, q) * inv;
    dist > margin && dist < tmax - margin
}

impl Mesh {
    /// Parses an AWMH collision mesh. Never allocates beyond the defensive count limits.
    pub fn from_awmh(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 16 {
            return Err("file is shorter than the 16-byte AWMH header".into());
        }
        if &bytes[0..4] != MAGIC {
            return Err("missing AWMH magic".into());
        }
        let version = read_u32(bytes, 4).ok_or_else(|| "missing AWMH version".to_string())?;
        if version != VERSION {
            return Err(format!("unsupported AWMH version {version}"));
        }
        let vertices =
            read_u32(bytes, 8).ok_or_else(|| "missing vertex count".to_string())? as usize;
        let triangles =
            read_u32(bytes, 12).ok_or_else(|| "missing triangle count".to_string())? as usize;
        if vertices > MAX_VERTICES {
            return Err(format!("mesh has too many vertices ({vertices})"));
        }
        if triangles > MAX_TRIANGLES {
            return Err(format!("mesh has too many triangles ({triangles})"));
        }
        let vertex_bytes = vertices
            .checked_mul(12)
            .ok_or_else(|| "vertex byte count overflow".to_string())?;
        let triangle_bytes = triangles
            .checked_mul(12)
            .ok_or_else(|| "triangle byte count overflow".to_string())?;
        let needed = 16usize
            .checked_add(vertex_bytes)
            .and_then(|n| n.checked_add(triangle_bytes))
            .ok_or_else(|| "mesh size overflow".to_string())?;
        if bytes.len() < needed {
            return Err(format!(
                "truncated mesh: {needed} bytes needed, {} present",
                bytes.len()
            ));
        }
        let mut verts = Vec::with_capacity(vertices);
        for index in 0..vertices {
            let offset = 16 + index * 12;
            let x = read_f32(bytes, offset).ok_or_else(|| "short vertex data".to_string())?;
            let y = read_f32(bytes, offset + 4).ok_or_else(|| "short vertex data".to_string())?;
            let z = read_f32(bytes, offset + 8).ok_or_else(|| "short vertex data".to_string())?;
            if ![x, y, z].iter().all(|v| v.is_finite()) {
                return Err("mesh contains a non-finite vertex".into());
            }
            verts.push([x, y, z]);
        }
        let base = 16 + vertex_bytes;
        let mut tris = Vec::with_capacity(triangles);
        for index in 0..triangles {
            let offset = base + index * 12;
            let a =
                read_u32(bytes, offset).ok_or_else(|| "short triangle data".to_string())? as usize;
            let b = read_u32(bytes, offset + 4).ok_or_else(|| "short triangle data".to_string())?
                as usize;
            let c = read_u32(bytes, offset + 8).ok_or_else(|| "short triangle data".to_string())?
                as usize;
            let (Some(&pa), Some(&pb), Some(&pc)) = (verts.get(a), verts.get(b), verts.get(c))
            else {
                return Err("triangle index out of range".into());
            };
            let tri = triangle(pa, pb, pc);
            if dot(tri.min, [1.0; 3]).is_finite() && dot(tri.max, [1.0; 3]).is_finite() {
                tris.push(tri);
            }
        }
        if tris.is_empty() {
            return Err("mesh contains no triangles".into());
        }
        Ok(build(tris))
    }

    /// Loads a local collision mesh through a tiny metadata-keyed cache (never writes or downloads).
    pub fn load(path: &Path) -> Result<Arc<Self>, String> {
        let meta =
            fs::metadata(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
        if !meta.is_file() {
            return Err("path is not a file".into());
        }
        let key = CacheKey {
            path: fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()),
            len: meta.len(),
            modified: meta.modified().ok(),
        };
        {
            let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
            let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.iter().find(|entry| entry.key == key) {
                return Ok(entry.mesh.clone());
            }
        }
        let bytes =
            fs::read(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
        let mesh = Arc::new(Self::from_awmh(&bytes)?);
        let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.iter().any(|entry| entry.key == key) {
            guard.push(CacheEntry {
                key,
                mesh: mesh.clone(),
            });
            if guard.len() > 4 {
                guard.remove(0);
            }
        }
        Ok(mesh)
    }

    pub fn triangle_count(&self) -> usize {
        self.tris.len()
    }

    pub fn bounds(&self) -> (V3, V3) {
        (self.min, self.max)
    }

    /// True when any mesh triangle crosses the open segment `a -> b`.
    pub fn blocked(&self, a: V3, b: V3) -> bool {
        let delta = sub(b, a);
        let len = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
        if !len.is_finite() || len <= 1e-6 {
            return false;
        }
        let margin = 0.5_f64.min(len * 0.25);
        if len <= 2.0 * margin {
            return false;
        }
        let dir = [delta[0] / len, delta[1] / len, delta[2] / len];
        let tmax = len;
        let mut stack = [0u32; 128];
        let mut sp = 1usize;
        stack[0] = 0;
        while sp > 0 {
            sp -= 1;
            let node = &self.nodes[stack[sp] as usize];
            if !aabb_hit(a, dir, node.min, node.max, tmax) {
                continue;
            }
            if node.left == LEAF_MARKER {
                for i in 0..node.count as usize {
                    let tri = &self.tris[node.start as usize + i];
                    if segment_triangle(tri, a, dir, tmax, margin) {
                        return true;
                    }
                }
            } else if sp + 2 <= stack.len() {
                stack[sp] = node.left;
                stack[sp + 1] = node.right;
                sp += 2;
            }
        }
        false
    }

    /// True when no wall is closer than `radius` in any of the six axis directions.
    pub fn roomy(&self, center: V3, radius: f64) -> bool {
        if !radius.is_finite() || radius <= 0.0 {
            return true;
        }
        for axis in 0..3 {
            for sign in [-1.0_f64, 1.0] {
                let mut probe = center;
                probe[axis] += sign * radius;
                if self.blocked(center, probe) {
                    return false;
                }
            }
        }
        true
    }
}

#[derive(Clone, PartialEq, Eq)]
struct CacheKey {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

struct CacheEntry {
    key: CacheKey,
    mesh: Arc<Mesh>,
}

static CACHE: OnceLock<Mutex<Vec<CacheEntry>>> = OnceLock::new();

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]) -> (Vec<[f32; 3]>, Vec<u32>) {
        (vec![a, b, c, d], vec![0, 1, 2, 0, 2, 3])
    }

    fn mesh_bytes(verts: &[[f32; 3]], indices: &[u32]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"AWMH");
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(verts.len() as u32).to_le_bytes());
        out.extend_from_slice(&(indices.len() as u32 / 3).to_le_bytes());
        for v in verts {
            for c in v {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        for i in indices {
            out.extend_from_slice(&i.to_le_bytes());
        }
        out
    }

    #[test]
    fn parses_awmh_and_detects_walls_and_clearance() {
        // Floor at z=0 and a wall at x=100 spanning y -500..500, z -100..400.
        let (mut verts, mut indices) = quad(
            [-100.0, -100.0, 0.0],
            [100.0, -100.0, 0.0],
            [100.0, 100.0, 0.0],
            [-100.0, 100.0, 0.0],
        );
        let (wv, wi) = quad(
            [100.0, -500.0, -100.0],
            [100.0, 500.0, -100.0],
            [100.0, 500.0, 400.0],
            [100.0, -500.0, 400.0],
        );
        let base = verts.len() as u32;
        verts.extend(wv);
        indices.extend(wi.into_iter().map(|i| i + base));
        let mesh = Mesh::from_awmh(&mesh_bytes(&verts, &indices)).unwrap();
        assert_eq!(mesh.triangle_count(), 4);
        assert!(mesh.blocked([0.0, 0.0, 50.0], [200.0, 0.0, 50.0]));
        assert!(!mesh.blocked([0.0, 0.0, 50.0], [-200.0, 0.0, 50.0]));
        assert!(!mesh.blocked([0.0, 0.0, 50.0], [80.0, 0.0, 50.0]));
        assert!(mesh.roomy([0.0, 0.0, 50.0], 14.0));
        assert!(!mesh.roomy([90.0, 0.0, 50.0], 14.0));
        assert!(!mesh.roomy([0.0, 0.0, 10.0], 14.0));
    }

    #[test]
    fn rejects_invalid_or_truncated_meshes() {
        assert!(Mesh::from_awmh(b"not a mesh").is_err());
        let mut bytes = mesh_bytes(
            &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            &[0, 1, 2],
        );
        assert!(Mesh::from_awmh(&bytes).is_ok());
        bytes.truncate(bytes.len() - 1);
        assert!(Mesh::from_awmh(&bytes).unwrap_err().contains("truncated"));
        let mut bad = mesh_bytes(&[[0.0, 0.0, 0.0]], &[0, 1, 2]);
        assert!(Mesh::from_awmh(&bad).unwrap_err().contains("out of range"));
        bad = mesh_bytes(&[[f32::NAN, 0.0, 0.0]], &[]);
        assert!(Mesh::from_awmh(&bad).unwrap_err().contains("non-finite"));
    }

    #[test]
    fn loads_and_caches_local_meshes() {
        let path = std::env::temp_dir().join(format!(
            "gegenschlag-geometry-{}-{}.mesh",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let bytes = mesh_bytes(
            &[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]],
            &[0, 1, 2],
        );
        std::fs::write(&path, bytes).unwrap();
        let a = Mesh::load(&path).unwrap();
        let b = Mesh::load(&path).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        let _ = std::fs::remove_file(&path);
    }
}
