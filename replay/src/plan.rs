//! Optional camera-plan preview (`--plan`): read a planned/recorded camera path from a local
//! JSON or HLAE `mirv_campath` XML file and sample it by demo tick. Nothing is downloaded or
//! modified; malformed plans are rejected with a clear error.

use crate::demo::Pose;
use anyhow::{Context, Result, bail, ensure};
use std::path::Path;

const MAX_POINTS: usize = 20_000;
const DEFAULT_FOV: f32 = 90.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlanPoint {
    pub tick: f32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub fov: f32,
}

#[derive(Clone, Debug)]
pub struct Plan {
    points: Vec<PlanPoint>,
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn normalize_angle(deg: f32) -> f32 {
    let mut d = (deg + 180.0) % 360.0;
    if d < 0.0 {
        d += 360.0;
    }
    d - 180.0
}

impl Plan {
    pub fn load(path: &Path, default_tickrate: f32, game_time_offset: Option<f64>) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Reading camera plan {}", path.display()))?;
        let trimmed = text.trim_start();
        let parsed = if trimmed.starts_with('<') {
            Self::parse_xml(&text, default_tickrate, game_time_offset.unwrap_or(0.0))
        } else {
            Self::parse_json(&text, default_tickrate, game_time_offset)
        };
        parsed.with_context(|| format!("Parsing camera plan {}", path.display()))
    }

    pub fn from_points(mut points: Vec<PlanPoint>) -> Result<Self> {
        ensure!(!points.is_empty(), "camera plan has no points");
        ensure!(
            points.len() <= MAX_POINTS,
            "camera plan has too many points ({})",
            points.len()
        );
        for point in &points {
            ensure!(
                [
                    point.tick,
                    point.x,
                    point.y,
                    point.z,
                    point.yaw,
                    point.pitch,
                    point.fov
                ]
                .iter()
                .all(|v| v.is_finite()),
                "camera plan point has a non-finite value"
            );
            ensure!(
                (1.0..=179.0).contains(&point.fov),
                "camera plan point fov {} is outside 1..179",
                point.fov
            );
        }
        points.sort_by(|a, b| a.tick.total_cmp(&b.tick));
        let mut dedup: Vec<PlanPoint> = Vec::with_capacity(points.len());
        for point in points {
            if let Some(last) = dedup.last_mut()
                && last.tick == point.tick
            {
                *last = point;
                continue;
            }
            dedup.push(point);
        }
        ensure!(!dedup.is_empty(), "camera plan has no points");
        Ok(Self { points: dedup })
    }

    pub fn first_tick(&self) -> f32 {
        self.points[0].tick
    }

    pub fn last_tick(&self) -> f32 {
        self.points[self.points.len() - 1].tick
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.points.len()
    }

    pub fn pose_at(&self, tick: f32) -> Option<Pose> {
        let first = *self.points.first()?;
        let last = *self.points.last()?;
        let t = tick.clamp(first.tick, last.tick);
        let point = if t <= first.tick {
            first
        } else if t >= last.tick {
            last
        } else {
            let idx = self.points.partition_point(|p| p.tick <= t);
            let a = self.points[idx.checked_sub(1)?];
            let b = self.points[idx];
            let span = (b.tick - a.tick).max(1e-6);
            let f = ((t - a.tick) / span).clamp(0.0, 1.0);
            let dyaw = ((b.yaw - a.yaw + 540.0) % 360.0) - 180.0;
            PlanPoint {
                tick: t,
                x: lerp(a.x, b.x, f),
                y: lerp(a.y, b.y, f),
                z: lerp(a.z, b.z, f),
                yaw: normalize_angle(a.yaw + dyaw * f),
                pitch: lerp(a.pitch, b.pitch, f),
                fov: lerp(a.fov, b.fov, f),
            }
        };
        Some(Pose {
            xyz: [point.x, point.y, point.z],
            yaw: point.yaw,
            pitch: point.pitch,
            fov: point.fov,
            ..Pose::default()
        })
    }

    fn parse_xml(text: &str, tickrate: f32, start_offset: f64) -> Result<Self> {
        let tickrate = if tickrate.is_finite() && tickrate > 0.0 {
            tickrate
        } else {
            64.0
        };
        let mut points = Vec::new();
        let mut cursor = 0usize;
        while let Some(rel) = text[cursor..].find("<p") {
            let start = cursor + rel;
            let after = start + 2;
            let boundary = text[after..].chars().next();
            if !boundary.is_some_and(char::is_whitespace) {
                cursor = after;
                continue;
            }
            let Some(gt_rel) = text[after..].find('>') else {
                bail!("unterminated <p> tag in camera plan XML");
            };
            let gt = after + gt_rel;
            let tag = &text[after..gt];
            cursor = gt + 1;
            let attrs = parse_attrs(tag);
            let get = |names: &[&str]| -> Option<f32> {
                names
                    .iter()
                    .find_map(|name| attrs.iter().find(|(k, _)| k == name).map(|(_, v)| *v))
            };
            let Some(ft) = get(&["t"]) else {
                bail!("camera plan XML <p> point is missing t");
            };
            let (Some(x), Some(y), Some(z)) = (get(&["x"]), get(&["y"]), get(&["z"])) else {
                bail!("camera plan XML <p> point is missing x/y/z");
            };
            let yaw = get(&["rz", "yaw"]).unwrap_or(0.0);
            let pitch = get(&["ry", "pitch"]).unwrap_or(0.0);
            let fov = get(&["fov"]).unwrap_or(DEFAULT_FOV);
            let tick = (f64::from(ft) - start_offset) as f32 * tickrate;
            points.push(PlanPoint {
                tick,
                x,
                y,
                z,
                yaw,
                pitch,
                fov,
            });
            if points.len() > MAX_POINTS {
                bail!("camera plan has too many points");
            }
        }
        Self::from_points(points)
    }

    fn parse_json(text: &str, default_tickrate: f32, arg_offset: Option<f64>) -> Result<Self> {
        let value: serde_json::Value =
            serde_json::from_str(text).context("invalid camera plan JSON")?;
        let (list, default_fov, tickrate, offset) = match &value {
            serde_json::Value::Array(list) => (list, DEFAULT_FOV, default_tickrate, arg_offset),
            serde_json::Value::Object(obj) => {
                let list = obj
                    .get("points")
                    .and_then(serde_json::Value::as_array)
                    .context("camera plan JSON object needs a points array")?;
                let tickrate = obj
                    .get("tickrate")
                    .and_then(serde_json::Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .map(|v| v as f32)
                    .unwrap_or(default_tickrate);
                let offset = obj
                    .get("gameTimeOffset")
                    .and_then(serde_json::Value::as_f64)
                    .or(arg_offset);
                let default_fov = obj
                    .get("fov")
                    .and_then(serde_json::Value::as_f64)
                    .map(|v| v as f32)
                    .unwrap_or(DEFAULT_FOV);
                (list, default_fov, tickrate, offset)
            }
            _ => bail!("camera plan JSON must be an array of points or an object with points"),
        };
        let tickrate = if tickrate.is_finite() && tickrate > 0.0 {
            tickrate
        } else {
            bail!("camera plan tickrate must be positive");
        };
        ensure!(
            list.len() <= MAX_POINTS,
            "camera plan has too many points ({})",
            list.len()
        );
        let number = |obj: &serde_json::Map<String, serde_json::Value>, names: &[&str]| {
            names.iter().find_map(|name| {
                obj.get(*name)
                    .and_then(serde_json::Value::as_f64)
                    .map(|v| v as f32)
            })
        };
        let mut points = Vec::with_capacity(list.len());
        for (index, point) in list.iter().enumerate() {
            let obj = point
                .as_object()
                .with_context(|| format!("camera plan point {} must be an object", index + 1))?;
            let (Some(x), Some(y), Some(z)) = (
                number(obj, &["x"]),
                number(obj, &["y"]),
                number(obj, &["z"]),
            ) else {
                bail!("camera plan point {} is missing x/y/z", index + 1);
            };
            let tick = if let Some(tick) = number(obj, &["tick"]) {
                tick
            } else if let Some(t) = number(obj, &["t", "time"]) {
                let Some(offset) = offset else {
                    bail!(
                        "camera plan point {} uses t/time but no gameTimeOffset was supplied",
                        index + 1
                    );
                };
                (f64::from(t) - offset) as f32 * tickrate
            } else {
                bail!("camera plan point {} needs tick or t/time", index + 1);
            };
            points.push(PlanPoint {
                tick,
                x,
                y,
                z,
                yaw: number(obj, &["yaw", "rz"]).unwrap_or(0.0),
                pitch: number(obj, &["pitch", "ry"]).unwrap_or(0.0),
                fov: number(obj, &["fov"]).unwrap_or(default_fov),
            });
        }
        Self::from_points(points)
    }
}

fn parse_attrs(tag: &str) -> Vec<(String, f32)> {
    let mut out = Vec::new();
    let bytes = tag.as_bytes();
    let mut i = 0usize;
    let is_space = |b: u8| b.is_ascii_whitespace();
    while i < bytes.len() {
        while i < bytes.len() && is_space(bytes[i]) {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && !is_space(bytes[i]) && bytes[i] != b'=' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let key = &tag[key_start..i];
        while i < bytes.len() && is_space(bytes[i]) {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && is_space(bytes[i]) {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let (value, next) = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            let start = i + 1;
            let end = tag[start..]
                .find(quote as char)
                .map(|rel| start + rel)
                .unwrap_or(bytes.len());
            (&tag[start..end], (end + 1).min(bytes.len()))
        } else {
            let start = i;
            let end = bytes[start..]
                .iter()
                .position(|b| is_space(*b))
                .map(|rel| start + rel)
                .unwrap_or(bytes.len());
            (&tag[start..end], end)
        };
        i = next;
        if let Ok(v) = value.trim().parse::<f32>() {
            out.push((key.to_string(), v));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hlae_campath_xml_with_game_time_offset() {
        let xml = r#"<?xml version="1.0"?>
<campath>
<points>
<p t="35.93750" x="100.25" y="-20.5" z="64.0" fov="68.00" rx="0" ry="12.5" rz="-45.0"/>
<p t="35.96875" x="110.0" y="-20.0" z="64.0" fov="66.00" rx="0" ry="10.0" rz="315.0"/>
</points>
</campath>"#;
        let plan = Plan::parse_xml(xml, 64.0, 35.0).unwrap();
        assert_eq!(plan.len(), 2);
        assert!((plan.first_tick() - 60.0).abs() < 1e-3);
        assert!((plan.last_tick() - 62.0).abs() < 1e-3);
        let pose = plan.pose_at(61.0).unwrap();
        assert!((pose.xyz[0] - 105.125).abs() < 0.1);
        assert!((pose.xyz[1] + 20.25).abs() < 0.1);
        // -45 and 315 are the same direction, so interpolation keeps that direction.
        assert!((normalize_angle(pose.yaw) + 45.0).abs() < 1e-2);
        assert!((pose.pitch - 11.25).abs() < 0.01);
        assert!((pose.fov - 67.0).abs() < 0.01);
        assert!(Plan::parse_xml("<campath><points></points></campath>", 64.0, 0.0).is_err());
        assert!(Plan::parse_xml("<p t=\"1\" x=\"0\" y=\"0\"/>", 64.0, 0.0).is_err());
    }

    #[test]
    fn parses_json_points_by_tick_or_game_time() {
        let by_tick = r#"[{"tick": 200, "x": 1, "y": 2, "z": 3, "yaw": 10, "pitch": 5, "fov": 90},
                           {"tick": 100, "x": 0, "y": 0, "z": 0, "yaw": 0, "pitch": 0}]"#;
        let plan = Plan::parse_json(by_tick, 64.0, None).unwrap();
        assert_eq!(plan.first_tick(), 100.0);
        assert_eq!(plan.last_tick(), 200.0);
        // Sorted by tick; interpolation clamps at the endpoints.
        assert!((plan.pose_at(0.0).unwrap().xyz[0] - 0.0).abs() < 1e-6);
        assert!((plan.pose_at(300.0).unwrap().xyz[0] - 1.0).abs() < 1e-6);

        // Shortest-arc yaw across 350 -> 10 degrees.
        let wrap = r#"[{"tick": 0, "x": 0, "y": 0, "z": 0, "yaw": 350, "pitch": 0},
                      {"tick": 10, "x": 0, "y": 0, "z": 0, "yaw": 10, "pitch": 0}]"#;
        let plan = Plan::parse_json(wrap, 64.0, None).unwrap();
        assert!((normalize_angle(plan.pose_at(5.0).unwrap().yaw) - 0.0).abs() < 1e-3);

        let by_time = r#"{"gameTimeOffset": 10.0, "tickrate": 64, "points": [
            {"t": 12.0, "x": 3, "y": 4, "z": 5, "rz": 90, "ry": -5, "fov": 70}
        ]}"#;
        let plan = Plan::parse_json(by_time, 64.0, None).unwrap();
        assert!((plan.first_tick() - 128.0).abs() < 1e-3);
        assert!(Plan::parse_json(r#"[{"t": 1, "x": 0, "y": 0, "z": 0}]"#, 64.0, None).is_err());
        assert!(Plan::parse_json(r#"[{"t": 1, "x": 0, "y": 0, "z": 0}]"#, 64.0, Some(1.0)).is_ok());
        assert!(
            Plan::parse_json(
                r#"[{"tick": 1, "x": 0, "y": 0, "z": 0, "fov": 0}]"#,
                64.0,
                None
            )
            .is_err()
        );
        assert!(Plan::parse_json("{}", 64.0, None).is_err());
    }

    #[test]
    fn parses_from_file_and_sorts_duplicate_ticks() {
        let dir = std::env::temp_dir().join(format!(
            "gegenschlag_plan_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plan.json");
        std::fs::write(
            &path,
            r#"[{"tick": 10, "x": 1, "y": 0, "z": 0, "yaw": 0, "pitch": 0},
                {"tick": 10, "x": 2, "y": 0, "z": 0, "yaw": 0, "pitch": 0}]"#,
        )
        .unwrap();
        let plan = Plan::load(&path, 64.0, None).unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan.pose_at(10.0).unwrap().xyz[0], 2.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
