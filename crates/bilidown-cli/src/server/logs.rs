use axum::extract::Query;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::IntoResponse;
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

const INITIAL_TAIL_BYTES: u64 = 256 * 1024;
const INITIAL_TAIL_LINES: usize = 50;
const MAX_INCREMENTAL_BYTES: usize = 64 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const ALLOWED_FILES: &[&str] = &["ds_update.log", "download.log"];

#[derive(Debug, Deserialize)]
pub struct LogQuery {
    file: Option<String>,
}

pub async fn ws_logs(ws: WebSocketUpgrade, Query(query): Query<LogQuery>) -> impl IntoResponse {
    let file = query
        .file
        .as_deref()
        .filter(|name| ALLOWED_FILES.contains(name))
        .unwrap_or("ds_update.log")
        .to_string();
    ws.on_upgrade(move |socket| handle_logs(socket, file))
}

async fn handle_logs(socket: WebSocket, file: String) {
    let (mut sender, mut receiver) = socket.split();
    let path = PathBuf::from(&file);
    let mut offset = 0u64;

    if let Ok(metadata) = tokio::fs::metadata(&path).await {
        let len = metadata.len();
        let start = len.saturating_sub(INITIAL_TAIL_BYTES);
        if let Ok(mut file) = tokio::fs::File::open(&path).await {
            if file.seek(std::io::SeekFrom::Start(start)).await.is_ok() {
                let mut buffer = Vec::new();
                if file
                    .take(INITIAL_TAIL_BYTES + 1024)
                    .read_to_end(&mut buffer)
                    .await
                    .is_err()
                {
                    return;
                }
                let text = String::from_utf8_lossy(&buffer);
                let lines: Vec<&str> = text.lines().collect();
                let tail = &lines[lines.len().saturating_sub(INITIAL_TAIL_LINES)..];
                if !tail.is_empty()
                    && sender
                        .send(Message::Text(tail.join("\n").into()))
                        .await
                        .is_err()
                {
                    return;
                }
            }
        }
        offset = len;
    }

    loop {
        tokio::select! {
            _ = tokio::time::sleep(POLL_INTERVAL) => {
                let Ok(metadata) = tokio::fs::metadata(&path).await else { continue };
                let len = metadata.len();
                if len < offset {
                    offset = 0;
                    if sender.send(Message::Text("--- log file truncated ---".into())).await.is_err() {
                        break;
                    }
                }
                if len > offset {
                    let Ok(mut file) = tokio::fs::File::open(&path).await else { continue };
                    if file.seek(std::io::SeekFrom::Start(offset)).await.is_err() {
                        continue;
                    }
                    let mut buffer = Vec::new();
                    if file.take(MAX_INCREMENTAL_BYTES as u64).read_to_end(&mut buffer).await.is_err() {
                        continue;
                    }
                    offset += buffer.len() as u64;
                    if !buffer.is_empty() {
                        let text = String::from_utf8_lossy(&buffer).into_owned();
                        if sender.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
            message = receiver.next() => {
                match message {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
}
