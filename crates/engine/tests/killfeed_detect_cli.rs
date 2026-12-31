use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_gegenschlag-vision")
}

const W: u32 = 409;
const H: u32 = 184;
const WS: &str = "409";
const HS: &str = "184";

struct RgbBuf {
    pixels: Vec<u8>,
}

impl RgbBuf {
    fn new_neutral() -> Self {
        let mut pixels = Vec::with_capacity((W * H * 3) as usize);
        for y in 0..H {
            for x in 0..W {
                let c = 120 + ((x / 23) % 7) as i32 + ((y / 31) % 5) as i32;
                pixels.extend_from_slice(&[
                    c.clamp(0, 255) as u8,
                    (c - 4).clamp(0, 255) as u8,
                    (c - 8).clamp(0, 255) as u8,
                ]);
            }
        }
        Self { pixels }
    }

    fn set(&mut self, x: i32, y: i32, rgb: (u8, u8, u8)) {
        if x < 0 || y < 0 || x >= W as i32 || y >= H as i32 {
            return;
        }
        let idx = ((y as u32 * W + x as u32) * 3) as usize;
        self.pixels[idx] = rgb.0;
        self.pixels[idx + 1] = rgb.1;
        self.pixels[idx + 2] = rgb.2;
    }

    fn add_row(&mut self) {
        let y0 = 13i32;
        let row_h = 22i32;
        let x1 = 401i32;
        let x0 = 210i32;
        for y in y0..y0 + row_h {
            for x in x0..x1 {
                let idx = ((y as u32 * W + x as u32) * 3) as usize;
                let r = self.pixels[idx] as f64 * 0.56;
                let g = self.pixels[idx + 1] as f64 * 0.56;
                let b = self.pixels[idx + 2] as f64 * 0.56 + 6.0;
                self.pixels[idx] = r as u8;
                self.pixels[idx + 1] = g as u8;
                self.pixels[idx + 2] = b as u8;
            }
        }
        for x in x0..x1 {
            let idx = ((y0 as u32 * W + x as u32) * 3) as usize;
            self.pixels[idx] = (self.pixels[idx] as u32 + 25).min(255) as u8;
            self.pixels[idx + 1] = (self.pixels[idx + 1] as u32 + 25).min(255) as u8;
            self.pixels[idx + 2] = (self.pixels[idx + 2] as u32 + 25).min(255) as u8;
            let yb = y0 + row_h - 1;
            let idx = ((yb as u32 * W + x as u32) * 3) as usize;
            self.pixels[idx] = (self.pixels[idx] as u32 + 20).min(255) as u8;
            self.pixels[idx + 1] = (self.pixels[idx + 1] as u32 + 20).min(255) as u8;
            self.pixels[idx + 2] = (self.pixels[idx + 2] as u32 + 20).min(255) as u8;
        }
        for (gx, col) in [
            (222i32, (240, 198, 60)),
            (229, (240, 198, 60)),
            (236, (95, 158, 235)),
            (355, (95, 158, 235)),
            (362, (95, 158, 235)),
        ] {
            for y in 18..30 {
                for x in gx..gx + 4 {
                    self.set(x, y, col);
                }
            }
        }
        for y in 20..27 {
            for x in 288..318 {
                if (x - 288) % 5 != 4 {
                    self.set(x, y, (255, 255, 255));
                }
            }
        }
    }

    fn to_gray8(&self) -> Vec<u8> {
        self.pixels
            .chunks_exact(3)
            .map(|p| ((p[0] as i64 * 299 + p[1] as i64 * 587 + p[2] as i64 * 114) / 1000) as u8)
            .collect()
    }
}

fn run_cli(args: &[&str], stdin_bytes: &[u8]) -> (bool, Value, String) {
    let mut child = Command::new(bin())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(stdin_bytes);
    }
    let output = child.wait_with_output().expect("wait");
    let ok = output.status.success();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if ok {
        let value: Value = serde_json::from_slice(&output.stdout).expect("valid JSON");
        (ok, value, stderr)
    } else {
        (ok, Value::Null, stderr)
    }
}

fn detect_args<'a>(
    width: &'a str,
    height: &'a str,
    format: &'a str,
    origin: &'a str,
) -> Vec<&'a str> {
    vec![
        "killfeed-detect",
        "--input",
        "-",
        "--width",
        width,
        "--height",
        height,
        "--format",
        format,
        "--roi-origin",
        origin,
        "--compact",
    ]
}

#[test]
fn killfeed_detect_blank_and_row_envelopes() {
    // Blank neutral ROI: absent with high confidence.
    let blank = RgbBuf::new_neutral();
    let args = detect_args(WS, HS, "rgb8", "0,0");
    let (ok, value, err) = run_cli(&args, &blank.pixels);
    assert!(ok, "blank detect failed: {err}");
    assert_eq!(value["schemaVersion"], 1);
    assert_eq!(value["algoVersion"], "killfeed-detector-v1");
    assert_eq!(
        value["tool"],
        "crates/engine/src/bin/gegenschlag-vision.rs killfeed-detect"
    );
    assert_eq!(value["input"]["width"], W);
    assert_eq!(value["input"]["height"], H);
    assert_eq!(value["input"]["format"], "rgb8");
    assert_eq!(value["input"]["bytes"], blank.pixels.len());
    assert_eq!(
        value["input"]["roiOrigin"],
        serde_json::json!({"x": 0, "y": 0})
    );
    assert_eq!(value["input"]["presenceThreshold"], 0.35);
    assert_eq!(value["input"]["changeThreshold"], 0.25);
    assert_eq!(value["detection"]["presence"], false);
    assert_eq!(value["detection"]["presenceScore"], 0.0);
    assert_eq!(value["detection"]["presenceConfidence"], 1.0);
    assert_eq!(value["detection"]["presenceLevel"], "high");
    assert_eq!(value["detection"]["rows"].as_array().unwrap().len(), 0);
    assert_eq!(
        value["detection"]["slotScores"].as_array().unwrap().len(),
        6
    );
    assert_eq!(
        value["detection"]["rowSignatures"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert!(value["runtimeMs"].as_f64().unwrap() >= 0.0);

    // Synthetic single row with ROI origin mapping.
    let mut img = RgbBuf::new_neutral();
    img.add_row();
    let args = detect_args(WS, HS, "rgb8", "871,37");
    let (ok, value, err) = run_cli(&args, &img.pixels);
    assert!(ok, "row detect failed: {err}");
    assert_eq!(
        value["input"]["roiOrigin"],
        serde_json::json!({"x": 871, "y": 37})
    );
    let detection = &value["detection"];
    assert_eq!(detection["presence"], true, "{detection:#}");
    let rows = detection["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["rowId"], 0);
    assert_eq!(row["slot"], 0);
    assert_eq!(row["quality"], "high");
    assert!(row["score"].as_f64().unwrap() >= 0.35);
    assert_eq!(row["fingerprint"].as_str().unwrap().len(), 20);
    let local = &row["rectLocal"];
    let source = &row["rectSource"];
    assert_eq!(source["x"], local["x"].as_i64().unwrap() + 871);
    assert_eq!(source["y"], local["y"].as_i64().unwrap() + 37);
    assert_eq!(source["w"], local["w"]);
    assert_eq!(source["h"], local["h"]);
    for key in [
        "glyph",
        "gcol",
        "gwhite",
        "xcov",
        "span",
        "gright",
        "gcontrast",
        "delta",
        "mad",
        "rbd",
        "rbrgb",
        "edgeBoth",
        "marginRatio",
    ] {
        assert!(row["features"].get(key).is_some(), "missing feature {key}");
    }
    let sigs = detection["rowSignatures"].as_array().unwrap();
    assert_eq!(sigs.len(), 1);
    assert_eq!(sigs[0].as_array().unwrap().len(), 192);

    // Deterministic rerun (only runtimeMs may differ).
    let args2 = detect_args(WS, HS, "rgb8", "871,37");
    let (ok2, value2, err2) = run_cli(&args2, &img.pixels);
    assert!(ok2, "second row detect failed: {err2}");
    assert_eq!(value["detection"], value2["detection"]);
}

#[test]
fn killfeed_detect_gray8_matches_replicated_rgb() {
    let mut img = RgbBuf::new_neutral();
    img.add_row();
    let gray = img.to_gray8();
    let args = detect_args(WS, HS, "gray8", "0,0");
    let (ok, value, err) = run_cli(&args, &gray);
    assert!(ok, "gray detect failed: {err}");
    assert_eq!(value["input"]["format"], "gray8");
    assert_eq!(value["input"]["bytes"], gray.len());

    let mut replicated = Vec::with_capacity(gray.len() * 3);
    for &p in &gray {
        replicated.extend_from_slice(&[p, p, p]);
    }
    let args = detect_args(WS, HS, "rgb8", "0,0");
    let (ok, value_rgb, err) = run_cli(&args, &replicated);
    assert!(ok, "replicated rgb detect failed: {err}");
    assert_eq!(value["detection"], value_rgb["detection"]);
    assert_eq!(value["detection"]["presence"], true);
}

#[test]
fn killfeed_detect_rejects_invalid_inputs() {
    let img = RgbBuf::new_neutral();

    let args = detect_args(WS, HS, "rgb8", "0,0");
    let (ok, _, err) = run_cli(&args, &img.pixels[..img.pixels.len() - 1]);
    assert!(!ok);
    assert!(err.contains("require") && err.contains("bytes"), "{err}");

    let args = detect_args(WS, HS, "rgba8", "0,0");
    let (ok, _, err) = run_cli(&args, &img.pixels);
    assert!(!ok);
    assert!(err.contains("invalid pixel format"), "{err}");

    let args = detect_args("0", HS, "rgb8", "0,0");
    let (ok, _, err) = run_cli(&args, &img.pixels);
    assert!(!ok);
    assert!(err.contains("non-zero"), "{err}");

    let mut args = detect_args(WS, HS, "rgb8", "0,0");
    args.extend(["--presence-threshold", "1.5"]);
    let (ok, _, err) = run_cli(&args, &img.pixels);
    assert!(!ok);
    assert!(err.contains("presence_threshold"), "{err}");

    let mut args = detect_args(WS, HS, "rgb8", "0,0");
    args.extend(["--change-threshold", "NaN"]);
    let (ok, _, err) = run_cli(&args, &img.pixels);
    assert!(!ok);
    assert!(err.contains("change_threshold"), "{err}");

    let args = detect_args(WS, HS, "rgb8", "99999999999,0");
    let (ok, _, err) = run_cli(&args, &img.pixels);
    assert!(!ok);
    assert!(err.contains("roi-origin"), "{err}");
}
