use crate::server::config::{Config, apply_override};
use crate::server::db::ConnectionPool;
use crate::server::errors::{AppError, AppResult};
use crate::server::models::LiveStreamer;
use crate::server::state::ServiceRegister;
use error_stack::ResultExt;
use sqlx::Row;
use tracing::{info, warn};

pub async fn load_config(pool: &ConnectionPool) -> Config {
    let raw = sqlx::query_scalar::<_, String>(
        "SELECT value FROM configuration WHERE key = 'config' ORDER BY id DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await;
    match raw {
        Ok(Some(text)) => serde_json::from_str(&text).unwrap_or_else(|error| {
            warn!(%error, "stored configuration is invalid; using default configuration");
            Config::default()
        }),
        Ok(None) => Config::default(),
        Err(error) => {
            warn!(%error, "failed to load configuration; using defaults");
            Config::default()
        }
    }
}

pub async fn save_config(pool: &ConnectionPool, config: &Config) -> AppResult<()> {
    let value = serde_json::to_string(config).change_context(AppError::Unknown)?;
    let updated = sqlx::query("UPDATE configuration SET value = ? WHERE key = 'config'")
        .bind(&value)
        .execute(pool)
        .await
        .change_context(AppError::Unknown)?
        .rows_affected();
    if updated == 0 {
        sqlx::query("INSERT INTO configuration (key, value) VALUES ('config', ?)")
            .bind(&value)
            .execute(pool)
            .await
            .change_context(AppError::Unknown)?;
    }
    Ok(())
}

pub async fn apply_config(state: &ServiceRegister, new_config: Config) -> Result<Config, String> {
    new_config.validate()?;
    let new_filter = new_config
        .loggers_level
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(tracing_subscriber::EnvFilter::try_new)
        .transpose()
        .map_err(|_| "invalid loggers_level filter".to_string())?;
    save_config(&state.pool, &new_config)
        .await
        .map_err(|error| format!("failed to save configuration: {error:?}"))?;
    crate::tools::set_configured_ffmpeg(new_config.ffmpeg_path.as_deref());
    state.managers.resize_pool(new_config.pool1_size);
    *state.config.write().unwrap() = new_config.clone();
    if let (Some(handle), Some(filter)) = (&state.log_handle, new_filter) {
        handle
            .modify(|current| *current = filter)
            .map_err(|error| format!("failed to update log filter: {error}"))?;
    }
    info!("configuration updated");
    Ok(new_config)
}

fn encode_json<T: serde::Serialize>(value: &Option<T>) -> Option<String> {
    value
        .as_ref()
        .and_then(|value| serde_json::to_string(value).ok())
}

fn decode_json<T: serde::de::DeserializeOwned>(raw: Option<String>) -> Option<T> {
    raw.and_then(|text| serde_json::from_str(&text).ok())
}

fn row_to_streamer(row: &sqlx::sqlite::SqliteRow) -> AppResult<LiveStreamer> {
    Ok(LiveStreamer {
        id: Some(row.try_get("id").change_context(AppError::Unknown)?),
        url: row.try_get("url").change_context(AppError::Unknown)?,
        remark: row.try_get("remark").change_context(AppError::Unknown)?,
        filename_prefix: row
            .try_get("filename_prefix")
            .change_context(AppError::Unknown)?,
        format: row.try_get("format").change_context(AppError::Unknown)?,
        override_cfg: decode_json(row.try_get("override").change_context(AppError::Unknown)?),
        preprocessor: decode_json(
            row.try_get("preprocessor")
                .change_context(AppError::Unknown)?,
        ),
        segment_processor: decode_json(
            row.try_get("segment_processor")
                .change_context(AppError::Unknown)?,
        ),
        downloaded_processor: decode_json(
            row.try_get("downloaded_processor")
                .change_context(AppError::Unknown)?,
        ),
        postprocessor: decode_json(
            row.try_get("postprocessor")
                .change_context(AppError::Unknown)?,
        ),
        opt_args: decode_json(row.try_get("opt_args").change_context(AppError::Unknown)?),
        recording_paused: row
            .try_get::<i64, _>("recording_paused")
            .change_context(AppError::Unknown)?
            != 0,
    })
}

const STREAMER_COLUMNS: &str = "id, url, remark, filename_prefix, format, \"override\", \
    preprocessor, segment_processor, downloaded_processor, postprocessor, opt_args, recording_paused";

pub async fn list_streamers(pool: &ConnectionPool) -> AppResult<Vec<LiveStreamer>> {
    let rows = sqlx::query(&format!(
        "SELECT {STREAMER_COLUMNS} FROM livestreamers ORDER BY id"
    ))
    .fetch_all(pool)
    .await
    .change_context(AppError::Unknown)?;
    rows.iter().map(row_to_streamer).collect()
}

pub async fn get_streamer(pool: &ConnectionPool, id: i64) -> AppResult<Option<LiveStreamer>> {
    let row = sqlx::query(&format!(
        "SELECT {STREAMER_COLUMNS} FROM livestreamers WHERE id = ?"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await
    .change_context(AppError::Unknown)?;
    row.as_ref().map(row_to_streamer).transpose()
}

pub async fn insert_streamer(
    pool: &ConnectionPool,
    mut streamer: LiveStreamer,
) -> AppResult<LiveStreamer> {
    let override_json = encode_json(&streamer.override_cfg);
    let opt_args = encode_json(&streamer.opt_args);
    let hooks_pre = encode_json(&streamer.preprocessor);
    let hooks_seg = encode_json(&streamer.segment_processor);
    let hooks_dl = encode_json(&streamer.downloaded_processor);
    let hooks_post = encode_json(&streamer.postprocessor);
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO livestreamers
            (url, remark, filename_prefix, format, \"override\", preprocessor, segment_processor,
             downloaded_processor, postprocessor, opt_args, recording_paused)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         RETURNING id",
    )
    .bind(&streamer.url)
    .bind(&streamer.remark)
    .bind(&streamer.filename_prefix)
    .bind(&streamer.format)
    .bind(override_json)
    .bind(hooks_pre)
    .bind(hooks_seg)
    .bind(hooks_dl)
    .bind(hooks_post)
    .bind(opt_args)
    .bind(if streamer.recording_paused { 1 } else { 0 })
    .fetch_one(pool)
    .await
    .change_context(AppError::Unknown)?;
    streamer.id = Some(id);
    Ok(streamer)
}

pub async fn update_streamer(pool: &ConnectionPool, streamer: &LiveStreamer) -> AppResult<u64> {
    let id = streamer
        .id
        .ok_or_else(|| error_stack::Report::new(AppError::custom("streamer id required")))?;
    let override_json = encode_json(&streamer.override_cfg);
    let opt_args = encode_json(&streamer.opt_args);
    let hooks_pre = encode_json(&streamer.preprocessor);
    let hooks_seg = encode_json(&streamer.segment_processor);
    let hooks_dl = encode_json(&streamer.downloaded_processor);
    let hooks_post = encode_json(&streamer.postprocessor);
    let rows = sqlx::query(
        "UPDATE livestreamers SET
            url = ?, remark = ?, filename_prefix = ?, format = ?, \"override\" = ?,
            preprocessor = ?, segment_processor = ?, downloaded_processor = ?, postprocessor = ?,
            opt_args = ?
         WHERE id = ?",
    )
    .bind(&streamer.url)
    .bind(&streamer.remark)
    .bind(&streamer.filename_prefix)
    .bind(&streamer.format)
    .bind(override_json)
    .bind(hooks_pre)
    .bind(hooks_seg)
    .bind(hooks_dl)
    .bind(hooks_post)
    .bind(opt_args)
    .bind(id)
    .execute(pool)
    .await
    .change_context(AppError::Unknown)?
    .rows_affected();
    Ok(rows)
}

pub async fn delete_streamer(pool: &ConnectionPool, id: i64) -> AppResult<Option<LiveStreamer>> {
    let existing = get_streamer(pool, id).await?;
    sqlx::query("DELETE FROM livestreamers WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await
        .change_context(AppError::Unknown)?;
    Ok(existing)
}

pub async fn set_paused(pool: &ConnectionPool, id: i64, paused: bool) -> AppResult<u64> {
    let rows = sqlx::query("UPDATE livestreamers SET recording_paused = ? WHERE id = ?")
        .bind(if paused { 1 } else { 0 })
        .bind(id)
        .execute(pool)
        .await
        .change_context(AppError::Unknown)?
        .rows_affected();
    Ok(rows)
}

pub fn room_config(state: &ServiceRegister, streamer: &LiveStreamer) -> Config {
    let global = state.config.read().unwrap().clone();
    apply_override(&global, streamer.override_cfg.as_ref())
}

pub fn validate_room(state: &ServiceRegister, streamer: &LiveStreamer) -> Result<(), String> {
    let url = streamer.url.trim();
    if url.is_empty() {
        return Err("url must not be empty".into());
    }
    if !state.managers.plugin_matches(url) {
        return Err("Not supported url".into());
    }
    let global = state.config.read().unwrap().clone();
    crate::server::config::validate_override(&global, streamer.override_cfg.as_ref())?;
    Ok(())
}
