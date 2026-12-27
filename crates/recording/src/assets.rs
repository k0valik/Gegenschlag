//! Local-only asset status (`assets.status`).
//!
//! The sidecar no longer downloads, verifies or updates external runtime assets: Electron's central
//! dependency manager owns manifest/download/install and passes explicit paths in `record.start`.
//! What remains here is local status/inspection for the experimental POV hook and caller-supplied
//! local HLAE/FFmpeg paths. No network code or update methods exist in this module.
use fraglight_engine::rec::{ffmpeg, hlae, pov};
use serde_json::{Value, json};
use std::path::Path;

use crate::protocol;

fn opt_string(params: &Value, key: &str) -> Result<Option<String>, String> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
        }
        Some(_) => Err(format!("{key} must be a string")),
    }
}

pub fn status(req: &protocol::Request) -> crate::Outcome {
    let assets_dir = match opt_string(&req.params, "assetsDir") {
        Ok(v) => v,
        Err(e) => {
            return crate::Outcome::response(protocol::err(&req.id, "invalid_request", &e));
        }
    };
    let hlae_dir = match opt_string(&req.params, "hlaeDir") {
        Ok(v) => v,
        Err(e) => {
            return crate::Outcome::response(protocol::err(&req.id, "invalid_request", &e));
        }
    };
    let ffmpeg_path = match opt_string(&req.params, "ffmpegPath") {
        Ok(v) => v,
        Err(e) => {
            return crate::Outcome::response(protocol::err(&req.id, "invalid_request", &e));
        }
    };

    crate::prep::configure_pov_dir();
    let mut out = serde_json::Map::new();
    if let Some(dir) = assets_dir {
        out.insert("assetsDir".into(), json!(dir));
    }
    if let Some(dir) = hlae_dir {
        let path = Path::new(&dir);
        let exe = hlae::find_hlae(path);
        let base = exe.as_deref().and_then(Path::parent).unwrap_or(path);
        let installed = exe.is_some();
        let usable = installed && (hlae::hook_present(base) || hlae::hook_present(path));
        let version = hlae::version(base);
        let exe_path = exe.as_ref().map(|p| p.to_string_lossy().into_owned());
        out.insert(
            "hlae".into(),
            json!({
                "dir": dir,
                "path": exe_path,
                "installed": installed,
                "usable": usable,
                "version": version,
                "source": "supplied",
            }),
        );
    }
    if let Some(path) = ffmpeg_path {
        let p = Path::new(&path);
        let installed = p.is_file();
        out.insert(
            "ffmpeg".into(),
            json!({
                "path": path,
                "installed": installed,
                "usable": installed && ffmpeg::works(p),
                "source": "supplied",
            }),
        );
    }
    out.insert(
        "pov".into(),
        serde_json::to_value(pov::status()).unwrap_or(Value::Null),
    );
    match serde_json::to_value(Value::Object(out)) {
        Ok(value) => crate::Outcome::response(protocol::ok(&req.id, value)),
        Err(e) => crate::Outcome::response(protocol::err(
            &req.id,
            "assets_failed",
            &format!("cannot serialize assets status: {e}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dispatch(method: &str, params: Value) -> Value {
        let state = crate::AppState::new();
        let out = crate::dispatch(
            &state,
            protocol::Request {
                id: json!(1),
                method: method.into(),
                params,
            },
        );
        assert!(out.open_gate.is_none());
        out.response.unwrap()
    }

    #[test]
    fn status_is_local_only_and_reports_supplied_paths() {
        let root = std::env::temp_dir().join(format!(
            "fraglight_engine_assets_status_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let hlae_dir = root.join("hlae");
        std::fs::create_dir_all(hlae_dir.join("x64")).unwrap();
        std::fs::write(hlae_dir.join("HLAE.exe"), b"hlae").unwrap();
        std::fs::write(hlae_dir.join("x64").join("AfxHookSource2.dll"), b"hook").unwrap();
        let ffmpeg_path = root.join("ffmpeg.exe");
        std::fs::write(&ffmpeg_path, b"not an exe").unwrap();

        let resp = dispatch(
            "assets.status",
            json!({
                "hlaeDir": hlae_dir.to_string_lossy(),
                "ffmpegPath": ffmpeg_path.to_string_lossy(),
            }),
        );
        assert_eq!(resp["ok"], true);
        let result = &resp["result"];
        assert_eq!(result["hlae"]["installed"], true);
        assert_eq!(result["hlae"]["usable"], true);
        assert_eq!(result["hlae"]["source"], "supplied");
        assert_eq!(result["ffmpeg"]["installed"], true);
        assert_eq!(result["ffmpeg"]["usable"], false);
        assert!(result["pov"].is_object());

        let resp = dispatch("assets.status", json!({"hlaeDir": 5}));
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "invalid_request");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn download_and_update_methods_are_retired() {
        let check = dispatch("assets.check", json!({"asset": "hlae"}));
        assert_eq!(check["ok"], false);
        assert_eq!(check["error"]["code"], "unknown_method");
        let update = dispatch("assets.update", json!({"asset": "hlae"}));
        assert_eq!(update["ok"], false);
        assert_eq!(update["error"]["code"], "unknown_method");
    }
}
