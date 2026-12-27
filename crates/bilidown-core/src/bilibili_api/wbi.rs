//! Pure Bilibili WBI signing helpers and cookie JSON parsing.

use serde_json::Value;
use std::collections::BTreeMap;

/// Standard Bilibili WBI mixin permutation table.
pub const MIXIN_KEY_ENC_TAB: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19, 29,
    28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4, 22, 25,
    54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

/// Extracts the stem key (e.g. `7cd084941338484aae1ad9425b84077c`) from a Bilibili WBI image URL.
pub fn extract_wbi_key_from_url(url: &str) -> Option<String> {
    let without_query = url.split(['?', '#']).next().unwrap_or(url).trim();
    let filename = without_query.rsplit('/').next()?;
    let stem = filename.split('.').next()?.trim();
    (!stem.is_empty()).then(|| stem.to_string())
}

/// Permutes `img_key + sub_key` with [`MIXIN_KEY_ENC_TAB`] and returns the first 32 characters.
pub fn create_mixin_key(img_key: &str, sub_key: &str) -> String {
    let combined: Vec<char> = img_key.chars().chain(sub_key.chars()).collect();
    MIXIN_KEY_ENC_TAB
        .iter()
        .take(32)
        .filter_map(|&idx| combined.get(idx).copied())
        .collect()
}

/// Filters Bilibili WBI disallowed characters: `!`, `'`, `(`, `)`, `*`.
pub fn sanitize_wbi_value(value: &str) -> String {
    value
        .chars()
        .filter(|c| !matches!(c, '!' | '\'' | '(' | ')' | '*'))
        .collect()
}

/// Builds the canonical percent-encoded query string used for both signing and sending WBI params.
pub fn build_wbi_query_string(params: &BTreeMap<String, String>) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Deterministically signs `params` with `mixin_key` and Unix timestamp `wts`,
/// returning a sorted map containing sanitized values plus `wts` and `w_rid`.
pub fn sign_wbi_params(
    params: &BTreeMap<String, String>,
    mixin_key: &str,
    wts: u64,
) -> BTreeMap<String, String> {
    let mut signed: BTreeMap<String, String> = params
        .iter()
        .map(|(k, v)| (k.clone(), sanitize_wbi_value(v)))
        .collect();
    signed.insert("wts".to_string(), wts.to_string());

    let query = build_wbi_query_string(&signed);
    let w_rid = crate::md5_hex(format!("{query}{mixin_key}").as_bytes());
    signed.insert("w_rid".to_string(), w_rid);
    signed
}

/// Builds a `Cookie` header string from raw `cookies.json` text.
pub fn parse_cookie_header_from_json(text: &str) -> Option<String> {
    let value: Value = serde_json::from_str(text).ok()?;
    if let Some(info) = value.get("cookie_info") {
        extract_cookie_header_from_value(info)
    } else {
        extract_cookie_header_from_value(&value)
    }
}

fn extract_cookie_header_from_value(value: &Value) -> Option<String> {
    let cookies = value.get("cookies").and_then(Value::as_array)?;
    let joined = cookies
        .iter()
        .filter_map(|cookie| {
            let name = cookie.get("name")?.as_str()?.trim();
            let val = cookie.get("value")?.as_str()?.trim();
            (!name.is_empty()).then(|| format!("{name}={val}"))
        })
        .collect::<Vec<_>>()
        .join("; ");
    (!joined.is_empty()).then_some(joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_deterministically() {
        let mut params = BTreeMap::new();
        params.insert("foo".to_string(), "bar!baz".to_string());
        let signed = sign_wbi_params(&params, "mixin", 1700000000);
        assert_eq!(signed["foo"], "barbaz");
        assert_eq!(signed["wts"], "1700000000");
        assert_eq!(signed["w_rid"].len(), 32);
    }

    #[test]
    fn parses_cookie_json() {
        let json = r#"{"cookie_info":{"cookies":[{"name":"SESSDATA","value":"abc"},{"name":"bili_jct","value":"def"}]}}"#;
        assert_eq!(
            parse_cookie_header_from_json(json).as_deref(),
            Some("SESSDATA=abc; bili_jct=def")
        );
    }
}
