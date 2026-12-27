//! Local HLAE discovery/validation helpers.
//!
//! The recording sidecar never downloads or updates HLAE: the Electron dependency manager owns
//! installation and passes explicit paths in each recording request. These helpers only inspect
//! local folders (used by local status/validation paths).
use std::fs;
use std::path::{Path, PathBuf};

pub const VERSION_FILE: &str = "clipforge_version.txt";

pub fn own_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("gegenschlag").join("dependencies").join("hlae")
}

pub fn find_hlae(dir: &Path) -> Option<PathBuf> {
    for e in fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(f) = find_hlae(&p) {
                return Some(f);
            }
        } else if p
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("HLAE.exe"))
        {
            return Some(p);
        }
    }
    None
}

pub fn hook_present(dir: &Path) -> bool {
    dir.join("x64").join("AfxHookSource2.dll").is_file() || dir.join("AfxHookSource2.dll").is_file()
}

fn parse_changelog_version(xml: &str) -> Option<String> {
    let start = xml.find("<version>")? + "<version>".len();
    let end = xml[start..].find("</version>")? + start;
    let v = xml[start..end].trim();
    (!v.is_empty()).then(|| v.to_string())
}

/// Installed version: clipforge_version.txt first, then the version in HLAE's changelog.xml.
pub fn version(dir: &Path) -> Option<String> {
    if let Ok(s) = fs::read_to_string(dir.join(VERSION_FILE)) {
        let t = s.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    let xml = fs::read_to_string(dir.join("changelog.xml")).ok()?;
    parse_changelog_version(&xml)
}

/// Local HLAE resolution only: configured path, our legacy local folder, or usual install paths.
/// Never touches the network.
pub fn resolve_hlae(current: String) -> Result<String, String> {
    if !current.trim().is_empty() && Path::new(current.trim()).exists() {
        return Ok(current);
    }
    let mut cands = vec![
        own_dir().join("HLAE.exe"),
        PathBuf::from(r"C:\Program Files (x86)\HLAE\HLAE.exe"),
        PathBuf::from(r"C:\Program Files\HLAE\HLAE.exe"),
    ];
    for var in ["LOCALAPPDATA", "USERPROFILE"] {
        if let Ok(base) = std::env::var(var) {
            cands.push(PathBuf::from(&base).join("HLAE").join("HLAE.exe"));
            cands.push(
                PathBuf::from(&base)
                    .join("Desktop")
                    .join("HLAE")
                    .join("HLAE.exe"),
            );
            cands.push(
                PathBuf::from(&base)
                    .join("Downloads")
                    .join("HLAE")
                    .join("HLAE.exe"),
            );
        }
    }
    cands
        .into_iter()
        .find(|p| p.exists())
        .map(|p| p.to_string_lossy().into_owned())
        .ok_or_else(|| {
            "HLAE.exe not found locally (the Electron dependency manager installs HLAE; pass its path explicitly)"
                .to_string()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_changelog_version_and_sees_hook_layouts() {
        assert_eq!(
            parse_changelog_version("<changelog><version>2.193.2</version></changelog>").as_deref(),
            Some("2.193.2")
        );
        let root = std::env::temp_dir().join(format!("fl_hlae_local_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("nested").join("x64")).unwrap();
        fs::write(root.join("nested").join("HLAE.exe"), b"h").unwrap();
        fs::write(
            root.join("nested").join("x64").join("AfxHookSource2.dll"),
            b"d",
        )
        .unwrap();
        assert!(find_hlae(&root).is_some());
        assert!(hook_present(&root.join("nested")));
        let _ = fs::remove_dir_all(&root);
    }
}
