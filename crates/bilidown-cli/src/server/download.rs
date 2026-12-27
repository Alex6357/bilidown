use crate::server::config::Config;
use crate::server::danmaku_ass::generate_ass_from_xml;
use crate::server::db;
use crate::server::downloader::{
    DanmakuClient, DownloadConfig, DownloadStatus, DownloaderRuntime, RustDanmakuClient,
    SegmentEvent,
};
use crate::server::hooks::{HookContext, run_stage};
use crate::server::models::{LiveStreamer, StreamerInfo};
use crate::server::monitor::{DownloadManager, live_request};
use crate::server::recorder::{ClosedSegment, SessionRecorder, SessionTarget, now_ms};
use crate::server::util::{Recorder, danmaku_filename_template, template_in};
use bilidown_core::downloader::live::{LiveStatus, LiveStream};
use bilidown_core::downloader::util::ByteCounter;
use bilidown_danmaku::{PlatformContext, RecorderConfig};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::unbounded_channel;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

#[derive(Default)]
struct ReconnectWindow {
    started: Option<Instant>,
    previous_wait: Duration,
}

impl ReconnectWindow {
    fn next_wait(&mut self, now: Instant, delay: Duration) -> Option<Duration> {
        if now.duration_since(*self.started.get_or_insert(now)) >= delay {
            return None;
        }
        self.previous_wait = self
            .previous_wait
            .saturating_mul(2)
            .max(Duration::from_secs(2))
            .min(delay.max(Duration::from_secs(2)));
        Some(self.previous_wait)
    }
}

fn retry_delay(retry_count: u32, base_delay: Duration, max_delay: Duration) -> Duration {
    if retry_count == 0 {
        Duration::ZERO
    } else {
        (base_delay.saturating_mul(2_u32.saturating_pow(retry_count))).min(max_delay)
    }
}

fn build_danmaku_client(
    streamer: &LiveStreamer,
    stream: &LiveStream,
    output_dir: &Path,
    config: &Config,
) -> Option<Arc<dyn DanmakuClient + Send + Sync>> {
    let source = stream.danmaku.as_ref()?;
    let mut context = PlatformContext::new();
    if let Some(room_id) = &source.room_id {
        context = context.with_room_id(room_id.clone());
    }
    if let Some(cookie) = &source.cookie {
        context = context.with_cookie(cookie.clone());
    }
    let filename_prefix = streamer
        .filename_prefix
        .clone()
        .or_else(|| config.filename_prefix.clone());
    let output = template_in(
        output_dir,
        &danmaku_filename_template(filename_prefix.as_deref(), &streamer.remark),
    );
    let recorder_config = RecorderConfig::new(source.url.clone(), output)
        .with_context(context)
        .with_raw(source.raw)
        .with_detail(source.detail);
    Some(Arc::new(RustDanmakuClient::new(recorder_config)))
}

#[derive(Debug, Clone)]
struct SegmentJob {
    cfg: Config,
    streamer: LiveStreamer,
    title: String,
    url: String,
    video: PathBuf,
    xml: Option<PathBuf>,
    start_time_ms: i64,
}

async fn process_segment_job(job: SegmentJob) {
    if let Some(xml) = &job.xml
        && job.cfg.danmaku_ass.enabled
    {
        let ass = xml.with_extension("ass");
        match generate_ass_from_xml(xml, &ass, job.cfg.danmaku_ass.clone()).await {
            Ok(stats) => {
                info!(xml = %xml.display(), ass = %ass.display(), count = stats.danmaku_count, "ASS sidecar generated")
            }
            Err(err) => warn!(xml = %xml.display(), error = %err, "ASS sidecar generation failed"),
        }
    }
    let ctx = HookContext {
        streamer: job.streamer.remark.clone(),
        title: job.title,
        url: job.url,
        start_time_ms: job.start_time_ms,
    };
    run_stage(
        "segment_processor",
        job.streamer.segment_processor.as_deref(),
        &ctx,
        std::slice::from_ref(&job.video),
        None,
    )
    .await;
}

async fn wait_for_next_live(
    manager: &Arc<DownloadManager>,
    streamer: &LiveStreamer,
    cfg: &Config,
    cancel: &CancellationToken,
    max_delay: Duration,
) -> Option<LiveStream> {
    let mut window = ReconnectWindow::default();
    loop {
        if cancel.is_cancelled() {
            return None;
        }
        let wait = window.next_wait(Instant::now(), max_delay)?;
        info!(wait = ?wait, "stream ended, waiting before re-probe");
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = cancel.cancelled() => return None,
        }
        let request = live_request(&manager.client, streamer, cfg);
        let probe = tokio::select! {
            res = manager.plugin.check_stream(request) => res,
            _ = cancel.cancelled() => return None,
        };
        match probe {
            Ok(LiveStatus::Live { stream }) => return Some(*stream),
            Ok(LiveStatus::Offline) => {}
            Err(error) => {
                warn!(url = %streamer.url, error = %error, "re-probe after stream end failed")
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn run_download_workflow(
    manager: &Arc<DownloadManager>,
    streamer: LiveStreamer,
    cfg: Config,
    downloader: DownloaderRuntime,
    mut stream: LiveStream,
    session: db::OpenedSession,
    byte_counter: ByteCounter,
    cancel: CancellationToken,
) {
    let workflow_start_ms = now_ms();
    let output_dir = cfg.recording_root();
    let filename_prefix = streamer
        .filename_prefix
        .clone()
        .or_else(|| cfg.filename_prefix.clone());
    let recorder = SessionRecorder::spawn(
        manager.pool.clone(),
        SessionTarget {
            session_id: session.id,
            streamer_id: streamer.id.unwrap_or(0),
            bytes: Some(byte_counter.clone()),
        },
    );
    let recorder_handle = recorder.handle();

    if output_dir.is_dir() {
        let pre_ctx = HookContext {
            streamer: streamer.remark.clone(),
            title: stream.title.clone(),
            url: streamer.url.clone(),
            start_time_ms: workflow_start_ms,
        };
        run_stage(
            "preprocessor",
            streamer.preprocessor.as_deref(),
            &pre_ctx,
            &[],
            None,
        )
        .await;
    }

    let danmaku = build_danmaku_client(&streamer, &stream, &output_dir, &cfg).map(|client| {
        let client = client;
        (client, stream.danmaku.as_ref().map(|s| s.url.clone()))
    });
    let danmaku_client: Option<Arc<dyn DanmakuClient + Send + Sync>> =
        danmaku.as_ref().map(|(client, _)| Arc::clone(client));
    if let Some((client, url)) = &danmaku {
        info!(url = ?url, "starting danmaku client");
        if let Err(error) = client.download().await {
            error!(error = ?error, "danmaku client failed to start; recording video only");
        }
    }

    let threshold_bytes = cfg.filtering_threshold.saturating_mul(1_000_000);
    let parallel = cfg.segment_processor_parallel.unwrap_or(false);
    let (segment_tx, segment_worker) = if parallel {
        (None, None)
    } else {
        let (tx, mut rx) = unbounded_channel::<SegmentJob>();
        let worker: JoinHandle<()> = tokio::spawn(async move {
            while let Some(job) = rx.recv().await {
                process_segment_job(job).await;
            }
        });
        (Some(tx), Some(worker))
    };
    let parallel_handles: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));

    let max_retries = 3u32;
    let base_delay = Duration::from_secs(2);
    let max_delay = Duration::from_secs(cfg.delay.max(1));
    let mut retry_count = 0u32;

    let final_result: Result<DownloadStatus, String> = if !output_dir.is_dir() {
        error!(
            ?output_dir,
            "recording directory does not exist or is not accessible"
        );
        Err(format!(
            "recording directory unavailable: {}",
            output_dir.display()
        ))
    } else {
        loop {
            if cancel.is_cancelled() {
                break Ok(DownloadStatus::StreamEnded);
            }
            let suffix = streamer
                .format
                .as_deref()
                .map(|value| value.trim().trim_start_matches('.').to_ascii_lowercase())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| stream.suffix.clone());
            let download_config = DownloadConfig {
                url: stream.raw_stream_url.clone(),
                mesio_media_proxy: cfg.mesio_media_proxy.clone(),
                segment_time: cfg.segment_time.clone(),
                file_size: cfg.file_size,
                headers: stream.stream_headers.clone(),
                recorder: Recorder::new(
                    filename_prefix.clone(),
                    StreamerInfo::new(
                        streamer.remark.clone(),
                        streamer.url.clone(),
                        stream.title.clone(),
                        stream.date,
                    ),
                ),
                output_dir: output_dir.clone(),
                suffix,
                bytes_written: byte_counter.clone(),
            };
            recorder_handle.run_started();

            let attempt_segment_start = Arc::new(Mutex::new(None::<i64>));
            let callback_handle = recorder_handle.clone();
            let callback_danmaku = danmaku_client.clone();
            let callback_tx = segment_tx.clone();
            let callback_parallel = Arc::clone(&parallel_handles);
            let callback_cfg = cfg.clone();
            let callback_streamer = streamer.clone();
            let callback_title = stream.title.clone();
            let callback_url = streamer.url.clone();
            let callback_parallel_mode = parallel;
            let callback = Box::new(move |event: SegmentEvent| match event {
                SegmentEvent::Start { next_file_path } => {
                    *attempt_segment_start.lock().unwrap() = Some(now_ms());
                    callback_handle.opened(&next_file_path);
                }
                SegmentEvent::Segment(mut info) => {
                    let video = info.prev_file_path.clone();
                    let size = info
                        .size_bytes
                        .or_else(|| std::fs::metadata(&video).ok().map(|m| m.len()))
                        .unwrap_or(0);
                    let too_small = threshold_bytes > 0 && size < threshold_bytes;
                    if too_small {
                        let _ = std::fs::remove_file(&video);
                        let _ = std::fs::remove_file(video.with_extension("xml"));
                        let duration_ms = info
                            .duration_secs
                            .filter(|d| d.is_finite() && *d > 0.0)
                            .map(|d| (d * 1000.0).round() as u64);
                        callback_handle.closed(
                            &video,
                            ClosedSegment {
                                duration_ms,
                                bytes: Some(size),
                                danmaku_path: None,
                                discard: true,
                            },
                        );
                        *attempt_segment_start.lock().unwrap() = None;
                        info!(
                            path = %video.display(),
                            size,
                            threshold_bytes,
                            "segment smaller than filtering threshold; deleted"
                        );
                        return;
                    }

                    let mut xml_path = None;
                    if let Some(client) = &callback_danmaku {
                        let xml = video.with_extension("xml");
                        match client.rolling(&xml.display().to_string()) {
                            Ok(true) => {
                                info.danmaku_file_path = Some(xml.clone());
                                xml_path = Some(xml);
                            }
                            Ok(false) => {}
                            Err(error) => error!(error = %error, "danmaku rolling failed"),
                        }
                    }
                    let duration_ms = info
                        .duration_secs
                        .filter(|d| d.is_finite() && *d > 0.0)
                        .map(|d| (d * 1000.0).round() as u64);
                    callback_handle.closed(
                        &video,
                        ClosedSegment {
                            duration_ms,
                            bytes: info.size_bytes.or(Some(size)),
                            danmaku_path: xml_path.clone(),
                            discard: false,
                        },
                    );
                    let start_time_ms = attempt_segment_start
                        .lock()
                        .unwrap()
                        .take()
                        .unwrap_or_else(|| now_ms() - duration_ms.unwrap_or(0) as i64);
                    let job = SegmentJob {
                        cfg: callback_cfg.clone(),
                        streamer: callback_streamer.clone(),
                        title: callback_title.clone(),
                        url: callback_url.clone(),
                        video,
                        xml: xml_path,
                        start_time_ms,
                    };
                    if callback_parallel_mode {
                        let handle = tokio::spawn(process_segment_job(job));
                        callback_parallel.lock().unwrap().push(handle);
                    } else if let Some(tx) = &callback_tx {
                        let _ = tx.send(job);
                    }
                }
            });

            let download_fut = downloader.download(callback, download_config);
            tokio::pin!(download_fut);
            let attempt_result = tokio::select! {
                res = &mut download_fut => res,
                _ = cancel.cancelled() => {
                    let _ = downloader.stop().await;
                    download_fut.await
                }
            };
            let attempt_result = attempt_result.map_err(|e| e.current_context().to_string());
            if cancel.is_cancelled() {
                break attempt_result;
            }
            match attempt_result {
                Ok(DownloadStatus::SegmentCompleted) => {
                    let request = live_request(&manager.client, &streamer, &cfg);
                    let probe = tokio::select! {
                        res = manager.plugin.check_stream(request) => res,
                        _ = cancel.cancelled() => break Ok(DownloadStatus::StreamEnded),
                    };
                    match probe {
                        Ok(LiveStatus::Live { stream: new_stream }) => {
                            stream = *new_stream;
                            retry_count = 0;
                            continue;
                        }
                        Ok(LiveStatus::Offline) => break Ok(DownloadStatus::StreamEnded),
                        Err(error) => {
                            warn!(url = %streamer.url, error = %error, "probe after segment completed failed");
                            break Ok(DownloadStatus::StreamEnded);
                        }
                    }
                }
                Ok(DownloadStatus::StreamEnded) => {
                    match wait_for_next_live(manager, &streamer, &cfg, &cancel, max_delay).await {
                        Some(new_stream) => {
                            stream = new_stream;
                            retry_count = 0;
                            continue;
                        }
                        None => break Ok(DownloadStatus::StreamEnded),
                    }
                }
                Ok(DownloadStatus::Error(message)) => {
                    warn!(error = %message, "download attempt returned error");
                    if retry_count >= max_retries {
                        break Err(message);
                    }
                    retry_count += 1;
                    let delay = retry_delay(retry_count, base_delay, max_delay);
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {}
                        _ = cancel.cancelled() => break Err(message),
                    }
                    let request = live_request(&manager.client, &streamer, &cfg);
                    let probe = tokio::select! {
                        res = manager.plugin.check_stream(request) => res,
                        _ = cancel.cancelled() => break Err(message),
                    };
                    match probe {
                        Ok(LiveStatus::Live { stream: new_stream }) => {
                            stream = *new_stream;
                            continue;
                        }
                        _ => break Err(message),
                    }
                }
                Ok(DownloadStatus::Downloading) => break Ok(DownloadStatus::StreamEnded),
                Err(message) => {
                    warn!(error = %message, "download attempt failed");
                    if retry_count >= max_retries {
                        break Err(message);
                    }
                    retry_count += 1;
                    let delay = retry_delay(retry_count, base_delay, max_delay);
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {}
                        _ = cancel.cancelled() => break Err(message),
                    }
                    let request = live_request(&manager.client, &streamer, &cfg);
                    let probe = tokio::select! {
                        res = manager.plugin.check_stream(request) => res,
                        _ = cancel.cancelled() => break Err(message),
                    };
                    match probe {
                        Ok(LiveStatus::Live { stream: new_stream }) => {
                            stream = *new_stream;
                            continue;
                        }
                        _ => break Err(message),
                    }
                }
            }
        }
    };

    if let Some(client) = &danmaku_client
        && let Err(error) = client.stop().await
    {
        error!(error = ?error, "failed to stop danmaku client");
    }

    drop(segment_tx);
    if let Some(worker) = segment_worker {
        let _ = tokio::time::timeout(Duration::from_secs(120), worker).await;
    }
    let handles: Vec<JoinHandle<()>> = parallel_handles.lock().unwrap().drain(..).collect();
    if !handles.is_empty() {
        let _ = tokio::time::timeout(Duration::from_secs(120), async {
            for handle in handles {
                let _ = handle.await;
            }
        })
        .await;
    }

    if tokio::time::timeout(Duration::from_secs(30), recorder.finish())
        .await
        .is_err()
    {
        warn!(
            session = session.id,
            "session recorder finish timed out; continuing in background"
        );
    }

    let session_row = db::session(&manager.pool, session.id).await.ok().flatten();
    let started_at_ms = session_row
        .as_ref()
        .and_then(|row| row.started_at)
        .unwrap_or(workflow_start_ms);
    let ended_at_ms = session_row
        .as_ref()
        .and_then(|row| row.ended_at)
        .unwrap_or_else(now_ms);
    let files: Vec<PathBuf> = db::session_segments(&manager.pool, session.id)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|segment| {
            segment.state == crate::server::models::SegmentState::Finished
                && Path::new(&segment.path).exists()
        })
        .map(|segment| PathBuf::from(segment.path))
        .collect();

    let session_ctx = HookContext {
        streamer: streamer.remark.clone(),
        title: stream.title.clone(),
        url: streamer.url.clone(),
        start_time_ms: started_at_ms,
    };
    let payload = session_ctx.json_payload(&files, Some(ended_at_ms));
    run_stage(
        "downloaded_processor",
        streamer.downloaded_processor.as_deref(),
        &session_ctx,
        &files,
        Some(payload),
    )
    .await;
    run_stage(
        "postprocessor",
        streamer.postprocessor.as_deref(),
        &session_ctx,
        &files,
        None,
    )
    .await;

    match final_result {
        Ok(status) => info!(
            url = %streamer.url,
            session = session.id,
            files = files.len(),
            ?status,
            "download workflow finished"
        ),
        Err(error) => error!(
            url = %streamer.url,
            session = session.id,
            error = %error,
            "download workflow failed"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_window_expands_and_stops_after_delay() {
        let start = Instant::now();
        let mut window = ReconnectWindow::default();
        let delay = Duration::from_secs(5);
        assert_eq!(window.next_wait(start, delay), Some(Duration::from_secs(2)));
        assert_eq!(
            window.next_wait(start + Duration::from_secs(1), delay),
            Some(Duration::from_secs(4))
        );
        assert_eq!(
            window.next_wait(start + Duration::from_secs(2), delay),
            Some(Duration::from_secs(5))
        );
        assert_eq!(
            window.next_wait(start + Duration::from_secs(5), delay),
            None
        );
    }

    #[test]
    fn retry_delay_is_zero_before_first_retry() {
        assert_eq!(
            retry_delay(0, Duration::from_secs(2), Duration::from_secs(300)),
            Duration::ZERO
        );
        assert_eq!(
            retry_delay(1, Duration::from_secs(2), Duration::from_secs(300)),
            Duration::from_secs(4)
        );
    }
}
