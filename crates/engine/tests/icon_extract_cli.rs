use serde_json::Value;
use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_gegenschlag-vision")
}

fn cstr(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(s.as_bytes());
    out.push(0);
}

fn build_vsvg_resource(svg: &str) -> Vec<u8> {
    let mut data = vec![0x11, 0x22, 0x33, 0x44, 0x00, 0x00];
    data.extend_from_slice(b"<?xml version=\"1.0\"?>");
    data.extend_from_slice(svg.as_bytes());
    let head_len = 16 + 12;
    let rel = (head_len - 20) as u32;
    let mut resource = Vec::new();
    resource.extend_from_slice(&((head_len + data.len()) as u32).to_le_bytes());
    resource.extend_from_slice(&12u16.to_le_bytes());
    resource.extend_from_slice(&2u16.to_le_bytes());
    resource.extend_from_slice(&8u32.to_le_bytes());
    resource.extend_from_slice(&1u32.to_le_bytes());
    resource.extend_from_slice(b"DATA");
    resource.extend_from_slice(&rel.to_le_bytes());
    resource.extend_from_slice(&(data.len() as u32).to_le_bytes());
    resource.extend_from_slice(&data);
    resource
}

fn make_synthetic_game(root: &std::path::Path) {
    let csgo = root.join("game").join("csgo");
    std::fs::create_dir_all(&csgo).unwrap();
    let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"32\" height=\"32\" viewBox=\"0 0 32 32\"><rect x=\"4\" y=\"8\" width=\"24\" height=\"16\" fill=\"#FFFFFF\"/></svg>";
    let data = build_vsvg_resource(svg);
    let offset = 0u32;
    let len = data.len() as u32;
    let mut tree = Vec::new();
    cstr(&mut tree, "vsvg_c");
    cstr(&mut tree, "panorama/images/icons/equipment");
    cstr(&mut tree, "ak47");
    tree.extend_from_slice(&0u32.to_le_bytes());
    tree.extend_from_slice(&0u16.to_le_bytes());
    tree.extend_from_slice(&0u16.to_le_bytes());
    tree.extend_from_slice(&offset.to_le_bytes());
    tree.extend_from_slice(&len.to_le_bytes());
    tree.extend_from_slice(&0xFFFFu16.to_le_bytes());
    cstr(&mut tree, "");
    tree.push(0);
    let mut dir = Vec::new();
    dir.extend_from_slice(&0x55AA1234u32.to_le_bytes());
    dir.extend_from_slice(&2u32.to_le_bytes());
    dir.extend_from_slice(&(tree.len() as u32).to_le_bytes());
    dir.extend_from_slice(&[0u8; 16]);
    dir.extend_from_slice(&tree);
    std::fs::write(csgo.join("pak01_dir.vpk"), &dir).unwrap();
    std::fs::write(csgo.join("pak01_000.vpk"), &data).unwrap();
    std::fs::write(
        csgo.join("steam.inf"),
        "ClientVersion=2000955\nPatchVersion=1.42.0.2\n",
    )
    .unwrap();
}

fn run_json(args: &[&str]) -> (Value, String) {
    let output = Command::new(bin())
        .args(args)
        .output()
        .expect("run gegenschlag-vision");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "args={args:?} stderr={stderr}");
    (serde_json::from_str(&stdout).expect("valid JSON"), stderr)
}

#[test]
fn icon_extract_and_cache_ensure_cli_end_to_end_with_icon_check() {
    let tmp = tempfile::tempdir().unwrap();
    make_synthetic_game(tmp.path());
    let game = tmp.path().join("game");
    let out_dir = tmp.path().join("out");
    let (value, _) = run_json(&[
        "icon-extract",
        "--game-dir",
        game.to_str().unwrap(),
        "--cache-dir",
        out_dir.to_str().unwrap(),
        "--compact",
    ]);
    assert_eq!(value["schemaVersion"], 1);
    assert_eq!(value["game"], "cs2-local-build-2000955");
    assert_eq!(value["templates"], 1);
    assert_eq!(value["failures"], 0);
    assert_eq!(value["skippedEmptyAssets"], 0);
    assert_eq!(value["classCounts"]["weapon"], 1);
    assert_eq!(value["shotgunRawIds"], serde_json::json!([]));
    assert!(value["cacheKey"]["sourceVpkHash"].as_str().unwrap().len() == 64);
    let manifest_path = out_dir.join("manifest.json");
    assert!(manifest_path.is_file());

    let (check, _) = run_json(&[
        "icon-check",
        "--manifest",
        manifest_path.to_str().unwrap(),
        "--compact",
    ]);
    assert_eq!(check["valid"], true);
    assert_eq!(check["templates"], 1);
    assert_eq!(check["weapons"], serde_json::json!(["ak47"]));

    let cache_root = tmp.path().join("cache");
    let (first, _) = run_json(&[
        "icon-cache-ensure",
        "--game-dir",
        game.to_str().unwrap(),
        "--cache-root",
        cache_root.to_str().unwrap(),
        "--compact",
    ]);
    assert_eq!(first["reused"], false);
    assert_eq!(first["manifest"]["templates"], 1);
    let cache_dir = first["cacheDir"].as_str().unwrap().to_string();
    assert!(std::path::Path::new(&cache_dir)
        .join("manifest.json")
        .is_file());
    assert!(cache_dir.contains("cs2-local-build-2000955"));

    let (second, _) = run_json(&[
        "icon-cache-ensure",
        "--game-dir",
        game.to_str().unwrap(),
        "--cache-root",
        cache_root.to_str().unwrap(),
        "--compact",
    ]);
    assert_eq!(second["reused"], true);
    assert_eq!(second["cacheDir"], cache_dir);
    assert_eq!(first["key"], second["key"]);

    let (forced, _) = run_json(&[
        "icon-cache-ensure",
        "--game-dir",
        game.to_str().unwrap(),
        "--cache-root",
        cache_root.to_str().unwrap(),
        "--force",
        "--compact",
    ]);
    assert_eq!(forced["reused"], false);
    assert_eq!(forced["cacheDir"], cache_dir);

    // Missing game dir is an error, not a panic.
    let bad = Command::new(bin())
        .args([
            "icon-extract",
            "--game-dir",
            tmp.path().join("missing").to_str().unwrap(),
            "--cache-dir",
            tmp.path().join("bad-out").to_str().unwrap(),
        ])
        .output()
        .expect("run");
    assert!(!bad.status.success());
}
