use crate::server::config::MediaProxy;
use crate::server::errors::{AppError, AppResult};
use crate::server::util::{Recorder, parse_segment_time, path_with_suffix};
use bilidown_core::downloader::util::ByteCounter;
use bilidown_danmaku::{DanmakuRecorder, RecorderConfig, RecorderHandle};
use error_stack::Report;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use tracing::warn;

pub mod ffmpeg;
pub mod mesio;

use crate::server::downloader::ffmpeg::FfmpegDownloader;
use crate::server::downloader::mesio::Mesio;

pub(crate) fn format_ffmpeg_headers(headers: &HashMap<String, String>) -> String {
    headers
        .iter()
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .collect()
}

pub(crate) fn push_ffmpeg_http_input_args(
    args: &mut Vec<String>,
    headers: &HashMap<String, String>,
    is_hls: bool,
) {
    if !headers.is_empty() {
        args.extend(["-headers".to_string(), format_ffmpeg_headers(headers)]);
    }
    args.extend(["-rw_timeout".to_string(), "20000000".to_string()]);
    if is_hls {
        args.extend(["-max_reload".to_string(), "1000".to_string()]);
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct DownloadConfig {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesio_media_proxy: Option<MediaProxy>,
    pub segment_time: Option<String>,
    pub file_size: Option<u64>,
    pub headers: HashMap<String, String>,
    pub recorder: Recorder,
    pub output_dir: PathBuf,
    pub suffix: String,
    #[serde(skip)]
    pub bytes_written: ByteCounter,
}

impl DownloadConfig {
    pub(crate) fn generate_output_filename(&self, suffix: &str) -> PathBuf {
        self.output_dir.join(path_with_suffix(
            &self
                .recorder
                .generate_filename_in(&self.output_dir, &[suffix]),
            suffix,
        ))
    }

    pub fn segment_duration(&self) -> Option<String> {
        self.segment_time.clone()
    }

    pub fn segment_time_limit(&self) -> Option<Duration> {
        let raw = self.segment_duration()?;
        match parse_segment_time(&raw) {
            Some(limit) if !limit.is_zero() => Some(limit),
            Some(_) => None,
            None => {
                warn!(
                    segment_time = raw,
                    "segment_time could not be parsed; recording without time split"
                );
                None
            }
        }
    }

    pub fn time_range_remaining(&self) -> Option<String> {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum DownloaderType {
    #[default]
    Mesio,
    #[serde(alias = "ffmpeg-external", alias = "ffmpeg-internal")]
    Ffmpeg,
}

pub enum DownloaderRuntime {
    Ffmpeg(FfmpegDownloader),
    Mesio(Mesio),
}

impl DownloaderRuntime {
    pub fn from_type(downloader_type: DownloaderType) -> Self {
        match downloader_type {
            DownloaderType::Ffmpeg => {
                Self::Ffmpeg(FfmpegDownloader::new(Vec::new(), downloader_type))
            }
            DownloaderType::Mesio => Self::Mesio(Mesio::new()),
        }
    }

    pub fn with_ffmpeg_args(mut self, args: Vec<String>) -> Self {
        match &mut self {
            Self::Ffmpeg(ffmpeg) => ffmpeg.extra_args = args,
            _ if !args.is_empty() => {
                warn!("room has ffmpeg args but selected downloader is not ffmpeg; ignoring args")
            }
            _ => {}
        }
        self
    }

    pub async fn download<'a>(
        &self,
        callback: Box<dyn FnMut(SegmentEvent) + Send + Sync + 'a>,
        download_config: DownloadConfig,
    ) -> AppResult<DownloadStatus> {
        match self {
            Self::Ffmpeg(d) => d.download(callback, download_config).await,
            Self::Mesio(d) => d.download(callback, download_config).await,
        }
    }

    pub async fn stop(&self) -> AppResult<()> {
        match self {
            Self::Ffmpeg(d) => d.stop().await,
            Self::Mesio(d) => d.stop().await,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SegmentInfo {
    pub prev_file_path: PathBuf,
    pub danmaku_file_path: Option<PathBuf>,
    pub next_file_path: Option<PathBuf>,
    pub segment_index: usize,
    pub duration_secs: Option<f64>,
    pub size_bytes: Option<u64>,
}

impl SegmentInfo {
    pub fn new(
        prev_file_path: PathBuf,
        danmaku_file_path: Option<PathBuf>,
        next_file_path: Option<PathBuf>,
        segment_index: usize,
    ) -> Self {
        Self {
            prev_file_path,
            danmaku_file_path,
            next_file_path,
            segment_index,
            duration_secs: None,
            size_bytes: None,
        }
    }

    pub fn with_stats(mut self, duration_secs: f64, size_bytes: u64) -> Self {
        self.duration_secs = Some(duration_secs);
        self.size_bytes = Some(size_bytes);
        self
    }
}

#[derive(Debug, Clone)]
pub enum SegmentEvent {
    Start { next_file_path: PathBuf },
    Segment(SegmentInfo),
}

#[derive(Debug, Clone, PartialEq)]
pub enum DownloadStatus {
    Downloading,
    SegmentCompleted,
    StreamEnded,
    Error(String),
}

#[async_trait::async_trait]
pub trait DanmakuClient {
    async fn download(&self) -> AppResult<()>;
    async fn stop(&self) -> AppResult<()>;
    fn rolling(&self, _file_name: &str) -> Result<bool, Box<dyn std::error::Error>> {
        Ok(false)
    }
}

const DANMAKU_ROLLING_TIMEOUT: Duration = Duration::from_secs(3);

pub struct RustDanmakuClient {
    config: RecorderConfig,
    rolling_timeout: Duration,
    handle: Mutex<Option<(RecorderHandle, tokio::runtime::Handle)>>,
}

impl RustDanmakuClient {
    pub fn new(config: RecorderConfig) -> Self {
        Self {
            config,
            rolling_timeout: DANMAKU_ROLLING_TIMEOUT,
            handle: Mutex::new(None),
        }
    }
}

#[async_trait::async_trait]
impl DanmakuClient for RustDanmakuClient {
    async fn download(&self) -> AppResult<()> {
        let mut handle = self
            .handle
            .lock()
            .map_err(|_| Report::new(AppError::custom("danmaku handle lock poisoned")))?;
        if handle.is_some() {
            return Ok(());
        }
        let recorder = DanmakuRecorder::new(self.config.clone())
            .map_err(|e| Report::new(AppError::custom(e.to_string())))?;
        let rt_handle = tokio::runtime::Handle::current();
        *handle = Some((recorder.start(), rt_handle));
        Ok(())
    }

    async fn stop(&self) -> AppResult<()> {
        let entry = self
            .handle
            .lock()
            .map_err(|_| Report::new(AppError::custom("danmaku handle lock poisoned")))?
            .take();
        if let Some((handle, _)) = entry {
            match tokio::time::timeout(self.rolling_timeout, handle.stop()).await {
                Ok(res) => res.map_err(|e| Report::new(AppError::custom(e.to_string())))?,
                Err(_) => {
                    warn!("waiting for danmaku recorder stop timed out; continuing shutdown");
                }
            }
        }
        Ok(())
    }

    fn rolling(&self, file_name: &str) -> Result<bool, Box<dyn std::error::Error>> {
        let entry = self
            .handle
            .lock()
            .map_err(|_| "danmaku handle lock poisoned")?
            .clone();
        let Some((handle, saved_rt)) = entry else {
            return Ok(false);
        };
        let target = PathBuf::from(file_name);
        let timeout = self.rolling_timeout;

        match tokio::runtime::Handle::try_current() {
            Ok(rt_handle)
                if rt_handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread =>
            {
                let rolling_fut = handle.enqueue_rolling(Some(target));
                let result = tokio::task::block_in_place(|| {
                    rt_handle.block_on(async { tokio::time::timeout(timeout, rolling_fut).await })
                });
                match result {
                    Ok(res) => res.map_err(Into::into),
                    Err(_) => {
                        warn!(
                            file_name,
                            "danmaku rolling timed out; skipping segment XML binding"
                        );
                        Ok(false)
                    }
                }
            }
            Ok(rt_handle) => {
                let rolling_fut = handle.enqueue_rolling(Some(target));
                rt_handle.spawn(async move {
                    let _ = tokio::time::timeout(timeout, rolling_fut).await;
                });
                Ok(false)
            }
            Err(_) => {
                let rolling_fut = handle.enqueue_rolling(Some(target));
                if saved_rt.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
                    match saved_rt.block_on(tokio::time::timeout(timeout, rolling_fut)) {
                        Ok(result) => result.map_err(Into::into),
                        Err(_) => {
                            warn!(file_name, "danmaku rolling timed out outside runtime");
                            Ok(false)
                        }
                    }
                } else {
                    saved_rt.spawn(async move {
                        let _ = tokio::time::timeout(timeout, rolling_fut).await;
                    });
                    Ok(false)
                }
            }
        }
    }
}

/// 解析 ffmpeg `-progress pipe:2` 的进度行，把累计写出字节的增量计进 ByteCounter。
#[derive(Debug, Default)]
pub struct SubprocessProgress {
    last_total: u64,
}

const FFMPEG_PROGRESS_KEYS: &[&str] = &[
    "frame",
    "fps",
    "bitrate",
    "total_size",
    "out_time_us",
    "out_time_ms",
    "out_time",
    "dup_frames",
    "drop_frames",
    "speed",
    "progress",
];

impl SubprocessProgress {
    pub fn advance_to(&mut self, total: u64, counter: &ByteCounter) {
        if total > self.last_total {
            counter.add(total - self.last_total);
        }
        self.last_total = total;
    }

    pub fn observe_ffmpeg(&mut self, line: &str, counter: &ByteCounter) -> bool {
        let Some((key, value)) = line.split_once('=') else {
            return false;
        };
        let key = key.trim();
        let is_progress_key = FFMPEG_PROGRESS_KEYS.contains(&key)
            || (key.starts_with("stream_") && key.ends_with("_q"));
        if !is_progress_key {
            return false;
        }
        if key == "total_size"
            && let Ok(total) = value.trim().parse::<u64>()
        {
            self.advance_to(total, counter);
        }
        true
    }
}
