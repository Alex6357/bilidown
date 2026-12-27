use bilidown_cli::server::db;
use bilidown_cli::server::download::run_download_workflow;
use bilidown_cli::server::downloader::{
    DownloadConfig, DownloadStatus, DownloaderRuntime, DownloaderType, SegmentEvent,
};
use bilidown_cli::server::models::{HookStep, LiveStreamer, SegmentState, StreamerInfo};
use bilidown_cli::server::monitor::DownloadManager;
use bilidown_cli::server::recorder::{ClosedSegment, SessionRecorder, SessionTarget, now_ms};
use bilidown_cli::server::services;
use bilidown_cli::server::util::Recorder;
use bilidown_core::downloader::live::LiveStream;
use bilidown_core::downloader::util::ByteCounter;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use tokio_util::sync::CancellationToken;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mesio_records_segments_and_sessions() {
    let mut payload = Vec::new();
    payload.extend_from_slice(&[0x46, 0x4C, 0x56, 0x01, 0x01, 0, 0, 0, 9, 0, 0, 0, 0]);
    let data = vec![0x17u8, 0x01, 0, 0, 0, 0, 0, 0, 1, 0x65];
    for i in 0..400u32 {
        let ts = i * 40;
        payload.push(9);
        payload.extend_from_slice(&(data.len() as u32).to_be_bytes()[1..]);
        payload.extend_from_slice(&(ts & 0xFF_FFFF).to_be_bytes()[1..]);
        payload.push((ts >> 24) as u8);
        payload.extend_from_slice(&[0, 0, 0]);
        payload.extend_from_slice(&data);
        payload.extend_from_slice(&((11 + data.len()) as u32).to_be_bytes());
    }
    let body = bytes::Bytes::from(payload);
    let app = axum::Router::new().route(
        "/live.flv",
        axum::routing::get(move || {
            let body = body.clone();
            async move { ([("content-type", "video/x-flv")], body) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let dir = tempfile::tempdir().unwrap();
    let pool = db::new_pool(&dir.path().join("data/data.sqlite3"))
        .await
        .unwrap();
    let streamer = services::insert_streamer(
        &pool,
        LiveStreamer {
            url: "https://live.bilibili.com/1".into(),
            remark: "t".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let streamer_id = streamer.id.unwrap();
    let info = StreamerInfo::new(
        "t",
        "https://live.bilibili.com/1",
        "title",
        chrono::Utc::now(),
    );
    let session = db::open_session(&pool, streamer_id, &info, now_ms(), 0)
        .await
        .unwrap();
    let session_recorder = SessionRecorder::spawn(
        pool.clone(),
        SessionTarget {
            session_id: session.id,
            streamer_id,
            bytes: None,
        },
    );
    let recorder_handle = session_recorder.handle();
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let events_clone = Arc::clone(&events);
    let callback = Box::new(move |event: SegmentEvent| match event {
        SegmentEvent::Start { next_file_path } => {
            events_clone.lock().unwrap().push("start".into());
            recorder_handle.opened(&next_file_path);
        }
        SegmentEvent::Segment(info) => {
            events_clone.lock().unwrap().push("segment".into());
            recorder_handle.closed(
                &info.prev_file_path,
                ClosedSegment {
                    duration_ms: info
                        .duration_secs
                        .filter(|d| d.is_finite() && *d > 0.0)
                        .map(|d| (d * 1000.0).round() as u64),
                    bytes: info.size_bytes,
                    danmaku_path: None,
                    discard: false,
                },
            );
        }
    });

    let output_dir = dir.path().join("records");
    std::fs::create_dir_all(&output_dir).unwrap();
    let config = DownloadConfig {
        url: format!("http://{addr}/live.flv"),
        mesio_media_proxy: None,
        segment_time: None,
        file_size: Some(4096),
        headers: HashMap::from([("User-Agent".to_string(), "bilidown-test".to_string())]),
        recorder: Recorder::new(Some("mesio-%Y%m%d".into()), info),
        output_dir: output_dir.clone(),
        suffix: "flv".into(),
        bytes_written: ByteCounter::new(),
    };
    let status = DownloaderRuntime::from_type(DownloaderType::Mesio)
        .download(callback, config)
        .await
        .unwrap();
    assert!(
        matches!(
            status,
            DownloadStatus::StreamEnded | DownloadStatus::SegmentCompleted
        ),
        "{status:?}"
    );
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|event| event == "segment"),
        "no segment callback received"
    );

    session_recorder.finish().await;

    let segments = db::session_segments(&pool, session.id).await.unwrap();
    assert!(!segments.is_empty(), "no segments persisted");
    for segment in &segments {
        assert!(
            matches!(
                segment.state,
                SegmentState::Finished | SegmentState::Missing
            ),
            "{:?}",
            segment.state
        );
        assert!(
            Path::new(&segment.path).exists(),
            "missing segment file {}",
            segment.path
        );
    }

    let sessions = db::list_sessions(&pool, None, None, 10, 0).await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert!(sessions[0].ended_at.is_some());
    assert!(sessions[0].bytes > 0);
    assert!(sessions[0].segment_count >= 1);
}

async fn serve_sample_flv() -> String {
    let mut payload = Vec::new();
    payload.extend_from_slice(&[0x46, 0x4C, 0x56, 0x01, 0x01, 0, 0, 0, 9, 0, 0, 0, 0]);
    let data = vec![0x17u8, 0x01, 0, 0, 0, 0, 0, 0, 1, 0x65];
    for i in 0..400u32 {
        let ts = i * 40;
        payload.push(9);
        payload.extend_from_slice(&(data.len() as u32).to_be_bytes()[1..]);
        payload.extend_from_slice(&(ts & 0xFF_FFFF).to_be_bytes()[1..]);
        payload.push((ts >> 24) as u8);
        payload.extend_from_slice(&[0, 0, 0]);
        payload.extend_from_slice(&data);
        payload.extend_from_slice(&((11 + data.len()) as u32).to_be_bytes());
    }
    let body = bytes::Bytes::from(payload);
    let app = axum::Router::new().route(
        "/live.flv",
        axum::routing::get(move || {
            let body = body.clone();
            async move { ([("content-type", "video/x-flv")], body) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}/live.flv")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_workflow_runs_segment_and_session_hooks() {
    let url = serve_sample_flv().await;
    let dir = tempfile::tempdir().unwrap();
    let output_dir = dir.path().join("records");
    std::fs::create_dir_all(&output_dir).unwrap();
    let copy_root = dir.path().join("archive");
    let downloaded_marker = dir.path().join("downloaded-hook.json");

    let pool = db::new_pool(&dir.path().join("data/data.sqlite3"))
        .await
        .unwrap();
    let copy_template = format!("{}/{{streamer}}/", copy_root.display());
    let streamer = services::insert_streamer(
        &pool,
        LiveStreamer {
            url: "not-a-bilibili-url".into(),
            remark: "hooktester".into(),
            segment_processor: Some(vec![HookStep::Copy {
                copy: copy_template,
            }]),
            downloaded_processor: Some(vec![HookStep::Run {
                run: format!(
                    "{} > \"{}\"",
                    if cfg!(windows) { "more" } else { "cat" },
                    downloaded_marker.display()
                ),
                json: false,
            }]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let streamer_id = streamer.id.unwrap();

    let config = bilidown_cli::server::config::Config {
        recording_dir: Some(output_dir.display().to_string()),
        filtering_threshold: 0,
        delay: 1,
        file_size: Some(4096),
        ..Default::default()
    };
    let manager = DownloadManager::new(pool.clone(), Arc::new(RwLock::new(config.clone())), 1);

    let info = StreamerInfo::new(
        "hooktester",
        "not-a-bilibili-url",
        "title",
        chrono::Utc::now(),
    );
    let session = db::open_session(&pool, streamer_id, &info, now_ms(), 0)
        .await
        .unwrap();
    let stream = LiveStream {
        name: "hooktester".into(),
        url: "not-a-bilibili-url".into(),
        title: "title".into(),
        date: chrono::Utc::now(),
        live_cover_url: String::new(),
        avatar_url: None,
        raw_stream_url: url,
        platform: "bilibili".into(),
        stream_headers: HashMap::new(),
        suffix: "flv".into(),
        danmaku: None,
    };
    let runtime = DownloaderRuntime::from_type(DownloaderType::Mesio);
    run_download_workflow(
        &manager,
        streamer.clone(),
        config,
        runtime,
        stream,
        session,
        ByteCounter::new(),
        CancellationToken::new(),
    )
    .await;

    let segments = db::session_segments(&pool, session.id).await.unwrap();
    assert!(!segments.is_empty());
    let archived_dir = copy_root.join("hooktester");
    assert!(
        archived_dir.is_dir(),
        "hook copy directory was not created: {}",
        archived_dir.display()
    );
    let archived: Vec<_> = std::fs::read_dir(&archived_dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        archived.iter().any(|name| name.ends_with(".flv")),
        "no recorded flv archived: {archived:?}"
    );
    let marker_text = std::fs::read_to_string(&downloaded_marker).unwrap_or_default();
    assert!(
        marker_text.contains("file_list"),
        "downloaded hook did not receive JSON payload: {marker_text:?}"
    );
    let session_row = db::session(&pool, session.id).await.unwrap().unwrap();
    assert!(session_row.ended_at.is_some());
}
