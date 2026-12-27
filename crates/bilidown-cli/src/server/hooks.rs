use crate::server::models::HookStep;
use crate::server::process_tree::ProcessTreeGuard;
use crate::server::util::{escape_strftime, sanitize_component};
use chrono::{DateTime, Local};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tracing::{error, info, warn};

const DEFAULT_HOOK_TIMEOUT: Duration = Duration::from_secs(4 * 60 * 60);
const HOOK_TIMEOUT_ENV: &str = "BILIUP_HOOK_TIMEOUT_SECS";

#[derive(Debug, Clone)]
pub struct HookContext {
    pub streamer: String,
    pub title: String,
    pub url: String,
    pub start_time_ms: i64,
}

impl HookContext {
    pub fn json_payload(&self, files: &[PathBuf], end_time_ms: Option<i64>) -> Value {
        json!({
            "name": self.streamer,
            "url": self.url,
            "room_title": self.title,
            "start_time": self.start_time_ms / 1000,
            "end_time": end_time_ms.map(|ms| ms / 1000),
            "file_list": files
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>(),
        })
    }
}

fn configured_hook_timeout() -> Duration {
    std::env::var(HOOK_TIMEOUT_ENV)
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .map(Duration::from_secs)
        .unwrap_or(DEFAULT_HOOK_TIMEOUT)
}

/// 展开 `{streamer}/{title}/{url}` 与 strftime（基于分段/场次开始时间）。
pub fn expand_target_dir(template: &str, ctx: &HookContext) -> Result<PathBuf, String> {
    let template = template.trim();
    if template.is_empty() {
        return Err("hook target directory is empty".into());
    }
    let replaced = template
        .replace(
            "{streamer}",
            &escape_strftime(&sanitize_component(&ctx.streamer)),
        )
        .replace("{title}", &escape_strftime(&sanitize_component(&ctx.title)))
        .replace("{url}", &escape_strftime(&sanitize_component(&ctx.url)));
    let date = DateTime::from_timestamp_millis(ctx.start_time_ms)
        .map(|dt| dt.with_timezone(&Local))
        .unwrap_or_else(Local::now);
    Ok(PathBuf::from(date.format(&replaced).to_string()))
}

/// 为视频路径补充同目录同名 XML 与 ASS 侧车（存在才加，去重）。
pub fn with_sidecars(files: &[PathBuf]) -> Vec<PathBuf> {
    let mut output = Vec::new();
    for path in files {
        let mut push = |candidate: PathBuf| {
            if !output.contains(&candidate) {
                output.push(candidate);
            }
        };
        push(path.clone());
        for ext in ["xml", "ass"] {
            let sidecar = path.with_extension(ext);
            if sidecar.exists() {
                push(sidecar);
            }
        }
    }
    output
}

fn is_cross_device_error(error: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error() == Some(libc::EXDEV)
    }
    #[cfg(windows)]
    {
        error.raw_os_error() == Some(17)
    }
    #[cfg(not(any(unix, windows)))]
    {
        error.kind() == std::io::ErrorKind::Other
    }
}

async fn copy_file(src: &Path, dst: &Path) -> Result<(), String> {
    if src == dst {
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("create target dir {}: {e}", parent.display()))?;
    }
    tokio::fs::copy(src, dst)
        .await
        .map_err(|e| format!("copy {} -> {}: {e}", src.display(), dst.display()))?;
    Ok(())
}

async fn move_file(src: &Path, dst: &Path) -> Result<(), String> {
    if src == dst {
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("create target dir {}: {e}", parent.display()))?;
    }
    if dst.exists() {
        let _ = tokio::fs::remove_file(dst).await;
    }
    match tokio::fs::rename(src, dst).await {
        Ok(()) => Ok(()),
        Err(err) if is_cross_device_error(&err) => {
            tokio::fs::copy(src, dst)
                .await
                .map_err(|e| format!("copy {} -> {}: {e}", src.display(), dst.display()))?;
            tokio::fs::remove_file(src)
                .await
                .map_err(|e| format!("remove {}: {e}", src.display()))?;
            Ok(())
        }
        Err(err) => Err(format!(
            "move {} -> {}: {err}",
            src.display(),
            dst.display()
        )),
    }
}

async fn run_shell(stage: &str, command_line: &str, stdin_bytes: &[u8]) -> Result<(), String> {
    #[cfg(windows)]
    let mut command = {
        let mut command = bilidown_core::tools::command("cmd");
        command
            .args(["/D", "/S", "/C"])
            .raw_arg(format!("\"{command_line}\""));
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = bilidown_core::tools::command("sh");
        command.arg("-c").arg(command_line);
        command
    };

    ProcessTreeGuard::configure_command(&mut command);
    let mut tree = ProcessTreeGuard::new();
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("spawn hook command failed: {e}"))?;
    tree.attach(&child);

    let stdin_task = child.stdin.take().map(|mut stdin| {
        let payload = stdin_bytes.to_vec();
        tokio::spawn(async move {
            let _ = stdin.write_all(&payload).await;
            let _ = stdin.shutdown().await;
        })
    });
    let stdout = child.stdout.take();
    let stdout_task = stdout.map(|stdout| {
        let stage = stage.to_string();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                info!("[{stage}] {line}");
            }
        })
    });
    let stderr = child.stderr.take();
    let stderr_task = stderr.map(|stderr| {
        let stage = stage.to_string();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                warn!("[{stage}] {line}");
            }
        })
    });

    let timeout = configured_hook_timeout();
    let status = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(err)) => {
            tree.terminate();
            return Err(format!("hook command failed: {err}"));
        }
        Err(_) => {
            error!(
                timeout_secs = timeout.as_secs(),
                command = command_line,
                "hook command timed out"
            );
            tree.terminate();
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
            return Err(format!("hook command timed out after {timeout:?}"));
        }
    };
    tree.terminate();
    if let Some(task) = stdin_task {
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    }
    for task in [stdout_task, stderr_task].into_iter().flatten() {
        let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    }
    if !status.success() {
        return Err(format!("hook command failed with status: {status}"));
    }
    Ok(())
}

async fn remux_to_mp4(paths: &mut [PathBuf], target: &str) -> Result<(), String> {
    if !target.eq_ignore_ascii_case("mp4") {
        return Err(format!("remux only supports target=\"mp4\", got {target}"));
    }
    for path in paths.iter_mut() {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if ext == "mp4" || matches!(ext.as_str(), "xml" | "ass") {
            continue;
        }
        let output = path.with_extension("mp4");
        let temp = path.with_extension("remux-part.mp4");
        let _ = tokio::fs::remove_file(&temp).await;
        let mut cmd = crate::tools::ffmpeg_command();
        cmd.args(["-hide_banner", "-nostdin", "-loglevel", "warning", "-y"]);
        let is_ts = matches!(ext.as_str(), "ts" | "m2ts");
        if is_ts {
            cmd.args(["-fflags", "+genpts+igndts"]);
        }
        cmd.arg("-i").arg(&*path);
        cmd.args(["-c", "copy"]);
        if is_ts {
            cmd.args(["-bsf:a", "aac_adtstoasc"]);
        }
        cmd.args([
            "-movflags",
            "+faststart",
            "-avoid_negative_ts",
            "make_zero",
            "-f",
            "mp4",
        ]);
        cmd.arg(&temp);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let child = cmd
            .spawn()
            .map_err(|e| format!("spawn ffmpeg remux failed (is ffmpeg installed?): {e}"))?;
        let output_result =
            tokio::time::timeout(configured_hook_timeout(), child.wait_with_output())
                .await
                .map_err(|_| "ffmpeg remux timed out".to_string())?
                .map_err(|e| format!("ffmpeg remux failed: {e}"))?;
        if !output_result.status.success() {
            let _ = tokio::fs::remove_file(&temp).await;
            let stderr = String::from_utf8_lossy(&output_result.stderr);
            return Err(format!("ffmpeg remux failed: {}", stderr.trim()));
        }
        if output.exists() {
            tokio::fs::remove_file(&output)
                .await
                .map_err(|e| format!("remove existing {}: {e}", output.display()))?;
        }
        tokio::fs::rename(&temp, &output)
            .await
            .map_err(|e| format!("publish remuxed file {}: {e}", output.display()))?;
        info!(src = %path.display(), dst = %output.display(), "remux mp4 done");
        *path = output;
    }
    Ok(())
}

/// 执行某一阶段的钩子列表；单个步骤失败时记录日志并停止该阶段后续步骤，不终止录制。
pub async fn run_stage(
    stage: &str,
    hooks: Option<&[HookStep]>,
    ctx: &HookContext,
    files: &[PathBuf],
    json_payload: Option<Value>,
) {
    let Some(hooks) = hooks else { return };
    if hooks.is_empty() {
        return;
    }
    let mut working: Vec<PathBuf> = files.to_vec();
    for step in hooks {
        let result: Result<(), String> = match step {
            HookStep::Run {
                run,
                json: use_json,
            } => {
                let stdin = if let Some(payload) = &json_payload {
                    payload.to_string().into_bytes()
                } else if *use_json {
                    ctx.json_payload(&working, None).to_string().into_bytes()
                } else {
                    working
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join("\n")
                        .into_bytes()
                };
                run_shell(stage, run, &stdin).await
            }
            HookStep::Copy { copy } => match expand_target_dir(copy, ctx) {
                Ok(target_dir) => {
                    let all = with_sidecars(&working);
                    let mut outcome = Ok(());
                    for file in &all {
                        let Some(name) = file.file_name() else {
                            continue;
                        };
                        if let Err(err) = copy_file(file, &target_dir.join(name)).await {
                            outcome = Err(err);
                            break;
                        }
                    }
                    if outcome.is_ok() {
                        info!(target = %target_dir.display(), files = all.len(), "hook copy done");
                    }
                    outcome
                }
                Err(err) => Err(err),
            },
            HookStep::Move { mv } => match expand_target_dir(mv, ctx) {
                Ok(target_dir) => {
                    let all = with_sidecars(&working);
                    let mut outcome = Ok(());
                    for file in &all {
                        let Some(name) = file.file_name() else {
                            continue;
                        };
                        if let Err(err) = move_file(file, &target_dir.join(name)).await {
                            outcome = Err(err);
                            break;
                        }
                    }
                    if outcome.is_ok() {
                        info!(target = %target_dir.display(), files = all.len(), "hook move done");
                    }
                    outcome
                }
                Err(err) => Err(err),
            },
            HookStep::Remux { remux } => remux_to_mp4(&mut working, remux).await,
            HookStep::Remove(command) if command == "rm" => {
                let mut outcome = Ok(());
                for file in &working {
                    match tokio::fs::remove_file(file).await {
                        Ok(()) => info!(path = %file.display(), "hook rm done"),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => {
                            outcome = Err(format!("remove {}: {e}", file.display()));
                            break;
                        }
                    }
                }
                outcome
            }
            HookStep::Remove(other) => Err(format!("unknown hook command: {other}")),
        };
        if let Err(err) = result {
            error!(stage, error = %err, "hook step failed; continuing recording");
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> HookContext {
        HookContext {
            streamer: "50%主播".into(),
            title: "标题".into(),
            url: "https://live.bilibili.com/1".into(),
            start_time_ms: 1_700_000_000_000,
        }
    }

    #[test]
    fn expands_placeholders_and_strftime() {
        let path = expand_target_dir(
            "C:/archive/{streamer}/%Y-%m-%d/",
            &HookContext {
                start_time_ms: chrono::DateTime::parse_from_rfc3339("2024-03-05T10:00:00+08:00")
                    .unwrap()
                    .timestamp_millis(),
                ..ctx()
            },
        )
        .unwrap();
        let text = path.to_string_lossy().replace('\\', "/");
        assert!(text.ends_with("/50%主播/2024-03-05/"), "{text}");
    }

    #[test]
    fn sidecars_included_only_when_existing() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("a.flv");
        let xml = dir.path().join("a.xml");
        let ass = dir.path().join("a.ass");
        std::fs::write(&video, b"v").unwrap();
        std::fs::write(&xml, b"x").unwrap();
        std::fs::write(&ass, b"a").unwrap();
        let all = with_sidecars(&[video]);
        assert_eq!(all.len(), 3);
    }

    #[tokio::test]
    async fn run_script_receives_paths_and_json() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("marker.txt");
        #[cfg(windows)]
        let cmd = format!("more > \"{}\"", marker.display());
        #[cfg(not(windows))]
        let cmd = format!("cat > '{}'", marker.display());
        let file = dir.path().join("a.flv");
        run_stage(
            "test",
            Some(&[HookStep::Run {
                run: cmd,
                json: false,
            }]),
            &ctx(),
            &[file.clone()],
            None,
        )
        .await;
        let text = std::fs::read_to_string(&marker).unwrap();
        assert!(text.contains("a.flv"), "{text}");
    }

    #[tokio::test]
    async fn copy_carries_xml_and_ass_sidecars_into_dated_dir() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("sample.flv");
        std::fs::write(&video, b"video").unwrap();
        std::fs::write(dir.path().join("sample.xml"), b"<i/>").unwrap();
        std::fs::write(dir.path().join("sample.ass"), b"[Script Info]").unwrap();
        let target_template = format!("{}/{{streamer}}/%Y-%m-%d/", dir.path().display());
        let testing_ctx = HookContext {
            streamer: "tester".into(),
            title: "title".into(),
            url: "https://live.bilibili.com/1".into(),
            start_time_ms: chrono::DateTime::parse_from_rfc3339("2024-03-05T10:00:00+08:00")
                .unwrap()
                .timestamp_millis(),
        };
        run_stage(
            "segment_processor",
            Some(&[HookStep::Copy {
                copy: target_template,
            }]),
            &testing_ctx,
            &[video],
            None,
        )
        .await;
        let target_dir = dir.path().join("tester").join("2024-03-05");
        assert!(target_dir.join("sample.flv").exists());
        assert!(target_dir.join("sample.xml").exists());
        assert!(target_dir.join("sample.ass").exists());
    }

    #[tokio::test]
    async fn remux_then_copy_produces_mp4_with_sidecars() {
        if !crate::tools::ffmpeg_status().await.available {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("sample.flv");
        let status = crate::tools::ffmpeg_command()
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=size=32x32:duration=0.3",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "flv",
            ])
            .arg(&video)
            .status()
            .await
            .unwrap();
        if !status.success() {
            return;
        }
        std::fs::write(dir.path().join("sample.xml"), b"<i/>").unwrap();
        std::fs::write(dir.path().join("sample.ass"), b"[Script Info]").unwrap();
        let target_template = format!("{}/out/{{streamer}}/", dir.path().display());
        let testing_ctx = HookContext {
            streamer: "tester".into(),
            title: "title".into(),
            url: "https://live.bilibili.com/1".into(),
            start_time_ms: chrono::Utc::now().timestamp_millis(),
        };
        run_stage(
            "segment_processor",
            Some(&[
                HookStep::Remux {
                    remux: "mp4".into(),
                },
                HookStep::Copy {
                    copy: target_template,
                },
            ]),
            &testing_ctx,
            &[video],
            None,
        )
        .await;
        let target_dir = dir.path().join("out").join("tester");
        assert!(target_dir.join("sample.mp4").exists());
        assert!(target_dir.join("sample.xml").exists());
        assert!(target_dir.join("sample.ass").exists());
    }
}
