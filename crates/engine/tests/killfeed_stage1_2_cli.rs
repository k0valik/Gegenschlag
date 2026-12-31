use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_gegenschlag-vision")
}

const W: u32 = 409;
const H: u32 = 184;
const TW: u32 = 10;
const TH: u32 = 8;

fn template_gray() -> Vec<u8> {
    let mut out = Vec::with_capacity((TW * TH) as usize);
    for y in 0..TH {
        for x in 0..TW {
            out.push((110 + x * 10 + y * 4) as u8);
        }
    }
    out
}

fn roi_rgb() -> Vec<u8> {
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
    let mut img = pixels.clone();
    let set = |buf: &mut Vec<u8>, x: i32, y: i32, rgb: (u8, u8, u8)| {
        if x < 0 || y < 0 || x >= W as i32 || y >= H as i32 {
            return;
        }
        let idx = ((y as u32 * W + x as u32) * 3) as usize;
        buf[idx] = rgb.0;
        buf[idx + 1] = rgb.1;
        buf[idx + 2] = rgb.2;
    };
    let y0 = 13i32;
    let row_h = 22i32;
    let plate_x0 = 230i32;
    let x1 = 402i32;
    for y in y0..y0 + row_h {
        for x in plate_x0..x1 {
            let idx = ((y as u32 * W + x as u32) * 3) as usize;
            let r = img[idx] as f64 * 0.56;
            let g = img[idx + 1] as f64 * 0.56;
            let b = img[idx + 2] as f64 * 0.56 + 6.0;
            img[idx] = r as u8;
            img[idx + 1] = g as u8;
            img[idx + 2] = b as u8;
        }
    }
    for x in plate_x0..x1 {
        let idx = ((y0 as u32 * W + x as u32) * 3) as usize;
        img[idx] = (img[idx] as u32 + 25).min(255) as u8;
        img[idx + 1] = (img[idx + 1] as u32 + 25).min(255) as u8;
        img[idx + 2] = (img[idx + 2] as u32 + 25).min(255) as u8;
        let yb = y0 + row_h - 1;
        let idx = ((yb as u32 * W + x as u32) * 3) as usize;
        img[idx] = (img[idx] as u32 + 20).min(255) as u8;
        img[idx + 1] = (img[idx + 1] as u32 + 20).min(255) as u8;
        img[idx + 2] = (img[idx + 2] as u32 + 20).min(255) as u8;
    }
    let white = (230, 230, 230);
    for gx in [250, 257, 264, 271, 295, 302, 309, 316] {
        for yy in 22..28 {
            for xx in gx..gx + 5 {
                set(&mut img, xx, yy, white);
            }
        }
    }
    let tpl = template_gray();
    for yy in 0..TH {
        for xx in 0..TW {
            let v = tpl[(yy * TW + xx) as usize];
            set(&mut img, 280 + xx as i32, 20 + yy as i32, (v, v, v));
        }
    }
    img
}

fn raw_blob() -> Vec<u8> {
    let mut raw = template_gray();
    raw.extend_from_slice(&roi_rgb());
    raw
}

fn base_plan() -> Value {
    let tlen = (TW * TH) as usize;
    let rlen = (W * H * 3) as usize;
    json!({
        "schema": "killfeed-stage1-2-input-v1",
        "schemaVersion": 1,
        "roiOrigin": {"x": 871, "y": 37},
        "config": {
            "detector": {"presenceThreshold": 0.35, "changeThreshold": 0.25},
            "segment": {"expectedIconHeight": 10.0}
        },
        "templates": [{
            "rawIconId": "synthetic_icon",
            "canonicalWeaponId": "synthetic_icon",
            "iconClass": "weapon",
            "semanticGroup": "rifle",
            "modifierFlags": [],
            "isKnife": false,
            "isWeapon": true,
            "isModifier": false,
            "isEnvironment": false,
            "isAssistMarker": false,
            "meaning": "synthetic icon",
            "width": TW,
            "height": TH,
            "offset": 0,
            "length": tlen
        }],
        "roi": {
            "width": W,
            "height": H,
            "format": "rgb8",
            "offset": tlen,
            "length": rlen
        }
    })
}

fn run_cli(raw: &[u8], plan: &Value) -> (bool, Value, String) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let plan_path = tmp.path().join("plan.json");
    std::fs::write(&plan_path, serde_json::to_vec(plan).unwrap()).expect("write plan");
    let mut child = Command::new(bin())
        .args([
            "killfeed-stage1-2",
            "--input",
            "-",
            "--plan",
            plan_path.to_str().unwrap(),
            "--compact",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    let _ = child.stdin.as_mut().unwrap().write_all(raw);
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

#[test]
fn killfeed_stage1_2_envelope_mapping_and_icon_match() {
    let raw = raw_blob();
    let plan = base_plan();
    let (ok, value, err) = run_cli(&raw, &plan);
    assert!(ok, "stage1-2 failed: {err}");
    assert_eq!(value["schemaVersion"], 1);
    assert_eq!(
        value["algoVersion"],
        "killfeed-stage1-prepass+stage2-segmentation-v1"
    );
    assert_eq!(
        value["stageBoundary"],
        "stage1a-prepass+stage2-row-content-split-no-ocr"
    );
    assert_eq!(value["input"]["schema"], "killfeed-stage1-2-input-v1");
    assert_eq!(value["input"]["bytes"], raw.len());
    assert_eq!(value["input"]["width"], W);
    assert_eq!(value["input"]["height"], H);
    assert_eq!(value["input"]["roiOrigin"], json!({"x": 871, "y": 37}));
    assert_eq!(value["input"]["templates"], 1);
    assert_eq!(value["input"]["planSha256"].as_str().unwrap().len(), 64);
    assert_eq!(value["input"]["pixelsSha256"].as_str().unwrap().len(), 64);
    assert_eq!(value["semantics"]["assisterIsNotKiller"], true);
    assert_eq!(value["semantics"]["economyInferred"], false);
    assert_eq!(value["semantics"]["assistsPayKillReward"], false);
    assert_eq!(value["semantics"]["highRecallPrepass"], true);
    assert_eq!(value["semantics"]["iconsOptional"], true);
    assert_eq!(value["detection"]["presence"], true);
    let det_rows = value["detection"]["rows"].as_array().unwrap();
    let rows = value["rows"].as_array().unwrap();
    assert_eq!(rows.len(), det_rows.len());
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    let det = &det_rows[0];
    assert_eq!(row["rowId"], det["rowId"]);
    assert_eq!(row["slot"], det["slot"]);
    assert_eq!(row["rectRoi"], det["rectLocal"]);
    assert_eq!(row["rectSource"], det["rectSource"]);
    assert_eq!(row["quality"], det["quality"]);
    assert_eq!(row["fingerprint"], det["fingerprint"]);
    assert_eq!(row["stripSize"]["width"], det["rectLocal"]["w"],);
    assert_eq!(row["stripSize"]["height"], det["rectLocal"]["h"],);
    let seg = &row["segment"];
    assert_eq!(seg["layout"]["hasKiller"], true, "{seg:#}");
    assert_eq!(seg["layout"]["hasVictim"], true, "{seg:#}");
    let icons = seg["icons"].as_array().unwrap();
    assert!(
        icons
            .iter()
            .any(|i| i["rawIconId"] == "synthetic_icon" && i["decision"] == "matched"),
        "{seg:#}"
    );
    // Map Stage 2 row-local rectangles to ROI and source coordinates.
    let row_roi = &row["rectRoi"];
    let row_source = &row["rectSource"];
    for role in [&seg["roles"]["killer"], &seg["roles"]["victim"]] {
        if role["present"] == true {
            let rr = &role["rectRow"];
            let roi = &role["rectRoi"];
            let src = &role["rectSource"];
            assert_eq!(
                roi["x"].as_i64().unwrap(),
                rr["x"].as_i64().unwrap() + row_roi["x"].as_i64().unwrap()
            );
            assert_eq!(
                roi["y"].as_i64().unwrap(),
                rr["y"].as_i64().unwrap() + row_roi["y"].as_i64().unwrap()
            );
            assert_eq!(
                src["x"].as_i64().unwrap(),
                rr["x"].as_i64().unwrap() + row_source["x"].as_i64().unwrap()
            );
            assert_eq!(role["sourceFrame"], *src);
        }
    }
    for icon in icons {
        let rr = &icon["rectRow"];
        let roi = &icon["rectRoi"];
        let src = &icon["rectSource"];
        assert_eq!(
            roi["x"].as_i64().unwrap(),
            rr["x"].as_i64().unwrap() + row_roi["x"].as_i64().unwrap()
        );
        assert_eq!(
            src["x"].as_i64().unwrap(),
            rr["x"].as_i64().unwrap() + row_source["x"].as_i64().unwrap()
        );
    }
    assert_eq!(seg["quality"]["rowQuality"], row["quality"]);

    let (ok2, value2, err2) = run_cli(&raw, &plan);
    assert!(ok2, "second stage1-2 failed: {err2}");
    assert_eq!(value["detection"], value2["detection"]);
    assert_eq!(value["rows"], value2["rows"]);
}

#[test]
fn killfeed_stage1_2_rejects_bad_plan_and_buffers() {
    let raw = raw_blob();
    let mut bad_schema = base_plan();
    bad_schema["schema"] = json!("wrong-schema");
    let (ok, _, err) = run_cli(&raw, &bad_schema);
    assert!(!ok);
    assert!(
        err.contains("unsupported killfeed stage1-2 plan schema"),
        "{err}"
    );

    let mut bad_version = base_plan();
    bad_version["schemaVersion"] = json!(2);
    let (ok, _, err) = run_cli(&raw, &bad_version);
    assert!(!ok);
    assert!(err.contains("schemaVersion"), "{err}");

    let mut bad_roi_len = base_plan();
    bad_roi_len["roi"]["length"] = json!((W * H * 3 - 1) as usize);
    let (ok, _, err) = run_cli(&raw, &bad_roi_len);
    assert!(!ok);
    assert!(err.contains("plan roi: length"), "{err}");

    let mut bad_format = base_plan();
    bad_format["roi"]["format"] = json!("rgba8");
    let (ok, _, err) = run_cli(&raw, &bad_format);
    assert!(!ok);
    assert!(err.contains("invalid ROI pixel format"), "{err}");

    let mut bad_template_len = base_plan();
    bad_template_len["templates"][0]["length"] = json!((TW * TH + 1) as usize);
    let (ok, _, err) = run_cli(&raw, &bad_template_len);
    assert!(!ok);
    assert!(err.contains("length"), "{err}");

    let mut bad_threshold = base_plan();
    bad_threshold["config"]["detector"]["presenceThreshold"] = json!(1.5);
    let (ok, _, err) = run_cli(&raw, &bad_threshold);
    assert!(!ok);
    assert!(err.contains("presence_threshold"), "{err}");

    let mut short_raw = raw.clone();
    short_raw.truncate(20);
    let (ok, _, err) = run_cli(&short_raw, &base_plan());
    assert!(!ok);
    assert!(err.contains("range") || err.contains("exceeds"), "{err}");
}
