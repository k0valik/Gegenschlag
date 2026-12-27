use std::process::{Command, ExitStatus, Stdio};

/// Runs a child with every inherited standard handle detached from the sidecar's protocol stdout.
/// `.output()` calls capture stdout/stderr through pipes and do not need this helper.
pub(crate) fn quiet_status(cmd: &mut Command) -> std::io::Result<ExitStatus> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.status()
}

// Rendering: HLAE + CS2 record the clips, ffmpeg builds the video.
pub mod crash;
pub mod ffmpeg;
pub mod hlae;
pub mod host;
pub mod overlay;
pub mod pov;
pub mod preflight;
pub mod render;
pub mod toast;

/// Resources of the installed app sit next to the exe (parser, pov); without them we use the
/// source tree helper scripts. Local-only: no network access.
pub fn init_resources() {
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.to_path_buf()))
    else {
        return;
    };
    if dir.join("parser").exists() {
        render::set_parser_dir(dir.join("parser"));
    }
    if dir.join("pov").exists() {
        pov::set_pov_dir(dir.join("pov"));
    }
}
