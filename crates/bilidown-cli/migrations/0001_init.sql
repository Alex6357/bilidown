CREATE TABLE IF NOT EXISTS livestreamers (
    id INTEGER PRIMARY KEY,
    url TEXT NOT NULL UNIQUE,
    remark TEXT NOT NULL,
    filename_prefix TEXT,
    format TEXT,
    "override" TEXT,
    preprocessor TEXT,
    segment_processor TEXT,
    downloaded_processor TEXT,
    postprocessor TEXT,
    opt_args TEXT,
    recording_paused INTEGER NOT NULL DEFAULT 0 CHECK (recording_paused IN (0, 1))
);

CREATE TABLE IF NOT EXISTS configuration (
    id INTEGER PRIMARY KEY,
    key TEXT NOT NULL,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS stream_session_ids (
    id INTEGER PRIMARY KEY
);

CREATE TABLE IF NOT EXISTS stream_sessions (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    date DATETIME NOT NULL,
    streamer_id INTEGER REFERENCES livestreamers(id) ON DELETE SET NULL,
    started_at INTEGER,
    ended_at INTEGER
);

CREATE TABLE IF NOT EXISTS segments (
    id INTEGER PRIMARY KEY,
    session_id INTEGER NOT NULL REFERENCES stream_sessions(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    container TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('recording', 'finished', 'missing', 'deleted', 'pending_delete')),
    start_ms INTEGER NOT NULL DEFAULT 0,
    end_ms INTEGER,
    bytes INTEGER,
    danmaku_path TEXT,
    gap_before_ms INTEGER NOT NULL DEFAULT 0,
    recorded_at_ms INTEGER
);

CREATE INDEX IF NOT EXISTS idx_stream_sessions_streamer ON stream_sessions (streamer_id, id);
CREATE INDEX IF NOT EXISTS idx_segments_session ON segments (session_id, start_ms);
