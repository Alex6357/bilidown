use crate::server::downloader::DownloaderType;
use crate::server::util::{escape_strftime, parse_segment_time};
use bilidown_danmaku_factory::ConvertOptions;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MediaProxy(String);

impl MediaProxy {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for MediaProxy {
    fn from(value: String) -> Self {
        Self(value)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UserConfig {
    pub bili_cookie: Option<String>,
    pub bili_cookie_file: Option<PathBuf>,
}

impl Default for UserConfig {
    fn default() -> Self {
        Self {
            bili_cookie: None,
            bili_cookie_file: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DanmakuAssSettings {
    pub enabled: bool,
    pub width: u32,
    pub height: u32,
    pub display_area: f32,
    pub scroll_area: f32,
    pub scroll_time: f32,
    pub fix_time: f32,
    pub density: i32,
    pub line_spacing: i32,
    pub top_margin: i32,
    pub bottom_margin: i32,
    pub font_size: i32,
    pub font_size_strict: bool,
    pub font_size_norm: bool,
    pub font_name: String,
    pub opacity: u8,
    pub outline: f32,
    pub outline_blur: f32,
    pub outline_opacity: u8,
    pub shadow: f32,
    pub bold: bool,
    pub save_blocked: bool,
    pub block_mode: u32,
}

impl Default for DanmakuAssSettings {
    fn default() -> Self {
        let defaults = ConvertOptions::default();
        Self {
            enabled: true,
            width: defaults.width,
            height: defaults.height,
            display_area: defaults.display_area,
            scroll_area: defaults.scroll_area,
            scroll_time: defaults.scroll_time,
            fix_time: defaults.fix_time,
            density: defaults.density,
            line_spacing: defaults.line_spacing,
            top_margin: defaults.top_margin,
            bottom_margin: defaults.bottom_margin,
            font_size: defaults.font_size,
            font_size_strict: defaults.font_size_strict,
            font_size_norm: defaults.font_size_norm,
            font_name: defaults.font_name,
            opacity: defaults.opacity,
            outline: defaults.outline,
            outline_blur: defaults.outline_blur,
            outline_opacity: defaults.outline_opacity,
            shadow: defaults.shadow,
            bold: defaults.bold,
            save_blocked: defaults.save_blocked,
            block_mode: defaults.block_mode,
        }
    }
}

impl DanmakuAssSettings {
    pub fn to_convert_options(&self) -> ConvertOptions {
        ConvertOptions {
            width: self.width,
            height: self.height,
            display_area: self.display_area,
            scroll_area: self.scroll_area,
            scroll_time: self.scroll_time,
            fix_time: self.fix_time,
            density: self.density,
            line_spacing: self.line_spacing,
            top_margin: self.top_margin,
            bottom_margin: self.bottom_margin,
            font_size: self.font_size,
            font_size_strict: self.font_size_strict,
            font_size_norm: self.font_size_norm,
            font_name: self.font_name.clone(),
            opacity: self.opacity,
            outline: self.outline,
            outline_blur: self.outline_blur,
            outline_opacity: self.outline_opacity,
            shadow: self.shadow,
            bold: self.bold,
            save_blocked: self.save_blocked,
            block_mode: self.block_mode,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub downloader: Option<DownloaderType>,
    pub proxy: Option<String>,
    pub mesio_media_proxy: Option<MediaProxy>,
    pub recording_dir: Option<String>,
    pub ffmpeg_path: Option<String>,
    pub file_size: Option<u64>,
    pub segment_time: Option<String>,
    pub filtering_threshold: u64,
    pub filename_prefix: Option<String>,
    pub segment_processor_parallel: Option<bool>,
    pub delay: u64,
    pub event_loop_interval: u64,
    pub checker_sleep: u64,
    pub pool1_size: u32,
    pub live_merge_minutes: u64,
    pub bilibili_danmaku: Option<bool>,
    pub bilibili_danmaku_raw: Option<bool>,
    pub bilibili_danmaku_detail: Option<bool>,
    pub bili_protocol: Option<String>,
    pub bili_cdn: Option<Vec<String>>,
    pub bili_cdn_fallback: Option<bool>,
    pub bili_force_source: Option<bool>,
    pub bili_replace_cn01: Option<Vec<String>>,
    pub bili_hls_transcode_timeout: Option<u64>,
    pub bili_anonymous_origin: Option<bool>,
    pub bili_liveapi: Option<String>,
    pub bili_fallback_api: Option<String>,
    pub bili_qn: Option<u32>,
    pub user: Option<UserConfig>,
    pub danmaku_ass: DanmakuAssSettings,
    pub loggers_level: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            downloader: None,
            proxy: None,
            mesio_media_proxy: None,
            recording_dir: None,
            ffmpeg_path: None,
            file_size: Some(2_621_440_000),
            segment_time: None,
            filtering_threshold: 20,
            filename_prefix: None,
            segment_processor_parallel: None,
            delay: 300,
            event_loop_interval: 30,
            checker_sleep: 10,
            pool1_size: 5,
            live_merge_minutes: 10,
            bilibili_danmaku: None,
            bilibili_danmaku_raw: None,
            bilibili_danmaku_detail: None,
            bili_protocol: None,
            bili_cdn: None,
            bili_cdn_fallback: None,
            bili_force_source: None,
            bili_replace_cn01: None,
            bili_hls_transcode_timeout: None,
            bili_anonymous_origin: None,
            bili_liveapi: None,
            bili_fallback_api: None,
            bili_qn: None,
            user: None,
            danmaku_ass: DanmakuAssSettings::default(),
            loggers_level: None,
        }
    }
}

impl Config {
    pub fn recording_root(&self) -> PathBuf {
        self.recording_dir
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn effective_proxy(&self) -> Option<&str> {
        self.proxy
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.pool1_size == 0 {
            return Err("pool1_size must be at least 1".into());
        }
        if let Some(raw) = self
            .segment_time
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            && parse_segment_time(raw).is_none()
        {
            return Err(format!("invalid segment_time: {raw}"));
        }
        if self.danmaku_ass.width == 0 || self.danmaku_ass.width > 16384 {
            return Err("danmaku_ass.width must be in 1..=16384".into());
        }
        if self.danmaku_ass.height == 0 || self.danmaku_ass.height > 16384 {
            return Err("danmaku_ass.height must be in 1..=16384".into());
        }
        Ok(())
    }
}

/// 把房间的 `override` JSON 深合并到全局配置上。
pub fn apply_override(base: &Config, override_cfg: Option<&Value>) -> Config {
    let Some(patch) = override_cfg else {
        return base.clone();
    };
    if !patch.is_object() {
        return base.clone();
    }
    let mut value = match serde_json::to_value(base) {
        Ok(value) => value,
        Err(_) => return base.clone(),
    };
    merge_json(&mut value, patch);
    serde_json::from_value(value).unwrap_or_else(|error| {
        tracing::warn!(%error, "房间 override 配置无效，已回退全局配置");
        base.clone()
    })
}

fn merge_json(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(target), Value::Object(patch)) => {
            for (key, value) in patch {
                if let Some(current) = target.get_mut(key)
                    && !value.is_null()
                {
                    merge_json(current, value);
                } else {
                    target.insert(key.clone(), value.clone());
                }
            }
        }
        (target, patch) => *target = patch.clone(),
    }
}

pub fn validate_override(base: &Config, override_cfg: Option<&Value>) -> Result<(), String> {
    let Some(patch) = override_cfg else {
        return Ok(());
    };
    if !patch.is_object() {
        return Err("override must be a JSON object".into());
    }
    let mut value = serde_json::to_value(base).map_err(|e| e.to_string())?;
    merge_json(&mut value, patch);
    let merged: Config =
        serde_json::from_value(value).map_err(|e| format!("invalid override: {e}"))?;
    merged.validate()
}

/// 用于日志/文件名时对 streamer 名称等做 `%` 转义（供 hooks 模板复用）。
pub fn escape_for_template(value: &str) -> String {
    escape_strftime(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn override_merges_fields_and_nested_ass_settings() {
        let base = Config::default();
        let merged = apply_override(
            &base,
            Some(&json!({
                "bili_qn": 400,
                "bilibili_danmaku": true,
                "danmaku_ass": { "width": 1280, "height": 720, "enabled": false },
                "proxy": "http://127.0.0.1:7890"
            })),
        );
        assert_eq!(merged.bili_qn, Some(400));
        assert_eq!(merged.bilibili_danmaku, Some(true));
        assert_eq!(merged.danmaku_ass.width, 1280);
        assert_eq!(merged.danmaku_ass.height, 720);
        assert!(!merged.danmaku_ass.enabled);
        assert_eq!(merged.danmaku_ass.font_size, base.danmaku_ass.font_size);
        assert_eq!(merged.proxy.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(base.bili_qn, None);
    }

    #[test]
    fn override_null_clears_optional_fields() {
        let base = Config::default();
        let merged = apply_override(&base, Some(&json!({ "file_size": null })));
        assert_eq!(merged.file_size, None);
    }

    #[test]
    fn validates_override_shape_and_types() {
        let base = Config::default();
        assert!(validate_override(&base, Some(&json!({ "bili_qn": 400 }))).is_ok());
        assert!(validate_override(&base, Some(&json!("not an object"))).is_err());
        assert!(validate_override(&base, Some(&json!({ "pool1_size": 0 }))).is_err());
    }
}
