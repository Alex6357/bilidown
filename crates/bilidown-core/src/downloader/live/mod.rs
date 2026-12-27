use async_trait::async_trait;
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

mod bilibili;
pub(crate) mod wbi;

pub use bilibili::Bilibili;

pub type LiveResult<T> = Result<T, LiveError>;

#[derive(Debug, thiserror::Error)]
pub enum LiveError {
    #[error("{0}")]
    Custom(String),
    #[error(transparent)]
    Reqwest(#[from] reqwest::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Header(#[from] reqwest::header::InvalidHeaderValue),
}

impl LiveError {
    pub fn custom(message: impl Into<String>) -> Self {
        Self::Custom(message.into())
    }
}

#[async_trait]
pub trait LivePlugin: Send + Sync {
    fn name(&self) -> &'static str;
    fn matches(&self, url: &str) -> bool;
    async fn check_stream(&self, request: LiveRequest) -> LiveResult<LiveStatus>;
}

#[derive(Debug, Clone)]
pub struct LiveRequest {
    pub client: Client,
    pub url: String,
    pub name: String,
    pub options: LiveOptions,
    pub credentials: LiveCredentials,
}

#[derive(Debug, Clone, Default)]
pub struct LiveOptions {
    pub bilibili: BilibiliOptions,
}

#[derive(Debug, Clone)]
pub struct BilibiliOptions {
    pub qn: u32,
    pub protocol: String,
    pub cdn: Vec<String>,
    pub cdn_fallback: bool,
    pub force_source: bool,
    pub replace_cn01: Vec<String>,
    pub hls_transcode_timeout: u64,
    pub anonymous_origin: bool,
    pub live_api: Option<String>,
    pub fallback_api: Option<String>,
    pub danmaku: bool,
    pub danmaku_raw: bool,
    pub danmaku_detail: bool,
}

impl Default for BilibiliOptions {
    fn default() -> Self {
        Self {
            qn: 25000,
            protocol: "stream".to_string(),
            cdn: Vec::new(),
            cdn_fallback: false,
            force_source: false,
            replace_cn01: Vec::new(),
            hls_transcode_timeout: 60,
            anonymous_origin: false,
            live_api: None,
            fallback_api: None,
            danmaku: false,
            danmaku_raw: false,
            danmaku_detail: false,
        }
    }
}

#[derive(Clone, Default)]
pub struct LiveCredentials {
    pub bilibili_cookie: Option<String>,
    pub bilibili_cookie_file: Option<PathBuf>,
}

impl std::fmt::Debug for LiveCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveCredentials")
            .field("has_bilibili_cookie", &self.bilibili_cookie.is_some())
            .field(
                "has_bilibili_cookie_file",
                &self.bilibili_cookie_file.is_some(),
            )
            .finish()
    }
}

#[cfg(test)]
mod credential_debug_tests {
    use super::LiveCredentials;
    use std::path::PathBuf;

    #[test]
    fn request_credential_debug_never_contains_secret_values_or_file_paths() {
        let secret = "fixture-private-credential";
        let path = PathBuf::from("/fixture/private/cookie.json");
        let credentials = LiveCredentials {
            bilibili_cookie: Some(secret.into()),
            bilibili_cookie_file: Some(path),
        };
        for text in [format!("{credentials:?}"), format!("{credentials:#?}")] {
            assert!(!text.contains(secret));
            assert!(!text.contains("/fixture/private"));
            assert!(text.contains("has_bilibili_cookie: true"));
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum LiveStatus {
    Live { stream: Box<LiveStream> },
    Offline,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveStream {
    pub name: String,
    pub url: String,
    pub title: String,
    pub date: DateTime<Utc>,
    pub live_cover_url: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    pub raw_stream_url: String,
    pub platform: String,
    pub stream_headers: HashMap<String, String>,
    pub suffix: String,
    pub danmaku: Option<DanmakuSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DanmakuSource {
    pub url: String,
    pub room_id: Option<String>,
    pub cookie: Option<String>,
    pub raw: bool,
    pub detail: bool,
}

pub fn builtin_plugins() -> Vec<Arc<dyn LivePlugin + Send + Sync>> {
    vec![Arc::new(Bilibili::new())]
}

pub fn media_ext_from_url(input: &str) -> Option<String> {
    fn clean_ext(val: &str) -> Option<String> {
        let ext = val
            .trim()
            .trim_matches(|c: char| !c.is_ascii_alphanumeric())
            .to_ascii_lowercase();
        matches!(ext.as_str(), "flv" | "ts" | "m3u8" | "mp4" | "m4s").then_some(ext)
    }

    if let Ok(url) = url::Url::parse(input) {
        if let Some(seg) = url.path_segments().and_then(|mut s| s.next_back())
            && let Some((_, ext)) = seg.rsplit_once('.')
            && let Some(ext) = clean_ext(ext)
        {
            return Some(ext);
        }

        let keys = ["format", "type", "ext", "filetype", "fmt"];
        if let Some(ext) = url.query_pairs().find_map(|(k, v)| {
            if keys.iter().any(|t| k.as_ref().eq_ignore_ascii_case(t)) {
                clean_ext(&v)
            } else {
                None
            }
        }) {
            return Some(ext);
        }

        return None;
    }

    let before_q = input.split('?').next().unwrap_or(input);
    if let Some((_, ext)) = before_q.rsplit_once('.') {
        return clean_ext(ext);
    }

    None
}
