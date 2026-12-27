use crate::server::config::{Config, apply_override};
use crate::server::db::{self, ConnectionPool};
use crate::server::download::run_download_workflow;
use crate::server::downloader::DownloaderRuntime;
use crate::server::models::{LiveStreamer, StreamerInfo};
use crate::server::recorder::now_ms;
use crate::server::slots::Slots;
use bilidown_core::downloader::live::{
    Bilibili, BilibiliOptions, LiveCredentials, LiveOptions, LivePlugin, LiveRequest, LiveStatus,
    LiveStream,
};
use bilidown_core::downloader::util::ByteCounter;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum WorkerStatus {
    Idle,
    Pending,
    Working,
    Pause,
}

impl WorkerStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Pending => "Pending",
            Self::Working => "Working",
            Self::Pause => "Pause",
        }
    }
}

#[derive(Debug)]
pub struct RateMeter {
    counter: ByteCounter,
    samples: Mutex<VecDeque<(Instant, u64)>>,
}

impl RateMeter {
    pub fn new() -> Self {
        Self {
            counter: ByteCounter::new(),
            samples: Mutex::new(VecDeque::with_capacity(16)),
        }
    }

    pub fn counter(&self) -> ByteCounter {
        self.counter.clone()
    }

    pub fn sample(&self) {
        let mut samples = self.samples.lock().unwrap();
        let now = Instant::now();
        let total = self.counter.total();
        samples.push_back((now, total));
        while samples.len() > 12 {
            samples.pop_front();
        }
    }

    pub fn rate(&self) -> Option<u64> {
        let samples = self.samples.lock().unwrap();
        let &(newest_at, newest) = samples.back()?;
        if newest_at.elapsed() > Duration::from_secs(4) {
            return None;
        }
        let &(oldest_at, oldest) = samples.front()?;
        let elapsed = newest_at.duration_since(oldest_at);
        if elapsed < Duration::from_millis(500) {
            return None;
        }
        Some((newest.saturating_sub(oldest) as f64 / elapsed.as_secs_f64()).round() as u64)
    }
}

impl Default for RateMeter {
    fn default() -> Self {
        Self::new()
    }
}

struct Sampler(JoinHandle<()>);

impl Sampler {
    fn spawn(meter: Arc<RateMeter>) -> Self {
        Self(tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                meter.sample();
            }
        }))
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Debug)]
pub struct RoomState {
    pub status: WorkerStatus,
    pub session_id: Option<i64>,
    pub live_title: Option<String>,
    pub meter: Option<Arc<RateMeter>>,
}

impl Default for RoomState {
    fn default() -> Self {
        Self {
            status: WorkerStatus::Idle,
            session_id: None,
            live_title: None,
            meter: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RoomView {
    #[serde(flatten)]
    pub streamer: LiveStreamer,
    pub status: String,
    pub live_bytes_per_sec: Option<u64>,
    pub session_id: Option<i64>,
    pub live_title: Option<String>,
}

struct RoomRuntime {
    streamer: LiveStreamer,
    state: Arc<Mutex<RoomState>>,
    paused: Arc<AtomicBool>,
    wake: Arc<Notify>,
    cancel: CancellationToken,
    active_cancel: Arc<Mutex<Option<CancellationToken>>>,
    task: JoinHandle<()>,
}

pub struct DownloadManager {
    pub(crate) pool: ConnectionPool,
    pub(crate) config: Arc<RwLock<Config>>,
    pub(crate) client: reqwest::Client,
    pub(crate) plugin: Arc<dyn LivePlugin + Send + Sync>,
    pub(crate) download_slots: Arc<Slots>,
    rooms: Mutex<HashMap<i64, RoomRuntime>>,
}

impl DownloadManager {
    pub fn new(pool: ConnectionPool, config: Arc<RwLock<Config>>, pool1_size: u32) -> Arc<Self> {
        let plugin: Arc<dyn LivePlugin + Send + Sync> = Arc::new(Bilibili::new());
        let client = bilidown_core::http_client();
        Arc::new(Self {
            pool,
            config,
            client,
            plugin,
            download_slots: Arc::new(Slots::new(pool1_size.max(1) as usize)),
            rooms: Mutex::new(HashMap::new()),
        })
    }

    pub fn plugin_matches(&self, url: &str) -> bool {
        self.plugin.matches(url)
    }

    pub fn resize_pool(&self, pool1_size: u32) {
        self.download_slots.resize(pool1_size.max(1) as usize);
    }

    pub async fn add_room(self: &Arc<Self>, streamer: LiveStreamer) -> Option<()> {
        let id = streamer.id?;
        if !self.plugin.matches(&streamer.url) {
            return None;
        }
        self.del_room(id).await;
        let paused = streamer.recording_paused;
        let state = Arc::new(Mutex::new(RoomState {
            status: if paused {
                WorkerStatus::Pause
            } else {
                WorkerStatus::Idle
            },
            ..Default::default()
        }));
        let paused_flag = Arc::new(AtomicBool::new(paused));
        let wake = Arc::new(Notify::new());
        let cancel = CancellationToken::new();
        let active_cancel = Arc::new(Mutex::new(None));
        let manager = Arc::clone(self);
        let room_streamer = streamer.clone();
        let task_state = Arc::clone(&state);
        let task_paused = Arc::clone(&paused_flag);
        let task_wake = Arc::clone(&wake);
        let task_cancel = cancel.clone();
        let task_active = Arc::clone(&active_cancel);
        let task = tokio::spawn(async move {
            room_loop(
                manager,
                room_streamer,
                task_state,
                task_paused,
                task_wake,
                task_cancel,
                task_active,
            )
            .await;
        });
        let effective_paused = paused;
        let mut runtime = RoomRuntime {
            streamer,
            state,
            paused: paused_flag,
            wake,
            cancel,
            active_cancel,
            task,
        };
        runtime.streamer.recording_paused = effective_paused;
        self.rooms.lock().unwrap().insert(id, runtime);
        Some(())
    }

    pub async fn del_room(&self, id: i64) {
        let runtime = self.rooms.lock().unwrap().remove(&id);
        let Some(runtime) = runtime else {
            return;
        };
        runtime.cancel.cancel();
        if let Some(active) = runtime.active_cancel.lock().unwrap().take() {
            active.cancel();
        }
        let mut task = runtime.task;
        if tokio::time::timeout(Duration::from_secs(8), &mut task)
            .await
            .is_err()
        {
            warn!(streamer_id = id, "room task did not stop in time; aborting");
            task.abort();
        }
    }

    pub fn set_paused(&self, id: i64, paused: bool) {
        let rooms = self.rooms.lock().unwrap();
        let Some(room) = rooms.get(&id) else {
            return;
        };
        room.paused.store(paused, Ordering::SeqCst);
        if paused {
            let mut state = room.state.lock().unwrap();
            state.status = WorkerStatus::Pause;
            drop(state);
            if let Some(active) = room.active_cancel.lock().unwrap().as_ref() {
                active.cancel();
            }
        } else if let Ok(mut state) = room.state.lock()
            && state.status == WorkerStatus::Pause
        {
            state.status = WorkerStatus::Idle;
        }
        room.wake.notify_waiters();
    }

    pub fn rooms_views(&self, streamers: Vec<LiveStreamer>) -> Vec<RoomView> {
        let rooms = self.rooms.lock().unwrap();
        streamers
            .into_iter()
            .map(|streamer| {
                let runtime = streamer.id.and_then(|id| rooms.get(&id));
                match runtime {
                    Some(room) => room_view(&streamer, Some(&room.state.lock().unwrap())),
                    None => room_view(&streamer, None),
                }
            })
            .collect()
    }

    pub fn room_view(&self, streamer: LiveStreamer) -> RoomView {
        let rooms = self.rooms.lock().unwrap();
        let runtime = streamer.id.and_then(|id| rooms.get(&id));
        let state = runtime.map(|r| r.state.lock().unwrap());
        room_view(&streamer, state.as_deref())
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        let rooms = self.rooms.lock().unwrap();
        let total = rooms.len();
        let mut recording = 0;
        let mut pending = 0;
        for room in rooms.values() {
            if let Ok(state) = room.state.lock() {
                match state.status {
                    WorkerStatus::Working => recording += 1,
                    WorkerStatus::Pending => pending += 1,
                    _ => {}
                }
            }
        }
        (total, recording, pending)
    }

    pub async fn stop_all(&self) {
        let ids: Vec<i64> = self.rooms.lock().unwrap().keys().copied().collect();
        for id in ids {
            self.del_room(id).await;
        }
    }
}

fn room_view(streamer: &LiveStreamer, state: Option<&RoomState>) -> RoomView {
    let status = state.map(|s| s.status).unwrap_or_else(|| {
        if streamer.recording_paused {
            WorkerStatus::Pause
        } else {
            WorkerStatus::Idle
        }
    });
    RoomView {
        streamer: streamer.clone(),
        status: status.as_str().to_string(),
        live_bytes_per_sec: state.and_then(|s| s.meter.as_ref().and_then(|m| m.rate())),
        session_id: state.and_then(|s| s.session_id),
        live_title: state.and_then(|s| s.live_title.clone()),
    }
}

pub fn live_options(config: &Config) -> LiveOptions {
    LiveOptions {
        bilibili: BilibiliOptions {
            qn: config.bili_qn.unwrap_or(25000),
            protocol: config
                .bili_protocol
                .clone()
                .unwrap_or_else(|| "stream".to_string()),
            cdn: config.bili_cdn.clone().unwrap_or_default(),
            cdn_fallback: config.bili_cdn_fallback.unwrap_or(false),
            force_source: config.bili_force_source.unwrap_or(false),
            replace_cn01: config.bili_replace_cn01.clone().unwrap_or_default(),
            hls_transcode_timeout: config.bili_hls_transcode_timeout.unwrap_or(60),
            anonymous_origin: config.bili_anonymous_origin.unwrap_or(false),
            live_api: config.bili_liveapi.clone(),
            fallback_api: config.bili_fallback_api.clone(),
            danmaku: config.bilibili_danmaku.unwrap_or(false),
            danmaku_raw: config.bilibili_danmaku_raw.unwrap_or(false),
            danmaku_detail: config.bilibili_danmaku_detail.unwrap_or(false),
        },
    }
}

pub fn live_credentials(config: &Config) -> LiveCredentials {
    let user = config.user.as_ref();
    let cookie = user
        .and_then(|u| u.bili_cookie.clone())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let mut cookie_file = user.and_then(|u| u.bili_cookie_file.clone());
    if cookie_file.is_none() && cookie.is_none() {
        let default = PathBuf::from("cookies.json");
        if default.is_file() {
            cookie_file = Some(default);
        }
    }
    LiveCredentials {
        bilibili_cookie: cookie,
        bilibili_cookie_file: cookie_file,
    }
}

pub(crate) fn live_request(
    client: &reqwest::Client,
    streamer: &LiveStreamer,
    config: &Config,
) -> LiveRequest {
    LiveRequest {
        client: client.clone(),
        url: streamer.url.clone(),
        name: streamer.remark.clone(),
        options: live_options(config),
        credentials: live_credentials(config),
    }
}

fn ffmpeg_args(opt_args: Option<&serde_json::Value>) -> Vec<String> {
    opt_args
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn downloader_runtime_for(
    config: &Config,
    streamer: &LiveStreamer,
    stream: &LiveStream,
) -> DownloaderRuntime {
    let format = streamer
        .format
        .as_deref()
        .map(|f| f.trim().trim_start_matches('.').to_ascii_lowercase());
    let wants_mp4 = format.as_deref() == Some("mp4");
    let downloader_type = match config.downloader {
        Some(downloader) => downloader,
        None if wants_mp4 => crate::server::downloader::DownloaderType::Ffmpeg,
        None => crate::server::downloader::DownloaderType::Mesio,
    };
    let _ = stream;
    DownloaderRuntime::from_type(downloader_type)
        .with_ffmpeg_args(ffmpeg_args(streamer.opt_args.as_ref()))
}

fn set_status(state: &Arc<Mutex<RoomState>>, status: WorkerStatus) {
    if let Ok(mut state) = state.lock() {
        state.status = status;
    }
}

async fn sleep_or_cancel(duration: Duration, cancel: &CancellationToken) {
    tokio::select! {
        _ = tokio::time::sleep(duration) => {}
        _ = cancel.cancelled() => {}
    }
}

async fn room_loop(
    manager: Arc<DownloadManager>,
    streamer: LiveStreamer,
    state: Arc<Mutex<RoomState>>,
    paused: Arc<AtomicBool>,
    wake: Arc<Notify>,
    cancel: CancellationToken,
    active_cancel: Arc<Mutex<Option<CancellationToken>>>,
) {
    loop {
        if cancel.is_cancelled() {
            break;
        }
        if paused.load(Ordering::SeqCst) {
            set_status(&state, WorkerStatus::Pause);
            tokio::select! {
                _ = wake.notified() => continue,
                _ = cancel.cancelled() => break,
            }
        }

        set_status(&state, WorkerStatus::Pending);
        let global = manager.config.read().unwrap().clone();
        let cfg = apply_override(&global, streamer.override_cfg.as_ref());
        let interval = Duration::from_secs(cfg.checker_sleep.max(1));
        let request = live_request(&manager.client, &streamer, &cfg);

        let probe = tokio::select! {
            res = manager.plugin.check_stream(request) => res,
            _ = cancel.cancelled() => break,
        };

        if cancel.is_cancelled() {
            break;
        }
        if paused.load(Ordering::SeqCst) {
            set_status(&state, WorkerStatus::Pause);
            continue;
        }

        match probe {
            Ok(LiveStatus::Live { stream }) => {
                let slot = tokio::select! {
                    slot = manager.download_slots.acquire() => slot,
                    _ = cancel.cancelled() => break,
                };
                if paused.load(Ordering::SeqCst) || cancel.is_cancelled() {
                    drop(slot);
                    continue;
                }
                let stream = *stream;
                let info = StreamerInfo::new(
                    streamer.remark.clone(),
                    streamer.url.clone(),
                    stream.title.clone(),
                    stream.date,
                );
                let merge_window_ms = i64::try_from(cfg.live_merge_minutes.saturating_mul(60_000))
                    .unwrap_or(i64::MAX);
                let session = match db::open_session(
                    &manager.pool,
                    streamer.id.unwrap_or(0),
                    &info,
                    now_ms(),
                    merge_window_ms,
                )
                .await
                {
                    Ok(session) => session,
                    Err(e) => {
                        drop(slot);
                        error!(error = %e, "failed to open recording session");
                        sleep_or_cancel(interval, &cancel).await;
                        continue;
                    }
                };
                if cancel.is_cancelled() || paused.load(Ordering::SeqCst) {
                    if !session.resumed {
                        let _ = db::close_session(&manager.pool, session.id, now_ms()).await;
                    }
                    drop(slot);
                    continue;
                }

                let meter = Arc::new(RateMeter::new());
                let _sampler = Sampler::spawn(Arc::clone(&meter));
                {
                    let mut s = state.lock().unwrap();
                    s.status = WorkerStatus::Working;
                    s.session_id = Some(session.id);
                    s.live_title = Some(stream.title.clone());
                    s.meter = Some(Arc::clone(&meter));
                }
                info!(
                    url = %streamer.url,
                    session = session.id,
                    resumed = session.resumed,
                    "live detected, starting recording"
                );

                let active_token = CancellationToken::new();
                *active_cancel.lock().unwrap() = Some(active_token.clone());
                if paused.load(Ordering::SeqCst) || cancel.is_cancelled() {
                    active_token.cancel();
                }
                let downloader = downloader_runtime_for(&cfg, &streamer, &stream);
                run_download_workflow(
                    &manager,
                    streamer.clone(),
                    cfg.clone(),
                    downloader,
                    stream,
                    session,
                    meter.counter(),
                    active_token,
                )
                .await;
                *active_cancel.lock().unwrap() = None;
                {
                    let mut s = state.lock().unwrap();
                    s.meter = None;
                    s.session_id = None;
                    s.live_title = None;
                    s.status = if paused.load(Ordering::SeqCst) {
                        WorkerStatus::Pause
                    } else {
                        WorkerStatus::Idle
                    };
                }
                drop(slot);
                sleep_or_cancel(interval, &cancel).await;
            }
            Ok(LiveStatus::Offline) => {
                set_status(&state, WorkerStatus::Idle);
                sleep_or_cancel(interval, &cancel).await;
            }
            Err(e) => {
                warn!(url = %streamer.url, error = %e, "live probe failed");
                set_status(&state, WorkerStatus::Idle);
                sleep_or_cancel(interval, &cancel).await;
            }
        }
    }
    debug!(streamer_id = streamer.id, "room loop stopped");
}
