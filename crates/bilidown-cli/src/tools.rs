use serde::Serialize;
use std::path::PathBuf;
use std::sync::RwLock;
use std::time::Duration;

static CONFIGURED_FFMPEG: RwLock<Option<PathBuf>> = RwLock::new(None);

pub fn set_configured_ffmpeg(path: Option<&str>) {
    let path = path
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    *CONFIGURED_FFMPEG.write().unwrap() = path;
}

pub fn ffmpeg_program() -> PathBuf {
    CONFIGURED_FFMPEG
        .read()
        .unwrap()
        .clone()
        .unwrap_or_else(|| PathBuf::from("ffmpeg"))
}

pub fn ffmpeg_command() -> tokio::process::Command {
    bilidown_core::tools::command(ffmpeg_program())
}

#[derive(Debug, Clone, Serialize)]
pub struct FfmpegStatus {
    pub available: bool,
    pub path: String,
}

pub async fn ffmpeg_status() -> FfmpegStatus {
    let program = ffmpeg_program();
    let path = program.display().to_string();
    let mut command = ffmpeg_command();
    command.arg("-version");
    let available = match tokio::time::timeout(Duration::from_secs(5), command.output()).await {
        Ok(Ok(output)) => output.status.success(),
        _ => false,
    };
    FfmpegStatus { available, path }
}
