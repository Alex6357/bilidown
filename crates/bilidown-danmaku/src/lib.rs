//! Bilibili live danmaku (chat) recording client.
//!
//! Connects to the Bilibili live danmaku WebSocket, decodes the binary
//! protocol (zlib/brotli + Protobuf gifts), and records messages into
//! Bilibili-compatible XML files (standard, raw and detail modes).
//!
//! # Example
//!
//! ```no_run
//! use bilidown_danmaku::{DanmakuRecorder, RecorderConfig};
//!
//! #[tokio::main]
//! async fn main() -> bilidown_danmaku::Result<()> {
//!     let config = RecorderConfig::new(
//!         "https://live.bilibili.com/12345",
//!         "/tmp/danmaku_%Y%m%d_%H%M%S"
//!     );
//!
//!     let recorder = DanmakuRecorder::new(config)?;
//!     let handle = recorder.start();
//!
//!     // ... do other work ...
//!
//!     // Stop recording
//!     handle.stop().await?;
//!     Ok(())
//! }
//! ```

pub mod client;
pub mod codec;
pub mod error;
pub mod message;
pub mod output;
pub mod protocols;

/// Ensures `rustls` has a process-wide default `CryptoProvider` (`ring`) installed
/// before constructing `reqwest` or `tokio-tungstenite` TLS clients.
pub fn ensure_rustls_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

// Re-exports
pub use client::{DanmakuRecorder, RecorderConfig, RecorderHandle};
pub use error::{DanmakuError, Result};
pub use message::{ChatMessage, DanmakuEvent, GiftMessage, GuardBuyMessage, SuperChatMessage};
pub use output::XmlWriter;
pub use protocols::{
    ConnectionInfo, DecodeResult, HeartbeatConfig, Platform, PlatformContext, create_platform,
};
