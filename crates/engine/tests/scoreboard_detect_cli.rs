use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_gegenschlag-vision")
}

struct ImageBuf {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl ImageBuf {
    fn new(width: u32, height: u32, rgb: (u8, u8, u8)) -> Self {
        let mut pixels = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..(width * height) {
            pixels.extend_from_slice(&[rgb.0, rgb.1, rgb.2]);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    fn fill_rect(&mut self, x0: i64, y0: i64, x1: i64, y1: i64, rgb: (u8, u8, u8)) {
        let xa = x0.clamp(0, self.width as i64) as u32;
        let ya = y0.clamp(0, self.height as i64) as u32;
        let xb = x1.clamp(0, self.width as i64) as u32;
        let yb = y1.clamp(0, self.height as i64) as u32;
        for y in ya..yb {
            for x in xa..xb {
                let idx = ((y * self.width + x) * 3) as usize;
                self.pixels[idx] = rgb.0;
                self.pixels[idx + 1] = rgb.1;
                self.pixels[idx + 2] = rgb.2;
            }
        }
    }

    fn to_gray8(&self) -> Vec<u8> {
        self.pixels
            .chunks_exact(3)
            .map(|px| {
                ((px[0] as u32 * 19595 + px[1] as u32 * 38470 + px[2] as u32 * 7471 + 0x8000) >> 16)
                    .min(255) as u8
            })
            .collect()
    }
}

fn draw_scoreboard_in_rect(img: &mut ImageBuf, rx: f64, ry: f64, rw: f64, rh: f64) {
    let panel_x0 = (rx + 0.12 * rw) as i64;
    let panel_x1 = (rx + 0.88 * rw) as i64;
    let panel_y0 = (ry + 0.03 * rh) as i64;
    let panel_y1 = (ry + 0.98 * rh) as i64;
    img.fill_rect(panel_x0, panel_y0, panel_x1, panel_y1, (38, 38, 40));
    img.fill_rect(
        panel_x0,
        panel_y0,
        panel_x1,
        panel_y0 + ((rh / 40.0) as i64).max(2),
        (70, 70, 72),
    );
    let inner_x0 = panel_x0 + ((panel_x1 - panel_x0) as f64 * 0.06) as i64;
    let inner_x1 = panel_x1 - ((panel_x1 - panel_x0) as f64 * 0.06) as i64;
    let top = panel_y0 + ((panel_y1 - panel_y0) as f64 * 0.10) as i64;
    let span = (panel_y1 - panel_y0) as f64 * 0.78;
    let rows = 10;
    let pitch = span / (rows + 2) as f64;
    for r in 0..(rows + 2) {
        if r == rows / 2 {
            continue;
        }
        let y = top + (r as f64 * pitch) as i64;
        let bar_h = ((pitch * 0.35) as i64).max(2);
        img.fill_rect(
            inner_x0,
            y,
            inner_x0 + ((inner_x1 - inner_x0) as f64 * 0.20) as i64,
            y + bar_h,
            (205, 205, 205),
        );
        for c in 0..6 {
            let cx = inner_x0 + ((inner_x1 - inner_x0) as f64 * (0.48 + c as f64 * 0.085)) as i64;
            let cw = (((inner_x1 - inner_x0) as f64) * 0.045).max(2.0) as i64;
            img.fill_rect(cx, y, cx + cw, y + bar_h, (190, 190, 190));
        }
        let gx = inner_x0 + ((inner_x1 - inner_x0) as f64 * 0.23) as i64;
        let gw = (((inner_x1 - inner_x0) as f64) * 0.05).max(2.0) as i64;
        img.fill_rect(gx, y, gx + gw, y + bar_h, (220, 170, 60));
    }
}

fn synthetic_roi() -> ImageBuf {
    let mut img = ImageBuf::new(872, 367, (120, 110, 95));
    draw_scoreboard_in_rect(&mut img, 0.0, 0.0, 872.0, 367.0);
    img
}

fn synthetic_fullframe() -> ImageBuf {
    let mut img = ImageBuf::new(1280, 720, (120, 110, 95));
    // Default scoreboard ROI for 1280x720: x=206,y=173,w=872,h=367.
    draw_scoreboard_in_rect(&mut img, 206.0, 173.0, 872.0, 367.0);
    img
}

fn run_cli(args: &[&str], stdin_bytes: &[u8]) -> (bool, Value, String) {
    let mut child = Command::new(bin())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn gegenschlag-vision");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(stdin_bytes)
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait");
    let ok = output.status.success();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let value = if ok && !stdout.trim().is_empty() {
        serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("invalid JSON: {e}\n{stdout}"))
    } else {
        Value::Null
    };
    (ok, value, stderr)
}

fn detect_raw(
    raw: &[u8],
    width: u32,
    height: u32,
    format: &str,
    input_kind: &str,
    origin: &str,
    extra: &[&str],
) -> (bool, Value, String) {
    let width_s = width.to_string();
    let height_s = height.to_string();
    let mut args = vec![
        "scoreboard-detect",
        "--input",
        "-",
        "--width",
        &width_s,
        "--height",
        &height_s,
        "--format",
        format,
        "--input-kind",
        input_kind,
        "--roi-origin",
        origin,
        "--compact",
    ];
    args.extend_from_slice(extra);
    run_cli(&args, raw)
}

#[test]
fn scoreboard_detect_roi_rgb8_detects_maps_origin_and_is_deterministic() {
    let img = synthetic_roi();
    let (ok, value, err) = detect_raw(
        &img.pixels,
        img.width,
        img.height,
        "rgb8",
        "roi",
        "206,173",
        &[],
    );
    assert!(ok, "cli failed: {err}");
    assert_eq!(value["schemaVersion"], 1);
    assert_eq!(value["algoVersion"], "scoreboard-detector-v1");
    assert_eq!(value["input"]["width"], 872);
    assert_eq!(value["input"]["height"], 367);
    assert_eq!(value["input"]["format"], "rgb8");
    assert_eq!(value["input"]["bytes"], 872 * 367 * 3);
    assert_eq!(value["input"]["inputKind"], "roi");
    assert_eq!(value["input"]["roiOrigin"]["x"], 206);
    assert_eq!(value["input"]["roiOrigin"]["y"], 173);
    assert_eq!(value["input"]["presenceThreshold"], 0.5);

    let det = &value["detection"];
    assert_eq!(det["inputKind"], "roi");
    assert_eq!(det["roiOrigin"], serde_json::json!({"x": 206, "y": 173}));
    let roi = &det["roiDetection"];
    assert_eq!(roi["roiSize"], serde_json::json!({"w": 872, "h": 367}));
    assert_eq!(roi["presence"], true, "det={det:#}");
    assert!(roi["presenceScore"].as_f64().unwrap() >= 0.5);
    assert_eq!(roi["presenceLevel"], "high");
    assert_eq!(roi["activeTabHint"]["page"], "main");
    assert_eq!(roi["otherOverlayHint"]["kind"], "none");
    assert!(roi["rowBandCount"].as_u64().unwrap() >= 1);
    assert!(roi["columnBandCount"].as_u64().unwrap() >= 1);
    assert_eq!(
        roi["rowBands"].as_array().unwrap().len() as u64,
        roi["rowBandCount"].as_u64().unwrap()
    );
    assert_eq!(
        det["panelBoxSourcePx"],
        serde_json::json!({
            "x": 206 + roi["panelBox"]["px"]["x"].as_i64().unwrap(),
            "y": 173 + roi["panelBox"]["px"]["y"].as_i64().unwrap(),
            "w": roi["panelBox"]["px"]["w"],
            "h": roi["panelBox"]["px"]["h"]
        })
    );
    assert_eq!(
        det["roiCalibration"]["hint"],
        "panel_centered_horizontally_in_roi"
    );
    assert_eq!(
        det["roiCalibration"]["inputRoiNormalized"],
        serde_json::json!({"x": 0.0, "y": 0.0, "w": 1.0, "h": 1.0})
    );

    let (ok2, value2, err2) = detect_raw(
        &img.pixels,
        img.width,
        img.height,
        "rgb8",
        "roi",
        "206,173",
        &[],
    );
    assert!(ok2, "second cli failed: {err2}");
    assert_eq!(value["detection"], value2["detection"]);
}

#[test]
fn scoreboard_detect_fullframe_uses_default_roi_and_maps_back_to_frame() {
    let img = synthetic_fullframe();
    let (ok, value, err) = detect_raw(
        &img.pixels,
        img.width,
        img.height,
        "rgb8",
        "fullframe",
        "0,0",
        &[],
    );
    assert!(ok, "cli failed: {err}");
    let det = &value["detection"];
    assert_eq!(det["inputKind"], "fullframe");
    assert_eq!(det["frameSize"], serde_json::json!({"w": 1280, "h": 720}));
    assert_eq!(
        det["roiCropBoxPx"],
        serde_json::json!({
            "x": 206, "y": 173, "w": 872, "h": 367, "right": 1078, "bottom": 540
        })
    );
    let roi = &det["roiDetection"];
    assert_eq!(roi["roiSize"], serde_json::json!({"w": 872, "h": 367}));
    assert_eq!(roi["presence"], true, "det={det:#}");
    assert_eq!(roi["activeTabHint"]["page"], "main");
    let crop = &det["roiCropBoxPx"];
    let px = &roi["panelBox"]["px"];
    assert_eq!(
        det["panelBoxSourcePx"],
        serde_json::json!({
            "x": crop["x"].as_i64().unwrap() + px["x"].as_i64().unwrap(),
            "y": crop["y"].as_i64().unwrap() + px["y"].as_i64().unwrap(),
            "w": px["w"],
            "h": px["h"]
        })
    );
    let norm = &det["panelBoxFrameNormalized"];
    for key in ["x", "y", "w", "h"] {
        assert!(norm[key].is_number());
        let v = norm[key].as_f64().unwrap();
        assert!((0.0..=1.0).contains(&v), "norm {key}={v}");
    }
    assert_eq!(
        det["roiCalibration"]["hint"],
        "panel_inside_default_roi_with_margin"
    );
    assert_eq!(
        det["roiCalibration"]["defaultProfile"],
        "cs2-16x9-normalized-v1"
    );
    assert!(det["roiCalibration"]["defaultRoiNormalized"]["x"].is_number());
    assert_eq!(value["input"]["inputKind"], "fullframe");
}

#[test]
fn scoreboard_detect_auto_infers_roi_and_fullframe() {
    let roi = synthetic_roi();
    let (ok, value, err) = detect_raw(
        &roi.pixels,
        roi.width,
        roi.height,
        "rgb8",
        "auto",
        "0,0",
        &[],
    );
    assert!(ok, "roi auto failed: {err}");
    assert_eq!(value["detection"]["inputKind"], "roi");
    assert_eq!(value["detection"]["roiDetection"]["presence"], true);

    let full = synthetic_fullframe();
    let (ok, value, err) = detect_raw(
        &full.pixels,
        full.width,
        full.height,
        "rgb8",
        "auto",
        "0,0",
        &[],
    );
    assert!(ok, "full auto failed: {err}");
    assert_eq!(value["detection"]["inputKind"], "fullframe");
    assert_eq!(value["detection"]["roiDetection"]["presence"], true);

    // Default format/input-kind when omitted.
    let (ok, value, err) = run_cli(
        &[
            "scoreboard-detect",
            "--input",
            "-",
            "--width",
            &roi.width.to_string(),
            "--height",
            &roi.height.to_string(),
            "--compact",
        ],
        &roi.pixels,
    );
    assert!(ok, "defaults failed: {err}");
    assert_eq!(value["input"]["format"], "rgb8");
    assert_eq!(value["input"]["inputKind"], "auto");
    assert_eq!(value["detection"]["inputKind"], "roi");
}

#[test]
fn scoreboard_detect_gray8_and_file_input() {
    let rgb = synthetic_roi();
    let gray = rgb.to_gray8();
    let (ok, value, err) = detect_raw(&gray, rgb.width, rgb.height, "gray8", "roi", "0,0", &[]);
    assert!(ok, "gray8 failed: {err}");
    assert_eq!(value["input"]["format"], "gray8");
    assert_eq!(value["input"]["bytes"], 872 * 367);
    let roi = &value["detection"]["roiDetection"];
    assert_eq!(roi["presence"], true, "det={:#}", value["detection"]);
    assert_eq!(roi["features"]["meanChroma"], 0.0);

    // File input + --output file path.
    let tmp = tempfile::tempdir().expect("tempdir");
    let raw_path = tmp.path().join("roi.raw");
    let out_path = tmp.path().join("out.json");
    std::fs::write(&raw_path, &rgb.pixels).expect("write raw");
    let (ok, _, err) = run_cli(
        &[
            "scoreboard-detect",
            "--input",
            raw_path.to_str().unwrap(),
            "--width",
            "872",
            "--height",
            "367",
            "--input-kind",
            "roi",
            "--roi-origin",
            "206,173",
            "--compact",
            "--output",
            out_path.to_str().unwrap(),
        ],
        b"",
    );
    assert!(ok, "file input failed: {err}");
    let text = std::fs::read_to_string(&out_path).expect("read output");
    let value: Value = serde_json::from_str(&text).expect("valid output JSON");
    assert_eq!(
        value["detection"]["roiOrigin"],
        serde_json::json!({"x": 206, "y": 173})
    );
    assert_eq!(value["detection"]["roiDetection"]["presence"], true);
}

#[test]
fn scoreboard_detect_rejects_bad_dimensions_and_byte_lengths() {
    // Wrong byte length for 4x4 rgb8 (needs 48).
    let (ok, _, err) = detect_raw(&[0u8; 10], 4, 4, "rgb8", "roi", "0,0", &[]);
    assert!(!ok);
    assert!(
        err.contains("require 48 bytes") && err.contains("got 10"),
        "stderr={err}"
    );

    // Wrong byte length for 4x4 gray8 (needs 16).
    let (ok, _, err) = detect_raw(&[0u8; 15], 4, 4, "gray8", "roi", "0,0", &[]);
    assert!(!ok);
    assert!(
        err.contains("require 16 bytes") && err.contains("got 15"),
        "stderr={err}"
    );

    // Zero dimensions.
    let (ok, _, err) = detect_raw(&[], 0, 4, "rgb8", "roi", "0,0", &[]);
    assert!(!ok);
    assert!(err.contains("must be non-zero"), "stderr={err}");
    let (ok, _, err) = detect_raw(&[], 4, 0, "rgb8", "roi", "0,0", &[]);
    assert!(!ok);
    assert!(err.contains("must be non-zero"), "stderr={err}");

    // Invalid format / input kind.
    let (ok, _, err) = detect_raw(&[0u8; 48], 4, 4, "bgr8", "roi", "0,0", &[]);
    assert!(!ok);
    assert!(err.contains("invalid pixel format"), "stderr={err}");
    let (ok, _, err) = detect_raw(&[0u8; 48], 4, 4, "rgb8", "crop", "0,0", &[]);
    assert!(!ok);
    assert!(err.contains("invalid --input-kind"), "stderr={err}");

    // Non-finite threshold is rejected by config validation.
    let (ok, _, err) = detect_raw(
        &[0u8; 48],
        4,
        4,
        "rgb8",
        "roi",
        "0,0",
        &["--presence-threshold", "NaN"],
    );
    assert!(!ok);
    assert!(
        err.contains("presence threshold must be finite"),
        "stderr={err}"
    );

    // Missing required options and unreadable input file.
    let (ok, _, err) = run_cli(&["scoreboard-detect", "--input", "-", "--height", "4"], &[]);
    assert!(!ok);
    assert!(err.contains("requires --width"), "stderr={err}");
    let (ok, _, err) = run_cli(
        &[
            "scoreboard-detect",
            "--input",
            "/definitely/not/here.raw",
            "--width",
            "4",
            "--height",
            "4",
        ],
        &[],
    );
    assert!(!ok);
    assert!(err.contains("failed to read"), "stderr={err}");
}
