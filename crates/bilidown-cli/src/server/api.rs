use crate::server::config::Config;
use crate::server::db;
use crate::server::models::{LiveStreamer, SegmentState};
use crate::server::services;
use crate::server::state::ServiceRegister;
use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path as FsPath, PathBuf};
use tokio_util::io::ReaderStream;

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
    pub(crate) fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }
    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }
    fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, message)
    }
    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }
    pub(crate) fn bad_gateway(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "message": self.message }))).into_response()
    }
}

pub fn router(state: ServiceRegister) -> Router {
    Router::new()
        .route(
            "/v1/streamers",
            get(get_streamers).post(post_streamer).put(put_streamer),
        )
        .route("/v1/streamers/{id}", axum::routing::delete(delete_streamer))
        .route("/v1/streamers/{id}/pause", put(pause_streamer))
        .route(
            "/v1/configuration",
            get(get_configuration).put(put_configuration),
        )
        .route("/v1/overview", get(overview))
        .route("/v1/status", get(status))
        .route("/v1/tools", get(tools_status))
        .route("/v1/sessions", get(list_sessions))
        .route(
            "/v1/sessions/{id}",
            get(session_detail).delete(delete_session),
        )
        .route("/v1/segments/{id}", axum::routing::delete(delete_segment))
        .route("/v1/segments/{id}/files/{kind}", get(segment_file))
        .route("/v1/segments/{id}/ass", post(regenerate_ass))
        .route("/v1/system-stats", get(system_stats))
        .route("/v1/ws/logs", get(crate::server::logs::ws_logs))
        .route(
            "/v1/bilibili/login/status",
            get(crate::server::bili_login::login_status),
        )
        .route(
            "/v1/bilibili/login/qrcode",
            post(crate::server::bili_login::start_qr_login),
        )
        .route(
            "/v1/bilibili/login/qrcode/{id}",
            get(crate::server::bili_login::qr_login_status),
        )
        .route(
            "/v1/bilibili/login/password",
            post(crate::server::bili_login::password_login),
        )
        .route(
            "/v1/bilibili/login/web-cookies",
            post(crate::server::bili_login::web_cookies_login),
        )
        .route(
            "/v1/bilibili/login/sms/start",
            post(crate::server::bili_login::sms_start),
        )
        .route(
            "/v1/bilibili/login/sms/{id}/recaptcha",
            post(crate::server::bili_login::sms_recaptcha),
        )
        .route(
            "/v1/bilibili/login/sms/{id}/login",
            post(crate::server::bili_login::sms_login),
        )
        .fallback(crate::server::spa::static_handler)
        .with_state(state)
}

async fn get_streamers(
    State(state): State<ServiceRegister>,
) -> Result<Json<Vec<crate::server::monitor::RoomView>>, ApiError> {
    let streamers = services::list_streamers(&state.pool)
        .await
        .map_err(|e| ApiError::internal(format!("{e:?}")))?;
    Ok(Json(state.managers.rooms_views(streamers)))
}

async fn post_streamer(
    State(state): State<ServiceRegister>,
    Json(mut streamer): Json<LiveStreamer>,
) -> Result<Json<LiveStreamer>, ApiError> {
    streamer.url = streamer.url.trim().to_string();
    if streamer.remark.trim().is_empty() {
        streamer.remark = streamer.url.clone();
    }
    services::validate_room(&state, &streamer).map_err(ApiError::bad_request)?;
    streamer.recording_paused = false;
    let inserted = services::insert_streamer(&state.pool, streamer)
        .await
        .map_err(|e| ApiError::internal(format!("{e:?}")))?;
    if state.managers.add_room(inserted.clone()).await.is_none() {
        let _ = services::delete_streamer(&state.pool, inserted.id.unwrap_or_default()).await;
        return Err(ApiError::bad_request("Not supported url"));
    }
    Ok(Json(inserted))
}

async fn put_streamer(
    State(state): State<ServiceRegister>,
    Json(mut streamer): Json<LiveStreamer>,
) -> Result<Json<LiveStreamer>, ApiError> {
    let Some(id) = streamer.id else {
        return Err(ApiError::bad_request("id is required"));
    };
    let Some(existing) = services::get_streamer(&state.pool, id)
        .await
        .map_err(|e| ApiError::internal(format!("{e:?}")))?
    else {
        return Err(ApiError::not_found("streamer not found"));
    };
    streamer.url = streamer.url.trim().to_string();
    if streamer.remark.trim().is_empty() {
        streamer.remark = streamer.url.clone();
    }
    streamer.recording_paused = existing.recording_paused;
    services::validate_room(&state, &streamer).map_err(ApiError::bad_request)?;
    let rows = services::update_streamer(&state.pool, &streamer)
        .await
        .map_err(|e| ApiError::internal(format!("{e:?}")))?;
    if rows == 0 {
        return Err(ApiError::not_found("streamer not found"));
    }
    state.managers.del_room(id).await;
    if state.managers.add_room(streamer.clone()).await.is_none() {
        return Err(ApiError::bad_request("Not supported url"));
    }
    Ok(Json(streamer))
}

async fn delete_streamer(
    State(state): State<ServiceRegister>,
    Path(id): Path<i64>,
) -> Result<Json<LiveStreamer>, ApiError> {
    state.managers.del_room(id).await;
    let deleted = services::delete_streamer(&state.pool, id)
        .await
        .map_err(|e| ApiError::internal(format!("{e:?}")))?
        .ok_or_else(|| ApiError::not_found("streamer not found"))?;
    Ok(Json(deleted))
}

async fn pause_streamer(
    State(state): State<ServiceRegister>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let existing = services::get_streamer(&state.pool, id)
        .await
        .map_err(|e| ApiError::internal(format!("{e:?}")))?
        .ok_or_else(|| ApiError::not_found("streamer not found"))?;
    let paused = !existing.recording_paused;
    services::set_paused(&state.pool, id, paused)
        .await
        .map_err(|e| ApiError::internal(format!("{e:?}")))?;
    state.managers.set_paused(id, paused);
    Ok(Json(json!({ "recording_paused": paused })))
}

async fn get_configuration(State(state): State<ServiceRegister>) -> Json<Config> {
    Json(state.config.read().unwrap().clone())
}

async fn put_configuration(
    State(state): State<ServiceRegister>,
    Json(new_config): Json<Config>,
) -> Result<Json<Config>, ApiError> {
    let applied = services::apply_config(&state, new_config)
        .await
        .map_err(ApiError::bad_request)?;
    Ok(Json(applied))
}

async fn overview(State(state): State<ServiceRegister>) -> Json<Value> {
    let (total, recording, pending) = state.managers.counts();
    Json(json!({
        "total": total,
        "recording": recording,
        "pending": pending,
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn status(State(state): State<ServiceRegister>) -> Result<Json<Value>, ApiError> {
    let streamers = services::list_streamers(&state.pool)
        .await
        .map_err(|e| ApiError::internal(format!("{e:?}")))?;
    let rooms = state.managers.rooms_views(streamers);
    let config = state.config.read().unwrap().clone();
    Ok(Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "rooms": rooms,
        "download_semaphore": {
            "capacity": state.managers.download_slots.capacity(),
            "occupied": state.managers.download_slots.occupied(),
        },
        "config": config,
    })))
}

async fn tools_status() -> Json<crate::tools::FfmpegStatus> {
    Json(crate::tools::ffmpeg_status().await)
}

#[derive(Debug, Deserialize)]
struct SessionQuery {
    streamer_id: Option<i64>,
    page: Option<u32>,
    page_size: Option<u32>,
    q: Option<String>,
}

async fn list_sessions(
    State(state): State<ServiceRegister>,
    Query(query): Query<SessionQuery>,
) -> Result<Json<Value>, ApiError> {
    let page = query.page.unwrap_or(1).max(1);
    let page_size = query.page_size.unwrap_or(20).clamp(1, 100);
    let offset = i64::from(page.saturating_sub(1)) * i64::from(page_size);
    let total = db::count_sessions(&state.pool, query.streamer_id, query.q.as_deref())
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let items = db::list_sessions(
        &state.pool,
        query.streamer_id,
        query.q.as_deref(),
        i64::from(page_size),
        offset,
    )
    .await
    .map_err(|e| ApiError::internal(e.to_string()))?;
    let items: Vec<Value> = items
        .into_iter()
        .map(|summary| {
            let recording = summary.ended_at.is_none();
            let mut value = serde_json::to_value(summary).unwrap_or(Value::Null);
            if let Some(object) = value.as_object_mut() {
                object.insert("recording".into(), Value::Bool(recording));
            }
            value
        })
        .collect();
    Ok(Json(json!({
        "items": items,
        "total": total,
        "page": page,
        "page_size": page_size,
    })))
}

async fn file_size(path: &FsPath) -> Option<u64> {
    tokio::fs::metadata(path).await.ok().map(|meta| meta.len())
}

async fn session_detail(
    State(state): State<ServiceRegister>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let Some(session) = db::session(&state.pool, id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
    else {
        return Err(ApiError::not_found("session not found"));
    };
    let streamer_name: Option<String> = if let Some(streamer_id) = session.streamer_id {
        sqlx::query_scalar("SELECT remark FROM livestreamers WHERE id = ?")
            .bind(streamer_id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten()
    } else {
        Some(session.name.clone())
    };
    let segments = db::session_segments(&state.pool, id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let mut segment_views = Vec::new();
    for segment in segments {
        let video = PathBuf::from(&segment.path);
        let xml = segment
            .danmaku_path
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| video.with_extension("xml"));
        let ass = video.with_extension("ass");
        segment_views.push(json!({
            "id": segment.id,
            "session_id": segment.session_id,
            "path": segment.path,
            "file_name": video.file_name().and_then(|n| n.to_str()).unwrap_or_default(),
            "container": segment.container,
            "state": segment.state.as_str(),
            "start_ms": segment.start_ms,
            "end_ms": segment.end_ms,
            "bytes": segment.bytes,
            "danmaku_path": segment.danmaku_path,
            "has_xml": xml.exists(),
            "has_ass": ass.exists(),
            "video_size": file_size(&video).await,
            "xml_size": file_size(&xml).await,
            "ass_size": file_size(&ass).await,
            "gap_before_ms": segment.gap_before_ms,
            "recorded_at_ms": segment.recorded_at_ms,
        }));
    }
    Ok(Json(json!({
        "id": session.id,
        "name": session.name,
        "streamer_id": session.streamer_id,
        "streamer_name": streamer_name,
        "url": session.url,
        "title": session.title,
        "date": session.date,
        "started_at": session.started_at,
        "ended_at": session.ended_at,
        "recording": session.ended_at.is_none(),
        "segments": segment_views,
    })))
}

fn segment_file_paths(segment: &crate::server::models::SegmentRow) -> Vec<PathBuf> {
    let video = PathBuf::from(&segment.path);
    let xml = segment
        .danmaku_path
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| video.with_extension("xml"));
    let ass = video.with_extension("ass");
    let mut paths = vec![video, xml, ass];
    if let Some(danmaku) = &segment.danmaku_path {
        let path = PathBuf::from(danmaku);
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

async fn remove_segment_files(segment: &crate::server::models::SegmentRow) {
    for path in segment_file_paths(segment) {
        let _ = tokio::fs::remove_file(path).await;
    }
}

async fn delete_session(
    State(state): State<ServiceRegister>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let Some(session) = db::session(&state.pool, id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
    else {
        return Err(ApiError::not_found("session not found"));
    };
    if session.ended_at.is_none() {
        return Err(ApiError::conflict("session is still recording"));
    }
    let segments = db::session_segments(&state.pool, id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    sqlx::query("DELETE FROM stream_sessions WHERE id = ?")
        .bind(id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    for segment in segments {
        remove_segment_files(&segment).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_segment(
    State(state): State<ServiceRegister>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let Some(segment) = db::segment(&state.pool, id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
    else {
        return Err(ApiError::not_found("segment not found"));
    };
    if segment.state == SegmentState::Recording {
        return Err(ApiError::conflict("segment is still recording"));
    }
    db::delete_segment(&state.pool, id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    remove_segment_files(&segment).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn segment_file(
    State(state): State<ServiceRegister>,
    Path((id, kind)): Path<(i64, String)>,
) -> Result<Response, ApiError> {
    let Some(segment) = db::segment(&state.pool, id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
    else {
        return Err(ApiError::not_found("segment not found"));
    };
    let video = PathBuf::from(&segment.path);
    let path = match kind.as_str() {
        "video" => video,
        "xml" => segment
            .danmaku_path
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| video.with_extension("xml")),
        "ass" => video.with_extension("ass"),
        _ => return Err(ApiError::bad_request("kind must be video, xml or ass")),
    };
    let file = tokio::fs::File::open(&path)
        .await
        .map_err(|_| ApiError::not_found("file not found"))?;
    let stream = ReaderStream::new(file);
    let mut response = Response::new(Body::from_stream(stream));
    let content_type = mime_guess::from_path(&path)
        .first_or_octet_stream()
        .to_string();
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let disposition = format!(
        "attachment; filename*=UTF-8''{}",
        urlencoding::encode(filename)
    );
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, content_type.parse().unwrap());
    response
        .headers_mut()
        .insert(header::CONTENT_DISPOSITION, disposition.parse().unwrap());
    Ok(response)
}

async fn regenerate_ass(
    State(state): State<ServiceRegister>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let Some(segment) = db::segment(&state.pool, id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
    else {
        return Err(ApiError::not_found("segment not found"));
    };
    let video = PathBuf::from(&segment.path);
    let xml = segment
        .danmaku_path
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| video.with_extension("xml"));
    if !xml.exists() {
        return Err(ApiError::not_found("danmaku XML not found"));
    }
    let mut ass_settings = state.config.read().unwrap().danmaku_ass.clone();
    if let Some(session) = db::session(&state.pool, segment.session_id)
        .await
        .ok()
        .flatten()
    {
        if let Some(streamer_id) = session.streamer_id {
            if let Some(streamer) = services::get_streamer(&state.pool, streamer_id)
                .await
                .ok()
                .flatten()
            {
                ass_settings = services::room_config(&state, &streamer).danmaku_ass;
            }
        }
    }
    let ass = video.with_extension("ass");
    match crate::server::danmaku_ass::generate_ass_from_xml(&xml, &ass, ass_settings).await {
        Ok(stats) => Ok(Json(json!({
            "ok": true,
            "path": ass.display().to_string(),
            "danmaku_count": stats.danmaku_count,
            "blocked_count": stats.blocked_count,
        }))),
        Err(error) => Err(ApiError::internal(error)),
    }
}

#[derive(Debug, Deserialize)]
struct StatsQuery {
    since: Option<i64>,
}

async fn system_stats(
    State(state): State<ServiceRegister>,
    Query(query): Query<StatsQuery>,
) -> Json<crate::server::system_stats::SystemStats> {
    Json(state.system.snapshot(query.since))
}

#[allow(dead_code)]
async fn read_file_bytes(path: &FsPath) -> Result<Vec<u8>, std::io::Error> {
    tokio::fs::read(path).await
}
