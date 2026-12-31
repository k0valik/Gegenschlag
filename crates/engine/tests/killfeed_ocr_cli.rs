use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_gegenschlag-vision")
}

const W: u32 = 360;
const H: u32 = 96;

fn synthetic_raw() -> Vec<u8> {
    let mut buf = vec![0u8; (W * H * 3) as usize];
    for px in buf.chunks_exact_mut(3) {
        px[0] = 20;
        px[1] = 24;
        px[2] = 30;
    }
    let set = |buf: &mut Vec<u8>, x: u32, y: u32, rgb: (u8, u8, u8)| {
        let idx = ((y * W + x) * 3) as usize;
        buf[idx] = rgb.0;
        buf[idx + 1] = rgb.1;
        buf[idx + 2] = rgb.2;
    };
    // Killer/victim dense striped glyph-like block.
    for y in 10..32u32 {
        for x in 10..90u32 {
            if (x - 10) % 6 < 3 && ((y - 10) / 2) % 2 == 0 {
                set(&mut buf, x, y, (235, 235, 235));
            }
        }
    }
    // Distinct assister pattern (diagonal).
    for y in 10..32u32 {
        for x in 110..170u32 {
            if (x + y) % 3 == 0 {
                set(&mut buf, x, y, (230, 180, 90));
            }
        }
    }
    for y in 10..32u32 {
        for x in 210..270u32 {
            if (x - 210) % 6 < 3 && ((y - 10) / 2) % 2 == 0 {
                set(&mut buf, x, y, (235, 235, 235));
            }
        }
    }
    // Duplicate killer pattern in a second frame (same relative crop pixels).
    for y in 55..77u32 {
        for x in 10..90u32 {
            if (x - 10) % 6 < 3 && ((y - 55) / 2) % 2 == 0 {
                set(&mut buf, x, y, (235, 235, 235));
            }
        }
    }
    // Second assister pattern at (110,55) (distinct block/checker shape).
    for y in 55..77u32 {
        for x in 110..170u32 {
            if ((x - 110) / 5) % 2 == 0 && ((y - 55) / 4) % 2 == 0 {
                set(&mut buf, x, y, (150, 220, 240));
            }
        }
    }
    // Victim box at (210,55) intentionally left as blank dark background.
    buf
}

fn base_plan() -> Value {
    json!({
        "schema": "killfeed-ocr-plan-input-v1",
        "schemaVersion": 1,
        "rows": [
            {
                "sessionId": "s1",
                "frameId": "f1",
                "rowId": "r1",
                "timestampMs": 1000,
                "roleBoxes": {
                    "killer": {"rect": {"x": 10, "y": 10, "w": 80, "h": 22}, "confidence": 0.9},
                    "assister": {"rect": {"x": 110, "y": 10, "w": 60, "h": 22}},
                    "victim": {"rect": {"x": 210, "y": 10, "w": 60, "h": 22}}
                }
            },
            {
                "sessionId": "s1",
                "frameId": "f2",
                "rowId": "r2",
                "timestampMs": 2000,
                "roleBoxes": {
                    "killer": {"rect": {"x": 10, "y": 55, "w": 80, "h": 22}},
                    "victim": {"rect": {"x": 210, "y": 55, "w": 60, "h": 22}}
                }
            }
        ]
    })
}

fn run_plan(raw: &[u8], width: u32, height: u32, plan: &Value) -> (bool, Value, String) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let raw_path = tmp.path().join("raw.bin");
    let plan_path = tmp.path().join("plan.json");
    std::fs::write(&raw_path, raw).expect("write raw");
    std::fs::write(&plan_path, serde_json::to_vec(plan).unwrap()).expect("write plan");
    let width_s = width.to_string();
    let height_s = height.to_string();
    let output = Command::new(bin())
        .args([
            "killfeed-ocr-plan",
            "--input",
            raw_path.to_str().unwrap(),
            "--width",
            &width_s,
            "--height",
            &height_s,
            "--format",
            "rgb8",
            "--plan",
            plan_path.to_str().unwrap(),
            "--compact",
        ])
        .output()
        .expect("run gegenschlag-vision");
    let ok = output.status.success();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let value = if ok {
        serde_json::from_slice(&output.stdout).expect("valid JSON")
    } else {
        Value::Null
    };
    (ok, value, stderr)
}

fn run_plan_stdin(raw: &[u8], width: u32, height: u32, plan_text: &str) -> (bool, Value, String) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let plan_path = tmp.path().join("plan.json");
    std::fs::write(&plan_path, plan_text).expect("write plan");
    let width_s = width.to_string();
    let height_s = height.to_string();
    let mut child = Command::new(bin())
        .args([
            "killfeed-ocr-plan",
            "--input",
            "-",
            "--width",
            &width_s,
            "--height",
            &height_s,
            "--format",
            "rgb8",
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
    let value = if ok {
        serde_json::from_slice(&output.stdout).expect("valid JSON")
    } else {
        Value::Null
    };
    (ok, value, stderr)
}

#[test]
fn plan_preserves_roles_clusters_batches_and_raw_cache_dispositions() {
    let raw = synthetic_raw();
    let plan = base_plan();
    let (ok, value, err) = run_plan(&raw, W, H, &plan);
    assert!(ok, "plan failed: {err}");
    assert_eq!(value["schemaVersion"], 1);
    assert_eq!(value["algoVersion"], "killfeed-ocr-plan-v1");
    assert_eq!(value["input"]["width"], W);
    assert_eq!(value["input"]["height"], H);
    assert_eq!(value["input"]["bytes"], W * H * 3);
    assert_eq!(value["input"]["rows"], 2);
    assert_eq!(value["input"]["planSha256"].as_str().unwrap().len(), 64);
    assert_eq!(value["input"]["pixelsSha256"].as_str().unwrap().len(), 64);
    assert_eq!(value["roleSemantics"]["assisterIsNotKiller"], true);
    assert_eq!(value["roleSemantics"]["economyInferred"], false);
    assert_eq!(value["roleSemantics"]["killRewardApplied"], false);
    assert_eq!(value["roleSemantics"]["assistsPayKillReward"], false);
    let ocr_key = value["ocrCacheKey"]["key"].as_str().unwrap().to_string();
    assert!(ocr_key.starts_with("medium-ocr-probe-mnn-"));

    let strips = value["plan"]["stripRecords"].as_array().unwrap();
    assert_eq!(strips.len(), 5);
    let roles: Vec<&str> = strips.iter().map(|s| s["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["killer", "assister", "victim", "killer", "victim"]);
    let ids: Vec<&str> = strips
        .iter()
        .map(|s| s["stripId"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "r1:killer",
            "r1:assister",
            "r1:victim",
            "r2:killer",
            "r2:victim"
        ]
    );
    assert!((strips[0]["roleConfidence"].as_f64().unwrap() - 0.9).abs() < 1e-6);
    assert_eq!(strips[0]["nameCacheStatus"], "miss");
    assert_eq!(strips[1]["role"], "assister");
    assert_ne!(strips[1]["stripId"], strips[0]["stripId"]);
    assert_eq!(strips[3]["nameCacheStatus"], "hit");
    assert_eq!(strips[4]["nameCacheStatus"], "low_quality_skip");
    assert_eq!(strips[4]["ocrDisposition"], "skipped_low_quality");
    assert!(strips[4]["lowQualityReasons"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "low_foreground_mass"));

    // Duplicate pixel pattern produces the same normalized digest/descriptor.
    let d_k1 = strips[0]["normalized"]["digest"].as_str().unwrap();
    let d_k2 = strips[3]["normalized"]["digest"].as_str().unwrap();
    assert_eq!(d_k1, d_k2);
    let n_k1 = strips[0]["normalized"]["width"].as_u64().unwrap();
    assert_eq!(
        n_k1,
        strips[0]["normalized"]["widthBucket"].as_u64().unwrap()
    );
    assert!(strips[0]["normalized"]["sourceWidth"].as_u64().unwrap() == 80 + 4);

    let tasks = value["plan"]["batchPlan"]["tasks"].as_array().unwrap();
    let task_ids: Vec<&str> = tasks
        .iter()
        .map(|t| t["stripId"].as_str().unwrap())
        .collect();
    assert!(task_ids.contains(&"r1:killer"));
    assert!(task_ids.contains(&"r1:assister"));
    assert!(task_ids.contains(&"r1:victim"));
    assert!(
        !task_ids.contains(&"r2:killer"),
        "cluster hit must not create task"
    );
    let batches = value["plan"]["batchPlan"]["batches"].as_array().unwrap();
    assert!(!batches.is_empty());
    let mut bucket_sum = 0usize;
    for batch in batches {
        let bucket = batch["widthBucket"].as_u64().unwrap();
        let items = batch["tasks"].as_array().unwrap();
        bucket_sum += items.len();
        assert!(items
            .iter()
            .all(|t| t["widthBucket"].as_u64().unwrap() == bucket));
    }
    assert_eq!(bucket_sum, tasks.len());
    assert_eq!(value["plan"]["summary"]["countsSumToStrips"], true);
    assert_eq!(
        value["plan"]["summary"]["roleSemantics"]["assisterIsNotKiller"],
        true
    );

    let raw_records = value["plan"]["rawRecords"].as_array().unwrap();
    assert_eq!(raw_records.len(), 5);
    for record in raw_records {
        assert_eq!(record["rawTextPreserved"], true);
        assert_eq!(record["rawText"], Value::Null);
        assert_eq!(record["results"].as_array().unwrap().len(), 0);
    }
    assert_eq!(value["plan"]["pendingTasks"].as_array().unwrap().len(), 3);

    // Second run: raw-cache hit + probe OCR result + error result.
    let k_task = tasks.iter().find(|t| t["stripId"] == "r1:killer").unwrap();
    let cache_entry = json!({
        "schema": "killfeed-ocr-raw-cache-v1",
        "schemaVersion": 1,
        "ocrKey": ocr_key,
        "tier": "medium",
        "backend": "ocr-probe-mnn",
        "normalizedDigest": k_task["normalizedDigest"],
        "normalized": k_task["normalized"],
        "payload": {
            "ocrKey": ocr_key,
            "tier": "medium",
            "backend": "ocr-probe-mnn",
            "model": "PP-OCRv6_medium_rec",
            "rawText": "K1ller",
            "confidence": 0.93,
            "results": [{"text": "K1ller", "confidence": 0.93}],
            "topCandidates": [{"text": "K1ller", "confidence": 0.93}],
            "textFlags": [],
            "warnings": [],
            "error": null,
            "rawMeta": {}
        }
    });
    let mut plan2 = plan.clone();
    plan2["rawCache"] = json!([cache_entry]);
    plan2["ocrResults"] = json!([
        {
            "stripId": "r1:assister",
            "raw": {
                "results": [
                    {"text": "A55ist", "confidence": 0.9},
                    {"text": "Assist", "confidence": 0.88}
                ],
                "meta": {"mode": "engine"}
            }
        },
        {"stripId": "r1:victim", "error": "mock_backend_failure"}
    ]);
    let (ok2, value2, err2) = run_plan(&raw, W, H, &plan2);
    assert!(ok2, "second plan failed: {err2}");
    let strips2 = value2["plan"]["stripRecords"].as_array().unwrap();
    let find = |id: &str| {
        strips2
            .iter()
            .find(|s| s["stripId"] == id)
            .unwrap_or_else(|| panic!("missing strip {id}"))
    };
    assert_eq!(find("r1:killer")["ocrDisposition"], "reused_raw_cache");
    assert_eq!(find("r1:killer")["ocrSource"], "raw_ocr_cache");
    assert_eq!(find("r1:assister")["ocrDisposition"], "ocr_called");
    assert_eq!(find("r1:assister")["ocrSource"], "ocr_call");
    assert_eq!(find("r1:victim")["ocrDisposition"], "error");
    assert_eq!(find("r2:killer")["ocrDisposition"], "reused_name_cache");
    assert_eq!(find("r2:killer")["ocrSource"], "name_cache_hit");
    assert_eq!(
        find("r2:killer")["reusedFromRepresentativeStripId"],
        "r1:killer"
    );
    let summary2 = &value2["plan"]["summary"];
    assert_eq!(summary2["countsSumToStrips"], true);
    assert_eq!(summary2["rawCacheHitsThisRun"], 1);
    assert_eq!(summary2["ocrReusedRawCache"], 1);
    assert_eq!(summary2["ocrReusedNameCache"], 1);
    assert_eq!(summary2["ocrCalls"], 2);
    assert_eq!(summary2["ocrErrors"], 1);
    assert_eq!(summary2["pendingStrips"], 0);

    let raw2 = value2["plan"]["rawRecords"].as_array().unwrap();
    let raw_by_id = |id: &str| raw2.iter().find(|r| r["stripId"] == id).unwrap();
    assert_eq!(raw_by_id("r1:killer")["rawText"], "K1ller");
    assert_eq!(raw_by_id("r1:killer")["ocrStatus"], "ok");
    assert_eq!(raw_by_id("r1:killer")["ocr"]["source"], "raw_ocr_cache");
    let a_raw = raw_by_id("r1:assister");
    assert_eq!(a_raw["rawText"], "A55ist Assist");
    assert_eq!(a_raw["results"].as_array().unwrap().len(), 2);
    assert_eq!(a_raw["topCandidates"].as_array().unwrap().len(), 2);
    assert!(a_raw["textFlags"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "l33t_digits"));
    assert!(a_raw["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "multiple_candidate_texts"));
    assert_eq!(raw_by_id("r2:killer")["rawText"], "K1ller");
    assert_eq!(raw_by_id("r2:killer")["ocrStatus"], "ok");
    let v_raw = raw_by_id("r1:victim");
    assert_eq!(v_raw["ocrStatus"], "error");
    assert_eq!(v_raw["rawText"], Value::Null);
    assert_eq!(v_raw["rawTextPreserved"], true);
    assert!(v_raw["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "ocr_error:mock_backend_failure"));

    let cache_entries = value2["plan"]["rawCacheEntries"].as_array().unwrap();
    assert_eq!(cache_entries.len(), 1);
    assert_eq!(cache_entries[0]["payload"]["rawText"], "A55ist Assist");
    assert_eq!(value2["plan"]["pendingTasks"].as_array().unwrap().len(), 0);
    assert_eq!(
        value2["plan"]["appliedOcrResults"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Determinism: repeat same plan -> identical plan payload.
    let (ok3, value3, err3) = run_plan(&raw, W, H, &plan2);
    assert!(ok3, "repeat plan failed: {err3}");
    assert_eq!(value2["plan"], value3["plan"]);
    assert_eq!(value2["normalizedStrips"], value3["normalizedStrips"]);
}

#[test]
fn plan_accepts_stdin_input_and_gray8_format() {
    let raw = synthetic_raw();
    let plan = base_plan();
    let plan_text = serde_json::to_string(&plan).unwrap();
    let (ok, value, err) = run_plan_stdin(&raw, W, H, &plan_text);
    assert!(ok, "stdin plan failed: {err}");
    assert_eq!(value["plan"]["stripRecords"].as_array().unwrap().len(), 5);

    // Gray8 buffer: convert raw RGB to luma and use --format gray8.
    let mut gray = Vec::with_capacity((W * H) as usize);
    for px in raw.chunks_exact(3) {
        gray.push(
            ((px[0] as u32 * 19595 + px[1] as u32 * 38470 + px[2] as u32 * 7471 + 0x8000) >> 16)
                .min(255) as u8,
        );
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let raw_path = tmp.path().join("raw.gray");
    let plan_path = tmp.path().join("plan.json");
    std::fs::write(&raw_path, &gray).unwrap();
    std::fs::write(&plan_path, &plan_text).unwrap();
    let output = Command::new(bin())
        .args([
            "killfeed-ocr-plan",
            "--input",
            raw_path.to_str().unwrap(),
            "--width",
            &W.to_string(),
            "--height",
            &H.to_string(),
            "--format",
            "gray8",
            "--plan",
            plan_path.to_str().unwrap(),
            "--compact",
        ])
        .output()
        .expect("run");
    assert!(
        output.status.success(),
        "gray8 failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["input"]["format"], "gray8");
    assert_eq!(value["input"]["bytes"], W * H);
    assert_eq!(value["plan"]["stripRecords"].as_array().unwrap().len(), 5);
}

#[test]
fn plan_rejects_invalid_inputs_and_unknown_ocr_targets() {
    let raw = synthetic_raw();
    let plan = base_plan();

    // Bad raw byte length.
    let (ok, _, err) = run_plan(&raw[..10], W, H, &plan);
    assert!(!ok);
    assert!(
        err.contains("require") && err.contains("got 10"),
        "stderr={err}"
    );

    // Zero dimensions.
    let (ok, _, err) = run_plan(&raw, 0, H, &plan);
    assert!(!ok);
    assert!(err.contains("must be non-zero"), "stderr={err}");

    // Bad plan schema / missing rows.
    let mut bad = plan.clone();
    bad["schema"] = json!("other-v1");
    let (ok, _, err) = run_plan(&raw, W, H, &bad);
    assert!(!ok);
    assert!(
        err.contains("unsupported killfeed plan schema"),
        "stderr={err}"
    );

    let mut bad = plan.clone();
    bad["schemaVersion"] = json!(2);
    let (ok, _, err) = run_plan(&raw, W, H, &bad);
    assert!(!ok);
    assert!(
        err.contains("unsupported killfeed plan schemaVersion"),
        "stderr={err}"
    );

    let mut bad = plan.clone();
    bad.as_object_mut().unwrap().remove("rows");
    let (ok, _, err) = run_plan(&raw, W, H, &bad);
    assert!(!ok);
    assert!(err.contains("requires a rows array"), "stderr={err}");

    // Invalid config merge (unsorted buckets).
    let mut bad = plan.clone();
    bad["config"] = json!({"strip": {"widthBuckets": [128, 64]}});
    let (ok, _, err) = run_plan(&raw, W, H, &bad);
    assert!(!ok);
    assert!(
        err.contains("width_buckets must be strictly increasing"),
        "stderr={err}"
    );

    // Zero-width role box rejected by row validation.
    let mut bad = plan.clone();
    bad["rows"][0]["roleBoxes"]["killer"]["rect"]["w"] = json!(0);
    let (ok, _, err) = run_plan(&raw, W, H, &bad);
    assert!(!ok);
    assert!(err.contains("zero width/height"), "stderr={err}");

    // Duplicate strip id across two identical rows.
    let mut bad = plan.clone();
    bad["rows"][1]["frameId"] = json!("f1");
    bad["rows"][1]["rowId"] = json!("r1");
    let (ok, _, err) = run_plan(&raw, W, H, &bad);
    assert!(!ok);
    assert!(err.contains("duplicate strip id"), "stderr={err}");

    // ocrResults targeting a non-pending strip / ambiguous match.
    let mut bad = plan.clone();
    bad["ocrResults"] = json!([{"stripId": "r2:killer", "raw": {"results": []}}]);
    let (ok, _, err) = run_plan(&raw, W, H, &bad);
    assert!(!ok);
    assert!(
        err.contains("must match exactly one pending OCR task"),
        "stderr={err}"
    );

    // Bad raw cache wrapper schema.
    let mut bad = plan.clone();
    bad["rawCache"] = json!([{"schema": "wrong", "schemaVersion": 1}]);
    let (ok, _, err) = run_plan(&raw, W, H, &bad);
    assert!(!ok);
    assert!(
        err.contains("invalid raw OCR cache JSON")
            || err.contains("unsupported raw OCR cache schema"),
        "stderr={err}"
    );

    // Both --input - and --plan - is rejected.
    let output = Command::new(bin())
        .args([
            "killfeed-ocr-plan",
            "--input",
            "-",
            "--width",
            "4",
            "--height",
            "4",
            "--plan",
            "-",
        ])
        .output()
        .expect("run");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot both read from stdin"));
}

#[test]
fn plan_supports_multiple_assisters_and_exposes_versioned_policy() {
    let raw = synthetic_raw();
    let plan = json!({
        "schema": "killfeed-ocr-plan-input-v1",
        "schemaVersion": 1,
        "rows": [{
            "sessionId": "s1",
            "frameId": "f1",
            "rowId": "r1",
            "timestampMs": 1000,
            "roleBoxes": {
                "killer": {"rect": {"x": 10, "y": 10, "w": 80, "h": 22}},
                "assisters": [
                    {"rect": {"x": 110, "y": 10, "w": 60, "h": 22}},
                    {"rect": {"x": 110, "y": 55, "w": 60, "h": 22}}
                ],
                "victim": {"rect": {"x": 210, "y": 10, "w": 60, "h": 22}}
            }
        }]
    });
    let (ok, value, err) = run_plan(&raw, W, H, &plan);
    assert!(ok, "multi-assister plan failed: {err}");
    let strips = value["plan"]["stripRecords"].as_array().unwrap();
    assert_eq!(strips.len(), 4);
    let roles: Vec<&str> = strips.iter().map(|s| s["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["killer", "assister", "assister2", "victim"]);
    let groups: Vec<&str> = strips
        .iter()
        .map(|s| s["roleGroup"].as_str().unwrap())
        .collect();
    assert_eq!(groups, ["killer", "assister", "assister", "victim"]);
    assert!(strips[0].get("assisterIndex").is_none());
    assert_eq!(strips[1]["assisterIndex"], 0);
    assert_eq!(strips[2]["assisterIndex"], 1);
    assert!(strips[3].get("assisterIndex").is_none());
    let ids: Vec<&str> = strips
        .iter()
        .map(|s| s["stripId"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        ["r1:killer", "r1:assister", "r1:assister2", "r1:victim"]
    );
    assert!(strips.iter().all(|s| s["nameCacheStatus"] == "miss"));
    let clusters: std::collections::BTreeSet<&str> = strips
        .iter()
        .map(|s| s["clusterId"].as_str().unwrap())
        .collect();
    assert_eq!(clusters.len(), 4);
    let strip_tasks = value["plan"]["batchPlan"]["tasks"].as_array().unwrap();
    assert_eq!(strip_tasks.len(), 4);
    let task_roles: std::collections::BTreeSet<&str> = strip_tasks
        .iter()
        .map(|t| t["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        task_roles,
        ["killer", "assister", "assister2", "victim"]
            .into_iter()
            .collect()
    );
    let task_by_id = |id: &str| {
        strip_tasks
            .iter()
            .find(|t| t["stripId"] == id)
            .unwrap_or_else(|| panic!("missing task {id}"))
    };
    assert_eq!(task_by_id("r1:assister2")["roleGroup"], "assister");
    assert_eq!(task_by_id("r1:assister2")["assisterIndex"], 1);
    let raw_records = value["plan"]["rawRecords"].as_array().unwrap();
    assert_eq!(raw_records.len(), 4);
    let raw_roles: Vec<&str> = raw_records
        .iter()
        .map(|r| r["role"].as_str().unwrap())
        .collect();
    assert_eq!(raw_roles, ["killer", "assister", "assister2", "victim"]);
    assert_eq!(value["plan"]["summary"]["nameClusterPolicy"], "legacy-v1");

    // Matching legacy `assister` + `assisters[0]` is accepted; conflict rejected.
    let mut matching = plan.clone();
    matching["rows"][0]["roleBoxes"]["assister"] =
        matching["rows"][0]["roleBoxes"]["assisters"][0].clone();
    let (ok, value_matching, err) = run_plan(&raw, W, H, &matching);
    assert!(ok, "matching legacy assister accepted: {err}");
    assert_eq!(
        value_matching["plan"]["stripRecords"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let mut conflict = plan.clone();
    conflict["rows"][0]["roleBoxes"]["assister"] =
        json!({"rect": {"x": 10, "y": 55, "w": 10, "h": 10}});
    let (ok, _, err) = run_plan(&raw, W, H, &conflict);
    assert!(!ok);
    assert!(err.contains("conflicts with assisters[0]"), "stderr={err}");

    // Versioned conservative policy is configurable through the plan config.
    let mut conservative = plan.clone();
    conservative["config"] = json!({
        "cluster": {"purityPolicy": "conservative-margin-v2"}
    });
    let (ok, value_conservative, err) = run_plan(&raw, W, H, &conservative);
    assert!(ok, "conservative policy plan failed: {err}");
    assert_eq!(
        value_conservative["plan"]["summary"]["nameClusterPolicy"],
        "conservative-margin-v2"
    );
    let mut bad_policy = plan.clone();
    bad_policy["config"] = json!({"cluster": {"purityPolicy": "unknown-v9"}});
    let (ok, _, _err) = run_plan(&raw, W, H, &bad_policy);
    assert!(!ok);
}
