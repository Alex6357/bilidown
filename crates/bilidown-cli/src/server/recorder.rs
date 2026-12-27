use crate::server::db::{self, ConnectionPool};
use crate::server::models::SegmentState;
use bilidown_core::downloader::util::ByteCounter;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tracing::{debug, warn};

pub const GAP_TOLERANCE_MS: i64 = 1000;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[derive(Debug, Clone)]
pub struct SessionTarget {
    pub session_id: i64,
    pub streamer_id: i64,
    pub bytes: Option<ByteCounter>,
}

#[derive(Debug, Clone, Default)]
pub struct ClosedSegment {
    pub duration_ms: Option<u64>,
    pub bytes: Option<u64>,
    pub danmaku_path: Option<PathBuf>,
    pub discard: bool,
}

#[derive(Debug)]
enum Event {
    RunStarted {
        at: i64,
    },
    Opened {
        path: PathBuf,
        at: i64,
    },
    Closed {
        path: PathBuf,
        at: i64,
        info: ClosedSegment,
    },
    Settle(oneshot::Sender<()>),
    Finish,
}

#[derive(Debug, Clone)]
pub struct RecorderHandle {
    tx: UnboundedSender<Event>,
}

impl RecorderHandle {
    pub fn run_started(&self) {
        self.run_started_at(now_ms());
    }

    pub fn opened(&self, path: &Path) {
        self.opened_at(path, now_ms());
    }

    pub fn closed(&self, path: &Path, info: ClosedSegment) {
        self.closed_at(path, now_ms(), info);
    }

    pub fn settled(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let (tx, rx) = oneshot::channel();
        let _ = self.tx.send(Event::Settle(tx));
        async move {
            let _ = rx.await;
        }
    }

    fn run_started_at(&self, at: i64) {
        let _ = self.tx.send(Event::RunStarted { at });
    }

    fn opened_at(&self, path: &Path, at: i64) {
        let _ = self.tx.send(Event::Opened {
            path: normalize_path(path),
            at,
        });
    }

    fn closed_at(&self, path: &Path, at: i64, mut info: ClosedSegment) {
        info.danmaku_path = info.danmaku_path.as_deref().map(normalize_path);
        let _ = self.tx.send(Event::Closed {
            path: normalize_path(path),
            at,
            info,
        });
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    path.strip_prefix(".").unwrap_or(path).to_path_buf()
}

pub struct SessionRecorder {
    handle: RecorderHandle,
    task: JoinHandle<()>,
}

impl SessionRecorder {
    pub fn spawn(pool: ConnectionPool, target: SessionTarget) -> Self {
        let (tx, rx) = unbounded_channel();
        let task = tokio::spawn(Writer::new(pool, target).run(rx));
        Self {
            handle: RecorderHandle { tx },
            task,
        }
    }

    pub fn handle(&self) -> RecorderHandle {
        self.handle.clone()
    }

    pub async fn finish(self) {
        let _ = self.handle.tx.send(Event::Finish);
        if let Err(e) = self.task.await {
            warn!(error = %e, "session recorder task exited unexpectedly");
        }
    }
}

struct OpenSegment {
    id: i64,
    path: PathBuf,
    start_ms: i64,
    opened_at: i64,
}

struct Writer {
    pool: ConnectionPool,
    target: SessionTarget,
    started_at: Option<i64>,
    last_end_ms: i64,
    run_started_at: i64,
    run_has_segment: bool,
    last_close_at: Option<i64>,
    resumed_after: Option<i64>,
    open: Option<OpenSegment>,
}

impl Writer {
    fn new(pool: ConnectionPool, target: SessionTarget) -> Self {
        Self {
            pool,
            target,
            started_at: None,
            last_end_ms: 0,
            run_started_at: now_ms(),
            run_has_segment: false,
            last_close_at: None,
            resumed_after: None,
            open: None,
        }
    }

    async fn run(mut self, mut rx: UnboundedReceiver<Event>) {
        match db::begin_recording(&self.pool, self.target.session_id).await {
            Ok(start) => {
                self.started_at = start.started_at;
                self.last_end_ms = start.last_end_ms;
                self.resumed_after = start.resumed_after;
            }
            Err(e) => warn!(error = %e, "read session state failed; recording continues"),
        }
        while let Some(event) = rx.recv().await {
            let result = match event {
                Event::RunStarted { at } => self.on_run_started(at).await,
                Event::Opened { path, at } => self.on_opened(path, at).await,
                Event::Closed { path, at, info } => self.on_closed(path, at, info).await,
                Event::Settle(done) => {
                    let _ = done.send(());
                    Ok(())
                }
                Event::Finish => break,
            };
            if let Err(e) = result {
                warn!(error = %e, "session/segment persistence failed; recording continues");
            }
        }
        if let Err(e) = self.on_finish().await {
            warn!(error = %e, "session finish failed");
        }
    }

    async fn on_run_started(&mut self, at: i64) -> sqlx::Result<()> {
        self.finalize_open(at).await?;
        self.run_started_at = at;
        self.run_has_segment = false;
        Ok(())
    }

    async fn on_opened(&mut self, path: PathBuf, at: i64) -> sqlx::Result<()> {
        self.finalize_open(at).await?;
        let Some(container) = container_of(&path) else {
            debug!(path = %path.display(), "unsupported container; not recording segment");
            return Ok(());
        };
        let (id, start_ms) = self.insert_segment(&path, container, at).await?;
        self.open = Some(OpenSegment {
            id,
            path,
            start_ms,
            opened_at: at,
        });
        Ok(())
    }

    async fn on_closed(&mut self, path: PathBuf, at: i64, info: ClosedSegment) -> sqlx::Result<()> {
        if let Some(open) = &self.open
            && !same_segment(&open.path, &path)
        {
            self.finalize_open(at).await?;
        }
        let Some(container) = container_of(&path) else {
            return Ok(());
        };
        let open = match self.open.take() {
            Some(mut open) => {
                open.path = path.clone();
                open
            }
            None => {
                let estimate = if self.run_has_segment {
                    self.last_close_at.unwrap_or(self.run_started_at)
                } else {
                    self.run_started_at
                };
                let duration = info
                    .duration_ms
                    .filter(|d| *d > 0)
                    .map(|d| d as i64)
                    .unwrap_or(0);
                let opened_at = (at - duration).max(estimate).min(at);
                let (id, start_ms) = self.insert_segment(&path, container, opened_at).await?;
                OpenSegment {
                    id,
                    path: path.clone(),
                    start_ms,
                    opened_at,
                }
            }
        };

        let exists = path.exists();
        let duration = info
            .duration_ms
            .filter(|d| *d > 0)
            .map(|d| d as i64)
            .unwrap_or((at - open.opened_at).max(0));
        let bytes = info
            .bytes
            .or_else(|| std::fs::metadata(&path).ok().map(|m| m.len()))
            .map(|b| b as i64);
        let state = if exists {
            SegmentState::Finished
        } else if info.discard {
            SegmentState::Deleted
        } else {
            SegmentState::Missing
        };
        let end_ms = open.start_ms + duration;
        db::finish_segment(
            &self.pool,
            open.id,
            &path.to_string_lossy(),
            state,
            end_ms,
            bytes,
            info.danmaku_path
                .as_deref()
                .map(|p| p.to_string_lossy().into_owned())
                .as_deref(),
        )
        .await?;
        self.segment_done(end_ms, at);
        Ok(())
    }

    async fn insert_segment(
        &mut self,
        path: &Path,
        container: &str,
        opened_at: i64,
    ) -> sqlx::Result<(i64, i64)> {
        let (start_ms, gap) = match self.started_at {
            None => {
                self.started_at =
                    Some(db::set_started_at(&self.pool, self.target.session_id, opened_at).await?);
                (0, 0)
            }
            Some(_) => place(
                self.last_end_ms,
                self.last_close_at
                    .or(self.resumed_after)
                    .map(|closed| opened_at - closed),
            ),
        };
        let id = db::insert_segment(
            &self.pool,
            self.target.session_id,
            &path.to_string_lossy(),
            container,
            start_ms,
            gap,
            opened_at,
        )
        .await?;
        Ok((id, start_ms))
    }

    fn segment_done(&mut self, end_ms: i64, at: i64) {
        self.last_end_ms = self.last_end_ms.max(end_ms);
        self.run_has_segment = true;
        self.last_close_at = Some(at);
    }

    async fn finalize_open(&mut self, at: i64) -> sqlx::Result<()> {
        let Some(open) = self.open.take() else {
            return Ok(());
        };
        let candidates = [open.path.clone(), strip_part(&open.path)];
        let Some((path, len)) = candidates.into_iter().find_map(|path| {
            let len = std::fs::metadata(&path).ok()?.len();
            (len > 0).then_some((path, len))
        }) else {
            db::delete_segment(&self.pool, open.id).await?;
            if db::clear_started_at_if_empty(&self.pool, self.target.session_id).await? {
                self.started_at = None;
            }
            return Ok(());
        };
        let duration = (at - open.opened_at).max(0);
        let end_ms = open.start_ms + duration;
        db::finish_segment(
            &self.pool,
            open.id,
            &path.to_string_lossy(),
            SegmentState::Finished,
            end_ms,
            Some(len as i64),
            None,
        )
        .await?;
        self.segment_done(end_ms, at);
        Ok(())
    }

    async fn on_finish(&mut self) -> sqlx::Result<()> {
        let now = now_ms();
        self.finalize_open(now).await?;
        db::close_session(
            &self.pool,
            self.target.session_id,
            self.last_close_at.unwrap_or(now),
        )
        .await
    }
}

fn strip_part(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(stripped) = text.strip_suffix(".part") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

fn same_segment(open: &Path, closed: &Path) -> bool {
    open == closed || strip_part(open) == closed
}

pub fn container_of(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    let name = name.strip_suffix(".part").unwrap_or(&name);
    let name = name.strip_suffix(".unmasked").unwrap_or(name);
    match name.rsplit_once('.')?.1 {
        "flv" => Some("flv"),
        "ts" => Some("ts"),
        "mp4" | "m4s" => Some("mp4"),
        "mkv" => Some("mkv"),
        _ => None,
    }
}

pub(crate) fn place(last_end_ms: i64, since_close: Option<i64>) -> (i64, i64) {
    match since_close {
        Some(gap) if gap > GAP_TOLERANCE_MS => (last_end_ms + gap, gap),
        _ => (last_end_ms, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_skips_short_gaps_and_keeps_precise_offsets() {
        assert_eq!(place(1000, None), (1000, 0));
        assert_eq!(place(1000, Some(500)), (1000, 0));
        assert_eq!(place(1000, Some(1500)), (2500, 1500));
    }

    #[test]
    fn container_of_handles_part_and_unmasked_suffixes() {
        assert_eq!(container_of(Path::new("a.flv.part")), Some("flv"));
        assert_eq!(container_of(Path::new("a.unmasked.ts")), Some("ts"));
        assert_eq!(container_of(Path::new("a.txt")), None);
    }

    #[test]
    fn part_open_matches_final_closed_path() {
        assert!(same_segment(
            Path::new("video/out.flv.part"),
            Path::new("video/out.flv")
        ));
        assert!(!same_segment(
            Path::new("video/a.flv"),
            Path::new("video/b.flv")
        ));
    }
}
