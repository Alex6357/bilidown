use crate::server::config::DanmakuAssSettings;
use bilidown_danmaku_factory::ConvertStats;
use bilidown_danmaku_factory::limits::{MAX_XML_BYTES, NORMALIZED_FOOTER, NORMALIZED_HEADER};
use quick_xml::Reader;
use quick_xml::events::Event;
use std::io::Cursor;
use std::path::Path;
use std::time::Duration;

const CONVERT_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
struct Comment {
    elapsed_ms: i64,
    mode: u32,
    size: u32,
    color: u32,
    text: String,
}

fn parse_comments(xml: &str) -> Result<Vec<Comment>, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().check_end_names = true;
    let mut buffer = Vec::new();
    let mut comments = Vec::new();
    let mut current: Option<(Comment, bool)> = None;

    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|e| format!("invalid danmaku XML: {e}"))?;
        match event {
            Event::Start(start) if start.name().as_ref() == b"d" => {
                let comment = parse_d_attributes(&start)?;
                current = Some((comment, true));
            }
            Event::Empty(start) if start.name().as_ref() == b"d" => {
                // 空弹幕不参与 ASS 排版
                let _ = parse_d_attributes(&start)?;
            }
            Event::Text(text) => {
                if let Some((comment, _)) = &mut current {
                    let decoded = text
                        .unescape()
                        .map_err(|e| format!("invalid escaped text in danmaku XML: {e}"))?;
                    comment.text.push_str(&decoded);
                }
            }
            Event::End(end) if end.name().as_ref() == b"d" => {
                if let Some((comment, _)) = current.take() {
                    comments.push(comment);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(comments)
}

fn parse_d_attributes(start: &quick_xml::events::BytesStart<'_>) -> Result<Comment, String> {
    let mut p = None;
    for attr in start.attributes() {
        let attr = attr.map_err(|e| format!("invalid danmaku XML attribute: {e}"))?;
        if attr.key.as_ref() == b"p" {
            let value = attr
                .unescape_value()
                .map_err(|e| format!("invalid danmaku p attribute: {e}"))?;
            p = Some(value.into_owned());
            break;
        }
    }
    let p = p.ok_or_else(|| "danmaku <d> element missing p attribute".to_string())?;
    let fields: Vec<&str> = p.split(',').collect();
    if fields.len() < 4 {
        return Err("danmaku p attribute has too few fields".into());
    }
    let seconds: f64 = fields[0]
        .trim()
        .parse()
        .map_err(|_| "invalid danmaku time".to_string())?;
    if !seconds.is_finite() || !(0.0..=1_000_000_000.0).contains(&seconds) {
        return Err("invalid danmaku time".into());
    }
    let mode: u32 = fields[1]
        .trim()
        .parse()
        .map_err(|_| "invalid danmaku mode".to_string())?;
    let size: u32 = fields[2]
        .trim()
        .parse()
        .map_err(|_| "invalid danmaku size".to_string())?;
    let color: u32 = fields[3]
        .trim()
        .parse()
        .map_err(|_| "invalid danmaku color".to_string())?;
    if !(1..=9).contains(&mode) || !(1..=1000).contains(&size) || color > 0xffffff {
        return Err("danmaku mode/size/color out of range".into());
    }
    Ok(Comment {
        elapsed_ms: (seconds * 1000.0).round() as i64,
        mode,
        size,
        color,
        text: String::new(),
    })
}

fn escape_xml_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn normalize(comments: &[Comment]) -> String {
    let mut xml = String::with_capacity(
        NORMALIZED_HEADER.len() + NORMALIZED_FOOTER.len() + comments.len() * 64,
    );
    xml.push_str(NORMALIZED_HEADER);
    for comment in comments {
        xml.push_str(&format!(
            "<d p=\"{:.3},{},{},{},0,0,0,0\">{}</d>\n",
            comment.elapsed_ms as f64 / 1000.0,
            comment.mode,
            comment.size,
            comment.color,
            escape_xml_text(&comment.text),
        ));
    }
    xml.push_str(NORMALIZED_FOOTER);
    xml
}

fn convert_blocking(
    xml_path: &Path,
    ass_path: &Path,
    settings: &DanmakuAssSettings,
) -> Result<ConvertStats, String> {
    let metadata = std::fs::metadata(xml_path)
        .map_err(|e| format!("cannot read danmaku XML {}: {e}", xml_path.display()))?;
    if metadata.len() > MAX_XML_BYTES {
        return Err("danmaku XML exceeds size limit".into());
    }
    let xml = std::fs::read_to_string(xml_path)
        .map_err(|e| format!("cannot read danmaku XML {}: {e}", xml_path.display()))?;
    let comments = parse_comments(&xml)?;
    let normalized = normalize(&comments);
    let options = settings.to_convert_options();
    let mut output = Vec::new();
    let stats = bilidown_danmaku_factory::convert_normalized_xml_to_writer(
        Cursor::new(normalized.into_bytes()),
        &mut output,
        &options,
    )
    .map_err(|e| e.to_string())?;

    let parent = ass_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let file_name = ass_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "invalid ASS output path".to_string())?;
    let temp = tempfile::Builder::new()
        .prefix(&format!(".{file_name}."))
        .suffix(".part")
        .tempfile_in(parent)
        .map_err(|e| format!("cannot create temporary ASS file: {e}"))?;
    std::fs::write(temp.path(), &output).map_err(|e| e.to_string())?;
    if ass_path.exists() {
        std::fs::remove_file(ass_path).map_err(|e| e.to_string())?;
    }
    temp.persist(ass_path)
        .map_err(|e| format!("cannot publish ASS file: {}", e.error))?;
    Ok(stats)
}

pub async fn generate_ass_from_xml(
    xml_path: &Path,
    ass_path: &Path,
    settings: DanmakuAssSettings,
) -> Result<ConvertStats, String> {
    let xml_path = xml_path.to_path_buf();
    let ass_path = ass_path.to_path_buf();
    tokio::time::timeout(
        CONVERT_TIMEOUT,
        tokio::task::spawn_blocking(move || convert_blocking(&xml_path, &ass_path, &settings)),
    )
    .await
    .map_err(|_| "danmaku ASS conversion timed out".to_string())?
    .map_err(|e| format!("danmaku ASS conversion task failed: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::config::DanmakuAssSettings;

    #[test]
    fn parses_standard_and_ignores_detail_raw_content() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><i recording_start_time_ms="1">
<d p="1.500,1,25,16777215,0,0,123,0" raw="{&quot;huge&quot;:true}" user="alice">hello &amp; bye</d>
<s timestamp="1" uid="1">gift</s>
<o timestamp="1" raw="{&quot;raw&quot;}"/>
</i>"#;
        let comments = parse_comments(xml).unwrap();
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].text, "hello & bye");
        assert_eq!(comments[0].elapsed_ms, 1500);
    }

    #[tokio::test]
    async fn generates_ass_from_xml() {
        let dir = tempfile::tempdir().unwrap();
        let xml = dir.path().join("test.xml");
        let ass = dir.path().join("test.ass");
        std::fs::write(
            &xml,
            r#"<?xml version="1.0" encoding="UTF-8"?><i>
<d p="0.500,1,25,16777215,0,0,123,0">hello</d>
</i>"#,
        )
        .unwrap();
        let stats = generate_ass_from_xml(&xml, &ass, DanmakuAssSettings::default())
            .await
            .unwrap();
        assert!(stats.danmaku_count >= 1);
        let content = std::fs::read_to_string(&ass).unwrap();
        assert!(content.contains("hello"));
    }
}
