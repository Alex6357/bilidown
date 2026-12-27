use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 直播间/主播信息，用于文件名模板和场次表。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamerInfo {
    pub name: String,
    pub url: String,
    pub title: String,
    pub date: DateTime<Utc>,
}

impl StreamerInfo {
    pub fn new(
        name: impl Into<String>,
        url: impl Into<String>,
        title: impl Into<String>,
        date: DateTime<Utc>,
    ) -> Self {
        Self {
            name: name.into(),
            url: url.into(),
            title: title.into(),
            date,
        }
    }
}

impl Default for StreamerInfo {
    fn default() -> Self {
        Self {
            name: String::new(),
            url: String::new(),
            title: String::new(),
            date: DateTime::<Utc>::from_timestamp(0, 0).unwrap_or_else(Utc::now),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HookStep {
    Run {
        run: String,
        #[serde(default, skip_serializing_if = "is_false")]
        json: bool,
    },
    Move {
        mv: String,
    },
    Copy {
        copy: String,
    },
    Remux {
        remux: String,
    },
    Remove(String),
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LiveStreamer {
    pub id: Option<i64>,
    pub url: String,
    pub remark: String,
    pub filename_prefix: Option<String>,
    pub format: Option<String>,
    #[serde(rename = "override")]
    pub override_cfg: Option<Value>,
    pub preprocessor: Option<Vec<HookStep>>,
    pub segment_processor: Option<Vec<HookStep>>,
    pub downloaded_processor: Option<Vec<HookStep>>,
    pub postprocessor: Option<Vec<HookStep>>,
    pub opt_args: Option<Value>,
    pub recording_paused: bool,
}

impl Default for LiveStreamer {
    fn default() -> Self {
        Self {
            id: None,
            url: String::new(),
            remark: String::new(),
            filename_prefix: None,
            format: None,
            override_cfg: None,
            preprocessor: None,
            segment_processor: None,
            downloaded_processor: None,
            postprocessor: None,
            opt_args: None,
            recording_paused: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentState {
    Recording,
    Finished,
    Missing,
    Deleted,
    PendingDelete,
}

impl SegmentState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Finished => "finished",
            Self::Missing => "missing",
            Self::Deleted => "deleted",
            Self::PendingDelete => "pending_delete",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "recording" => Self::Recording,
            "finished" => Self::Finished,
            "deleted" => Self::Deleted,
            "pending_delete" => Self::PendingDelete,
            _ => Self::Missing,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SegmentRow {
    pub id: i64,
    pub session_id: i64,
    pub path: String,
    pub container: String,
    pub state: SegmentState,
    pub start_ms: i64,
    pub end_ms: Option<i64>,
    pub bytes: Option<i64>,
    pub danmaku_path: Option<String>,
    pub gap_before_ms: i64,
    pub recorded_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionSummary {
    pub id: i64,
    pub streamer_id: Option<i64>,
    pub streamer_name: String,
    pub url: String,
    pub title: String,
    pub date: DateTime<Utc>,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub segment_count: i64,
    pub bytes: i64,
}
