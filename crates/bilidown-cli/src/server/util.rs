use crate::server::models::StreamerInfo;
use chrono::{Duration, Local};
use regex::Regex;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::Duration as StdDuration;

pub use bilidown_core::downloader::live::media_ext_from_url;

/// 录制文件名模板。
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct Recorder {
    pub filename_prefix: Option<String>,
    pub streamer_info: StreamerInfo,
}

impl Recorder {
    pub fn new(filename_prefix: Option<String>, streamer_info: StreamerInfo) -> Self {
        Self {
            filename_prefix,
            streamer_info,
        }
    }

    fn raw_template(&self) -> String {
        if let Some(prefix) = &self.filename_prefix {
            self.template_with(prefix)
        } else {
            format!(
                "{}%Y-%m-%dT%H_%M_%S",
                escape_strftime(&self.streamer_info.name)
            )
        }
    }

    pub fn filename_template(&self) -> String {
        sanitize_filename(&self.raw_template())
    }

    fn template_with(&self, template: &str) -> String {
        template
            .replace("{streamer}", &escape_strftime(&self.streamer_info.name))
            .replace("{title}", &escape_strftime(&self.streamer_info.title))
            .replace("{url}", &escape_strftime(&self.streamer_info.url))
    }

    pub fn generate_filename_in(&self, dir: &Path, suffixes: &[&str]) -> String {
        let template = self.filename_template();
        let mut t = Local::now();
        let mut last = String::new();
        for attempt in 0..10_000u32 {
            let formatted = t.format(&template).to_string();
            let candidate = if attempt == 0 || formatted != last {
                formatted.clone()
            } else {
                format!("{formatted}_{attempt}")
            };
            if suffixes.iter().all(|suffix| {
                !dir.join(path_with_suffix(&candidate, suffix)).exists()
                    && !dir
                        .join(path_with_suffix(&candidate, &format!("{suffix}.part")))
                        .exists()
            }) {
                return candidate;
            }
            last = formatted;
            t += Duration::seconds(1);
        }
        format!("{}_{}", t.format(&template), std::process::id())
    }

    pub fn format_filename(&self) -> String {
        let template = self.filename_template();
        self.streamer_info
            .date
            .with_timezone(&Local)
            .format(&template)
            .to_string()
    }
}

pub fn path_with_suffix(base: &str, suffix: &str) -> PathBuf {
    let suffix = suffix.trim_start_matches('.');
    PathBuf::from(format!("{base}.{suffix}"))
}

pub(crate) fn escape_strftime(text: &str) -> String {
    text.replace('%', "%%")
}

pub(crate) fn sanitize_component(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => out.push('_'),
            c if c.is_control() => out.push('_'),
            _ => out.push(ch),
        }
    }
    let out = out.trim_end_matches([' ', '.']).to_string();
    if out.is_empty() { "_".to_string() } else { out }
}

pub(crate) fn sanitize_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => out.push('_'),
            c if c.is_control() => out.push('_'),
            _ => out.push(ch),
        }
    }
    let out = out.trim_end_matches([' ', '.']).to_string();
    if out.is_empty() { "_".to_string() } else { out }
}

/// 只有基名是 strftime 模板，用户配置的目录中的 `%` 是字面量。
pub(crate) fn template_in(dir: &Path, template: &str) -> PathBuf {
    if dir == Path::new(".") {
        return template.into();
    }
    Path::new(&dir.to_string_lossy().replace('%', "%%")).join(template)
}

pub fn danmaku_filename_template(filename_prefix: Option<&str>, name: &str) -> String {
    let name = escape_strftime(name);
    let template = filename_prefix
        .map(|prefix| prefix.replace("{streamer}", &name))
        .unwrap_or_else(|| format!("{}%Y-%m-%dT%H_%M_%S", name));
    sanitize_filename(&template)
}

/// 与 ffmpeg `-to` 接受的时长写法一致：`HH:MM:SS`、`MM:SS` 或秒数（可带小数）。
pub fn parse_segment_time(raw: &str) -> Option<StdDuration> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let parts: Vec<&str> = raw.split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [seconds] => ("0", "0", *seconds),
        [minutes, seconds] => ("0", *minutes, *seconds),
        [hours, minutes, seconds] => (*hours, *minutes, *seconds),
        _ => return None,
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let seconds_ok = seconds
        .split_once('.')
        .map_or(digits(seconds), |(whole, frac)| {
            digits(whole) && (frac.is_empty() || digits(frac))
        });
    if !digits(hours) || !digits(minutes) || !seconds_ok {
        return None;
    }
    let hours: u64 = hours.parse().ok()?;
    let minutes: u64 = minutes.parse().ok()?;
    let seconds: f64 = seconds.parse().ok()?;
    if parts.len() > 1 && (minutes >= 60 || seconds >= 60.0) {
        return None;
    }
    let whole = hours.checked_mul(3600)?.checked_add(minutes * 60)?;
    StdDuration::try_from_secs_f64(whole as f64 + seconds).ok()
}

pub fn construct_headers(hash_map: &HashMap<String, String>) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    for (key, value) in hash_map {
        let name =
            HeaderName::from_str(key).map_err(|e| format!("invalid header name {key:?}: {e}"))?;
        let value = HeaderValue::from_str(value)
            .map_err(|e| format!("invalid header value for {key:?}: {e}"))?;
        headers.insert(name, value);
    }
    Ok(headers)
}

pub async fn write_file_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        tokio::fs::create_dir_all(dir).await?;
    }
    let seq = NEXT_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let part = path.with_file_name(format!(".{file_name}.{}.{seq}.part", std::process::id()));
    if let Err(err) = tokio::fs::write(&part, bytes).await {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(err);
    }
    for attempt in 0..5u8 {
        match tokio::fs::rename(&part, path).await {
            Ok(()) => return Ok(()),
            Err(err)
                if cfg!(windows)
                    && attempt < 4
                    && (err.kind() == std::io::ErrorKind::PermissionDenied
                        || matches!(err.raw_os_error(), Some(5 | 32))) =>
            {
                tokio::time::sleep(StdDuration::from_millis(5 * u64::from(attempt + 1))).await;
            }
            Err(err) => {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(err);
            }
        }
    }
    if let Err(err) = tokio::fs::rename(&part, path).await {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(err);
    }
    Ok(())
}

pub fn redact_process_debug(cmd: &impl std::fmt::Debug) -> String {
    redact_secrets(&format!("{cmd:?}"))
}

pub fn redact_secrets(text: &str) -> String {
    let out = header_secret_re().replace_all(text, "$1=[redacted]");
    let out = flag_secret_re().replace_all(&out, "$1\" \"[redacted]\"");
    let out = assign_secret_re().replace_all(&out, "$1=[redacted]");
    oauth_secret_re()
        .replace_all(&out, "$1 [redacted]")
        .into_owned()
}

fn header_secret_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)\b(cookie|authorization)\s*[:=]\s*[^"\n]*"#).expect("header secret regex")
    })
}

fn flag_secret_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)(--?[\w-]*(?:password|passwd|token)[\w-]*)"\s+"[^"]*""#)
            .expect("flag secret regex")
    })
}

fn assign_secret_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)\b(SESSDATA|bili_jct|DedeUserID(?:__ckMd5)?|sessionid|auth-token|ttwid|__ac_nonce|passwd|password)\s*=\s*[^;\s,"]+"#,
        )
        .expect("assign secret regex")
    })
}

fn oauth_secret_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)\b(oauth)\s+[^\s"]+"#).expect("oauth secret regex"))
}

#[cfg(test)]
mod tests {
    use super::{parse_segment_time, path_with_suffix, redact_secrets};
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn segment_time_accepts_expected_forms() {
        let secs = |s: u64| Some(Duration::from_secs(s));
        assert_eq!(parse_segment_time("01:00:00"), secs(3600));
        assert_eq!(parse_segment_time("1:2:3"), secs(3723));
        assert_eq!(parse_segment_time("30:00"), secs(1800));
        assert_eq!(parse_segment_time("3600"), secs(3600));
        assert_eq!(parse_segment_time("1.5"), Some(Duration::from_millis(1500)));
        for invalid in [
            "",
            "abc",
            "90:00",
            "1:70:00",
            "01:00:00:00",
            "-1:00:00",
            "1h",
        ] {
            assert_eq!(parse_segment_time(invalid), None, "{invalid:?}");
        }
    }

    #[test]
    fn suffix_keeps_dots() {
        assert_eq!(
            path_with_suffix("Mr.Beast", "flv"),
            PathBuf::from("Mr.Beast.flv")
        );
    }

    #[test]
    fn redacts_cookie_headers() {
        let raw = r#""ffmpeg" "-headers" "Cookie: SESSDATA=abc123; bili_jct=def456\r\n" "-i" "https://cdn.example/live.flv""#;
        let redacted = redact_secrets(raw);
        assert!(!redacted.contains("abc123"));
        assert!(redacted.contains("Cookie=[redacted]"));
    }
}
