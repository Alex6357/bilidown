use crate::server::errors::{AppError, AppResult};
use crate::server::models::{SegmentRow, SegmentState, SessionSummary, StreamerInfo};
use chrono::{DateTime, Utc};
use error_stack::ResultExt;
use sqlx::Row;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use std::path::Path;
use std::time::Duration;
use tracing::info;

pub type ConnectionPool = sqlx::Pool<sqlx::Sqlite>;

pub async fn new_pool(path: &Path) -> AppResult<ConnectionPool> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        tokio::fs::create_dir_all(parent)
            .await
            .change_context(AppError::Unknown)?;
    }
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(Duration::from_secs(15));
    let pool = SqlitePoolOptions::new()
        .max_connections(8)
        .connect_with(options)
        .await
        .change_context(AppError::Unknown)?;
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .change_context(AppError::Unknown)?;
    info!(path = %path.display(), "database ready");
    Ok(pool)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenedSession {
    pub id: i64,
    pub resumed: bool,
}

pub async fn allocate_session_id<'e, E>(executor: E) -> sqlx::Result<i64>
where
    E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
{
    sqlx::query_scalar(
        "INSERT INTO stream_session_ids(id)
         SELECT MAX(COALESCE((SELECT MAX(id) FROM stream_session_ids), 0),
                    COALESCE((SELECT MAX(id) FROM stream_sessions), 0)) + 1
         RETURNING id",
    )
    .fetch_one(executor)
    .await
}

pub async fn open_session(
    pool: &ConnectionPool,
    streamer_id: i64,
    info: &StreamerInfo,
    now_ms: i64,
    merge_window_ms: i64,
) -> sqlx::Result<OpenedSession> {
    let mut tx = pool.begin().await?;
    let previous: Option<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT id, ended_at FROM stream_sessions WHERE streamer_id = ?
         ORDER BY id DESC LIMIT 1",
    )
    .bind(streamer_id)
    .fetch_optional(&mut *tx)
    .await?;
    let reusable = previous.and_then(|(id, ended_at)| {
        let ended_at = ended_at?;
        (merge_window_ms > 0 && now_ms - ended_at <= merge_window_ms && now_ms >= ended_at)
            .then_some(id)
    });
    let opened = match reusable {
        Some(id) => OpenedSession { id, resumed: true },
        None => {
            let id = allocate_session_id(&mut *tx).await?;
            sqlx::query(
                "INSERT INTO stream_sessions (id, name, url, title, date, streamer_id)
                 VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(id)
            .bind(&info.name)
            .bind(&info.url)
            .bind(&info.title)
            .bind(info.date)
            .bind(streamer_id)
            .execute(&mut *tx)
            .await?;
            OpenedSession { id, resumed: false }
        }
    };
    tx.commit().await?;
    Ok(opened)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RecordingStart {
    pub started_at: Option<i64>,
    pub last_end_ms: i64,
    pub resumed_after: Option<i64>,
}

pub async fn begin_recording(pool: &ConnectionPool, id: i64) -> sqlx::Result<RecordingStart> {
    let mut tx = pool.begin().await?;
    let row: Option<(Option<i64>, Option<i64>)> =
        sqlx::query_as("SELECT started_at, ended_at FROM stream_sessions WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((started_at, ended_at)) = row else {
        return Ok(RecordingStart::default());
    };
    let last_end_ms: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(COALESCE(end_ms, start_ms)), 0) FROM segments WHERE session_id = ?",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("UPDATE stream_sessions SET ended_at = NULL WHERE id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(RecordingStart {
        started_at,
        last_end_ms,
        resumed_after: started_at.and(ended_at),
    })
}

pub async fn set_started_at(pool: &ConnectionPool, id: i64, at: i64) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "UPDATE stream_sessions SET started_at = COALESCE(started_at, ?) WHERE id = ?
         RETURNING started_at",
    )
    .bind(at)
    .bind(id)
    .fetch_optional(pool)
    .await
    .map(|v| v.unwrap_or(at))
}

pub async fn close_session(pool: &ConnectionPool, id: i64, ended_at: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE stream_sessions SET ended_at = ? WHERE id = ?")
        .bind(ended_at)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn close_unended_sessions(pool: &ConnectionPool) -> sqlx::Result<u64> {
    let sql = "UPDATE stream_sessions SET ended_at = COALESCE(
             started_at + (SELECT MAX(COALESCE(end_ms, start_ms)) FROM segments
                           WHERE session_id = stream_sessions.id),
             CAST(ROUND((julianday(date) - 2440587.5) * 86400000) AS INTEGER), 0)
         WHERE ended_at IS NULL";
    Ok(sqlx::query(sql).execute(pool).await?.rows_affected())
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_segment(
    pool: &ConnectionPool,
    session_id: i64,
    path: &str,
    container: &str,
    start_ms: i64,
    gap_before_ms: i64,
    recorded_at_ms: i64,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "INSERT INTO segments(session_id, path, container, state, start_ms, gap_before_ms, recorded_at_ms)
         VALUES (?1, ?2, ?3, 'recording', ?4, ?5, ?6) RETURNING id",
    )
    .bind(session_id)
    .bind(path)
    .bind(container)
    .bind(start_ms)
    .bind(gap_before_ms)
    .bind(recorded_at_ms)
    .fetch_one(pool)
    .await
}

pub async fn finish_segment(
    pool: &ConnectionPool,
    id: i64,
    path: &str,
    state: SegmentState,
    end_ms: i64,
    bytes: Option<i64>,
    danmaku_path: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE segments SET path = ?, end_ms = ?, bytes = ?,
             state = CASE WHEN state IN ('pending_delete', 'deleted') THEN state ELSE ? END,
             danmaku_path = COALESCE(?, danmaku_path)
         WHERE id = ?",
    )
    .bind(path)
    .bind(end_ms)
    .bind(bytes)
    .bind(state.as_str())
    .bind(danmaku_path)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete_segment(pool: &ConnectionPool, id: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM segments WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn clear_started_at_if_empty(pool: &ConnectionPool, id: i64) -> sqlx::Result<bool> {
    let done = sqlx::query(
        "UPDATE stream_sessions SET started_at = NULL
         WHERE id = ? AND NOT EXISTS (SELECT 1 FROM segments WHERE session_id = ?)",
    )
    .bind(id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SessionRowDb {
    pub id: i64,
    pub name: String,
    pub url: String,
    pub title: String,
    pub date: DateTime<Utc>,
    pub streamer_id: Option<i64>,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
}

pub async fn session(pool: &ConnectionPool, id: i64) -> sqlx::Result<Option<SessionRowDb>> {
    sqlx::query_as::<_, SessionRowDb>(
        "SELECT id, name, url, title, date, streamer_id, started_at, ended_at
         FROM stream_sessions WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

pub async fn list_sessions(
    pool: &ConnectionPool,
    streamer_id: Option<i64>,
    q: Option<&str>,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<SessionSummary>> {
    let rows = sqlx::query(
        "SELECT s.id, s.streamer_id, COALESCE(l.remark, s.name) AS streamer_name,
                s.url, s.title, s.date, s.started_at, s.ended_at,
                (SELECT COUNT(*) FROM segments g WHERE g.session_id = s.id) AS segment_count,
                (SELECT COALESCE(SUM(g.bytes), 0) FROM segments g WHERE g.session_id = s.id) AS bytes
         FROM stream_sessions s
         LEFT JOIN livestreamers l ON l.id = s.streamer_id
         WHERE (?1 IS NULL OR s.streamer_id = ?1)
           AND (?2 IS NULL OR s.title LIKE '%' || ?2 || '%'
                OR COALESCE(l.remark, s.name) LIKE '%' || ?2 || '%')
           AND EXISTS (SELECT 1 FROM segments g WHERE g.session_id = s.id)
         ORDER BY s.date DESC, s.id DESC
         LIMIT ?3 OFFSET ?4",
    )
    .bind(streamer_id)
    .bind(q.filter(|value| !value.trim().is_empty()))
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(SessionSummary {
                id: row.try_get("id")?,
                streamer_id: row.try_get("streamer_id")?,
                streamer_name: row.try_get("streamer_name")?,
                url: row.try_get("url")?,
                title: row.try_get("title")?,
                date: row.try_get("date")?,
                started_at: row.try_get("started_at")?,
                ended_at: row.try_get("ended_at")?,
                segment_count: row.try_get("segment_count")?,
                bytes: row.try_get("bytes")?,
            })
        })
        .collect()
}

pub async fn count_sessions(
    pool: &ConnectionPool,
    streamer_id: Option<i64>,
    q: Option<&str>,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM stream_sessions s
         LEFT JOIN livestreamers l ON l.id = s.streamer_id
         WHERE (?1 IS NULL OR s.streamer_id = ?1)
           AND (?2 IS NULL OR s.title LIKE '%' || ?2 || '%'
                OR COALESCE(l.remark, s.name) LIKE '%' || ?2 || '%')
           AND EXISTS (SELECT 1 FROM segments g WHERE g.session_id = s.id)",
    )
    .bind(streamer_id)
    .bind(q.filter(|value| !value.trim().is_empty()))
    .fetch_one(pool)
    .await
}

pub async fn session_segments(
    pool: &ConnectionPool,
    session_id: i64,
) -> sqlx::Result<Vec<SegmentRow>> {
    let rows = sqlx::query(
        "SELECT id, session_id, path, container, state, start_ms, end_ms, bytes,
                danmaku_path, gap_before_ms, recorded_at_ms
         FROM segments WHERE session_id = ? ORDER BY start_ms, id",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(segment_from_row).collect()
}

pub async fn segment(pool: &ConnectionPool, id: i64) -> sqlx::Result<Option<SegmentRow>> {
    let row = sqlx::query(
        "SELECT id, session_id, path, container, state, start_ms, end_ms, bytes,
                danmaku_path, gap_before_ms, recorded_at_ms
         FROM segments WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.map(segment_from_row).transpose()
}

fn segment_from_row(row: sqlx::sqlite::SqliteRow) -> sqlx::Result<SegmentRow> {
    Ok(SegmentRow {
        id: row.try_get("id")?,
        session_id: row.try_get("session_id")?,
        path: row.try_get("path")?,
        container: row.try_get("container")?,
        state: SegmentState::parse(row.try_get::<&str, _>("state")?),
        start_ms: row.try_get("start_ms")?,
        end_ms: row.try_get("end_ms")?,
        bytes: row.try_get("bytes")?,
        danmaku_path: row.try_get("danmaku_path")?,
        gap_before_ms: row.try_get("gap_before_ms")?,
        recorded_at_ms: row.try_get("recorded_at_ms")?,
    })
}
