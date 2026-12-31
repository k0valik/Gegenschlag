use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_gegenschlag-vision")
}

const W: u32 = 140;
const H: u32 = 22;
const TW: u32 = 10;
const TH: u32 = 8;

fn template_gray() -> Vec<u8> {
    let mut out = Vec::with_capacity((TW * TH) as usize);
    for y in 0..TH {
        for x in 0..TW {
            // Bright monotonic pattern: non-flat and well above plate luma.
            out.push((110 + x * 10 + y * 4) as u8);
        }
    }
    out
}

fn row_rgb() -> Vec<u8> {
    let mut buf = vec![0u8; (W * H * 3) as usize];
    for px in buf.chunks_exact_mut(3) {
        px[0] = 45;
        px[1] = 48;
        px[2] = 55;
    }
    let set = |buf: &mut Vec<u8>, x: u32, y: u32, v: u8| {
        let idx = ((y * W + x) * 3) as usize;
        buf[idx] = v;
        buf[idx + 1] = v;
        buf[idx + 2] = v;
    };
    // Killer glyph blocks on the left.
    for gx in [8u32, 15, 22, 29] {
        for y in 9..15u32 {
            for x in gx..gx + 5 {
                set(&mut buf, x, y, 230);
            }
        }
    }
    // Victim glyph blocks on the right.
    for gx in [53u32, 60, 67, 74] {
        for y in 9..15u32 {
            for x in gx..gx + 5 {
                set(&mut buf, x, y, 230);
            }
        }
    }
    // Exact template patch as the weapon icon.
    let tpl = template_gray();
    for y in 0..TH {
        for x in 0..TW {
            set(&mut buf, 38 + x, 7 + y, tpl[(y * TW + x) as usize]);
        }
    }
    buf
}

fn raw_blob() -> Vec<u8> {
    let mut raw = template_gray();
    raw.extend_from_slice(&row_rgb());
    raw
}

fn base_plan() -> Value {
    let tlen = (TW * TH) as usize;
    let rlen = (W * H * 3) as usize;
    json!({
        "schema": "killfeed-segment-input-v1",
        "schemaVersion": 1,
        "config": {"expectedIconHeight": 10.0},
        "templates": [{
            "rawIconId": "synthetic_rifle",
            "canonicalWeaponId": "synthetic_rifle",
            "iconClass": "weapon",
            "semanticGroup": "rifle",
            "modifierFlags": [],
            "isKnife": false,
            "isWeapon": true,
            "isModifier": false,
            "isEnvironment": false,
            "isAssistMarker": false,
            "meaning": "synthetic rifle",
            "width": TW,
            "height": TH,
            "offset": 0,
            "length": tlen
        }],
        "rows": [{
            "key": "synthetic:f1:s0:r0",
            "width": W,
            "height": H,
            "offset": tlen,
            "length": rlen,
            "rectLocal": {"x": 100, "y": 30, "w": W, "h": H},
            "rectSource": {"x": 971, "y": 67, "w": W, "h": H},
            "quality": "high"
        }]
    })
}

fn run_cli(raw: &[u8], plan: &Value) -> (bool, Value, String) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let plan_path = tmp.path().join("plan.json");
    std::fs::write(&plan_path, serde_json::to_vec(plan).unwrap()).expect("write plan");
    let mut child = Command::new(bin())
        .args([
            "killfeed-segment",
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
    child.stdin.as_mut().unwrap().write_all(raw).expect("stdin");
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
fn killfeed_segment_raw_plan_emits_versioned_envelope_and_semantics() {
    let raw = raw_blob();
    let plan = base_plan();
    let (ok, value, err) = run_cli(&raw, &plan);
    assert!(ok, "segment failed: {err}");
    assert_eq!(value["schemaVersion"], 1);
    assert_eq!(value["algoVersion"], "killfeed-segmentation-v1");
    assert_eq!(value["stageBoundary"], "stage2-row-content-split-no-ocr");
    assert_eq!(value["input"]["bytes"], raw.len());
    assert_eq!(value["input"]["templates"], 1);
    assert_eq!(value["input"]["rows"], 1);
    assert_eq!(value["input"]["planSha256"].as_str().unwrap().len(), 64);
    assert_eq!(value["input"]["pixelsSha256"].as_str().unwrap().len(), 64);
    assert_eq!(value["rowKeys"], json!(["synthetic:f1:s0:r0"]));
    assert_eq!(value["semantics"]["assisterIsNotKiller"], true);
    assert_eq!(value["semantics"]["economyInferred"], false);
    assert_eq!(value["semantics"]["assistsPayKillReward"], false);

    let rows = value["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["layout"]["classification"], "normal_kill", "{row:#}");
    assert_eq!(row["layout"]["hasKiller"], true);
    assert_eq!(row["layout"]["hasVictim"], true);
    assert_eq!(row["layout"]["iconCount"], 1);
    assert_eq!(row["roles"]["assisters"].as_array().unwrap().len(), 0);
    // Metadata mapping: rectRow shifted by rowRectLocal/rowRectSource.
    let killer_row = &row["roles"]["killer"]["rectRow"];
    let killer_roi = &row["roles"]["killer"]["rectRoi"];
    let killer_src = &row["roles"]["killer"]["rectSource"];
    assert_eq!(killer_roi["x"], killer_row["x"].as_i64().unwrap() + 100);
    assert_eq!(killer_roi["y"], killer_row["y"].as_i64().unwrap() + 30);
    assert_eq!(killer_src["x"], killer_row["x"].as_i64().unwrap() + 971);
    assert_eq!(killer_src["y"], killer_row["y"].as_i64().unwrap() + 67);
    assert_eq!(row["roles"]["killer"]["sourceFrame"], *killer_src);
    assert_eq!(row["quality"]["rowQuality"], "high");
    assert_eq!(row["icons"].as_array().unwrap().len(), 1);
    let icon = &row["icons"][0];
    assert_eq!(icon["rawIconId"], "synthetic_rifle");
    assert_eq!(icon["decision"], "matched");
    assert_eq!(icon["separator"], true);
    assert_eq!(icon["roleHint"], "separator");
    assert_eq!(icon["isWeapon"], true);
    assert_eq!(icon["canonicalWeaponId"], "synthetic_rifle");
    assert_eq!(
        icon["rectRoi"]["x"],
        icon["rectRow"]["x"].as_i64().unwrap() + 100
    );

    // Same raw bytes + plan are deterministic (runtimeMs is the only timing field).
    let (ok2, value2, err2) = run_cli(&raw, &plan);
    assert!(ok2, "second segment failed: {err2}");
    assert_eq!(value["rows"], value2["rows"]);
    assert_eq!(value["rowKeys"], value2["rowKeys"]);
}

#[test]
fn killfeed_segment_rejects_bad_plan_and_truncated_buffers() {
    let raw = raw_blob();
    let mut bad_schema = base_plan();
    bad_schema["schema"] = json!("wrong-schema");
    let (ok, _, err) = run_cli(&raw, &bad_schema);
    assert!(!ok);
    assert!(
        err.contains("unsupported killfeed segment plan schema"),
        "{err}"
    );

    let mut bad_version = base_plan();
    bad_version["schemaVersion"] = json!(2);
    let (ok, _, err) = run_cli(&raw, &bad_version);
    assert!(!ok);
    assert!(err.contains("schemaVersion"), "{err}");

    let mut truncated = base_plan();
    let tlen = (TW * TH) as usize;
    truncated["rows"][0]["length"] = json!((W * H * 3 + 10) as usize);
    let (ok, _, err) = run_cli(&raw, &truncated);
    assert!(!ok);
    assert!(err.contains("length"), "{err}");

    let mut short_raw = raw.clone();
    short_raw.truncate(tlen + 20);
    let (ok, _, err) = run_cli(&short_raw, &base_plan());
    assert!(!ok);
    assert!(err.contains("exceeds raw input size"), "{err}");

    let mut bad_config = base_plan();
    bad_config["config"] = json!({"expectedIconHeight": 0.0});
    let (ok, _, err) = run_cli(&raw, &bad_config);
    assert!(!ok);
    assert!(err.contains("expected_icon_height"), "{err}");
}
