//! Media inlining for preset chat requests.
//!
//! Images referenced in chat / prompt text (`![alt](src)` and `<img src=...>`)
//! can be turned into model-readable attachments instead of being display-only:
//! local files and `data:` URIs are always loadable when the active preset has
//! `media_inlining: true`; remote http(s) URLs are fetched only when the preset
//! also enables `request_images`. The provider request builders turn the
//! [`MediaAttachment`]s into OpenAI `image_url`, Anthropic `image` or Gemini
//! `inlineData` content parts.

use crate::preset::Preset;
use crate::prompt::ChatMsg;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

/// Largest single image sent inline.
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
/// Largest combined inline image payload per request.
pub const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
/// Most inline images per request.
pub const MAX_IMAGES: usize = 8;

/// Conservative estimate of prompt tokens added by one inlined image (OpenAI
/// low-detail images are ~85 tokens; this covers typical vision attachments
/// while remaining below the high-detail 765+ token range).
pub const IMAGE_TOKENS_ESTIMATE: usize = 256;

/// Estimated prompt tokens taken by all image attachments on `messages`.
pub fn attached_tokens(messages: &[ChatMsg]) -> usize {
    messages
        .iter()
        .map(|m| m.attachments.len())
        .sum::<usize>()
        .saturating_mul(IMAGE_TOKENS_ESTIMATE)
}

/// One image attachment attached to a chat message.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaAttachment {
    pub mime: String,
    /// Base64-encoded image bytes (no `data:` prefix).
    pub data: String,
    #[serde(default)]
    pub alt: String,
}

impl MediaAttachment {
    pub fn data_uri(&self) -> String {
        format!("data:{};base64,{}", self.mime, self.data)
    }
}

/// Loaded image bytes ready to attach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineMedia {
    pub mime: String,
    pub base64: String,
    pub bytes: usize,
}

impl InlineMedia {
    fn new(mime: String, bytes: Vec<u8>) -> InlineMedia {
        InlineMedia {
            mime,
            base64: crate::base64::encode(&bytes),
            bytes: bytes.len(),
        }
    }
}

/// One image reference found in message text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageMatch {
    pub start: usize,
    pub end: usize,
    pub src: String,
    pub alt: String,
}

pub fn is_remote(src: &str) -> bool {
    let l = src.trim().to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// Whether pasted text looks like a single image reference that should be
/// attached rather than pasted literally (a `data:image` URI, an image URL,
/// or an existing local image file path).
pub fn looks_like_image_source(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.contains('\n') || t.starts_with("![") || t.starts_with("<img") {
        return false;
    }
    if t.starts_with("data:image/") {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    if is_remote(t) {
        let path = lower.split('?').next().unwrap_or(&lower);
        return [".png", ".jpg", ".jpeg", ".webp", ".gif"]
            .iter()
            .any(|ext| path.ends_with(ext));
    }
    let path = local_path(t);
    if !path.is_file() {
        return false;
    }
    let ext_ok = [".png", ".jpg", ".jpeg", ".webp", ".gif"]
        .iter()
        .any(|ext| lower.ends_with(ext));
    if ext_ok {
        return true;
    }
    let mut head = [0u8; 12];
    let Ok(mut f) = std::fs::File::open(&path) else {
        return false;
    };
    let n = f.read(&mut head).unwrap_or(0);
    detect_mime(&head[..n]).is_some()
}

fn find_ci(hay: &str, needle: &str, from: usize) -> Option<usize> {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || from + n.len() > h.len() {
        return None;
    }
    for i in from..=h.len() - n.len() {
        if h[i..i + n.len()].eq_ignore_ascii_case(n) {
            return Some(i);
        }
    }
    None
}

fn attr_value(tag: &str, name: &str) -> Option<String> {
    let mut from = 0usize;
    loop {
        let pos = find_ci(tag, name, from)?;
        let before_ok = pos == 0 || !tag.as_bytes()[pos - 1].is_ascii_alphanumeric();
        let mut j = pos + name.len();
        while j < tag.len() && tag.as_bytes()[j].is_ascii_whitespace() {
            j += 1;
        }
        if before_ok && tag[j..].starts_with('=') {
            let rest = tag[j + 1..].trim_start();
            let mut chars = rest.chars();
            let val = match chars.next() {
                Some('"') => rest[1..].split('"').next().unwrap_or("").to_string(),
                Some('\'') => rest[1..].split('\'').next().unwrap_or("").to_string(),
                _ => rest
                    .split(|c: char| c.is_whitespace() || c == '>')
                    .next()
                    .unwrap_or("")
                    .to_string(),
            };
            return Some(val);
        }
        from = pos + name.len();
    }
}

/// Find markdown and HTML image references in `text`, in document order.
pub fn parse_images(text: &str) -> Vec<ImageMatch> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < text.len() {
        let md = text[pos..].find("![").map(|i| pos + i);
        let html = find_ci(text, "<img", pos);
        let start = match (md, html) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => break,
        };
        if start == md.unwrap_or(usize::MAX) {
            // ![alt](src)
            let alt_start = start + 2;
            let Some(alt_rel) = text[alt_start..].find(']') else {
                pos = alt_start;
                continue;
            };
            let alt_end = alt_start + alt_rel;
            let paren = alt_end + 1;
            if !text[paren..].starts_with('(') {
                pos = paren;
                continue;
            }
            let inner_start = paren + 1;
            let Some(close_rel) = text[inner_start..].find(')') else {
                break;
            };
            let close = inner_start + close_rel;
            let inner = text[inner_start..close].trim();
            let src = if let Some(rest) = inner.strip_prefix('<') {
                rest.split('>').next().unwrap_or("").trim().to_string()
            } else {
                inner
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string()
            };
            let alt = text[alt_start..alt_end].trim().to_string();
            if !src.is_empty() {
                out.push(ImageMatch {
                    start,
                    end: close + 1,
                    src,
                    alt,
                });
                pos = close + 1;
            } else {
                pos = close + 1;
            }
        } else {
            // <img ...>
            let Some(end_rel) = text[start + 1..].find('>') else {
                break;
            };
            let end = start + 1 + end_rel + 1;
            let tag = &text[start..end];
            if let Some(src) = attr_value(tag, "src").filter(|s| !s.trim().is_empty()) {
                let alt = attr_value(tag, "alt").unwrap_or_default();
                out.push(ImageMatch {
                    start,
                    end,
                    src: src.trim().to_string(),
                    alt: alt.trim().to_string(),
                });
            }
            pos = end;
        }
    }
    out
}

fn parse_data_uri(src: &str) -> Result<(String, Vec<u8>), String> {
    let rest = src
        .strip_prefix("data:")
        .ok_or_else(|| "not a data URI".to_string())?;
    let (meta, data) = rest
        .split_once(',')
        .ok_or_else(|| "malformed data URI".to_string())?;
    let mime = meta
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !meta.to_ascii_lowercase().contains(";base64") {
        return Err("only base64 data URIs are supported".to_string());
    }
    let bytes = crate::base64::decode(data).ok_or_else(|| "bad base64 in data URI".to_string())?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("image is too large".to_string());
    }
    let mime = if mime.starts_with("image/") {
        mime
    } else {
        detect_mime(&bytes).ok_or_else(|| "not a supported image".to_string())?
    };
    Ok((mime, bytes))
}

fn detect_mime(bytes: &[u8]) -> Option<String> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png".to_string());
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg".to_string());
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif".to_string());
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp".to_string());
    }
    None
}

fn local_path(src: &str) -> PathBuf {
    if let Some(rest) = src.strip_prefix("file://") {
        return PathBuf::from(rest);
    }
    if let Some(rest) = src.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(src)
}

/// Load a local path or `data:` URI synchronously. Remote URLs are refused
/// here; use [`fetch_remote`] on the prompt worker.
pub fn load_sync(src: &str) -> Result<InlineMedia, String> {
    let src = src.trim();
    if src.is_empty() {
        return Err("empty image source".to_string());
    }
    if src.starts_with("data:") {
        let (mime, bytes) = parse_data_uri(src)?;
        return Ok(InlineMedia::new(mime, bytes));
    }
    if is_remote(src) {
        return Err("remote image not fetched".to_string());
    }
    let path = local_path(src);
    let file = std::fs::File::open(&path).map_err(|e| format!("image {}: {e}", path.display()))?;
    if let Ok(meta) = file.metadata() {
        if meta.len() as usize > MAX_IMAGE_BYTES {
            return Err("image is too large".to_string());
        }
    }
    let mut bytes = Vec::new();
    file.take((MAX_IMAGE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("image read: {e}"))?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("image is too large".to_string());
    }
    let mime = detect_mime(&bytes).ok_or_else(|| "not a supported image".to_string())?;
    Ok(InlineMedia::new(mime, bytes))
}

/// Fetch a remote http(s) image (bounded size and time).
pub async fn fetch_remote(http: &reqwest::Client, src: &str) -> Result<InlineMedia, String> {
    let mut resp = tokio::time::timeout(
        Duration::from_secs(15),
        http.get(src).header("User-Agent", "tarpi").send(),
    )
    .await
    .map_err(|_| "image fetch timed out".to_string())?
    .map_err(|e| format!("image fetch: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("image HTTP {}", resp.status()));
    }
    if let Some(len) = resp.content_length() {
        if len as usize > MAX_IMAGE_BYTES {
            return Err("image is too large".to_string());
        }
    }
    let mut bytes = Vec::new();
    loop {
        let next = tokio::time::timeout(Duration::from_secs(15), resp.chunk())
            .await
            .map_err(|_| "image fetch timed out".to_string())?;
        match next {
            Ok(Some(chunk)) => {
                if bytes.len() + chunk.len() > MAX_IMAGE_BYTES {
                    return Err("image is too large".to_string());
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(e) => return Err(format!("image fetch: {e}")),
        }
    }
    let mime = detect_mime(&bytes).ok_or_else(|| "not a supported image".to_string())?;
    Ok(InlineMedia::new(mime, bytes))
}

/// Inline images in the outgoing chat messages according to the active
/// preset. Returns human-readable warnings for images that could not be
/// loaded or were over the limits; unsupported references stay as text.
pub fn inline_chat_messages(
    messages: &mut [ChatMsg],
    preset: Option<&Preset>,
    cache: Option<&HashMap<String, Result<InlineMedia, String>>>,
    vision: bool,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let Some(preset) = preset else {
        return warnings;
    };
    if !preset.media_inlining {
        return warnings;
    }
    if !vision {
        let has_image = messages
            .iter()
            .any(|m| !parse_images(&m.content).is_empty());
        if has_image {
            warnings.push(
                "image input is off for this connection; media was left as markdown text"
                    .to_string(),
            );
        }
        return warnings;
    }
    let mut count = 0usize;
    let mut total = 0usize;
    for m in messages.iter_mut() {
        let matches = parse_images(&m.content);
        if matches.is_empty() {
            continue;
        }
        let original = m.content.clone();
        let mut out = String::with_capacity(original.len());
        let mut last = 0usize;
        let mut attachments = Vec::new();
        for im in matches {
            out.push_str(&original[last..im.start]);
            let remote = is_remote(&im.src);
            let loaded = if remote && !preset.request_images {
                Err("remote image skipped (request_images off)".to_string())
            } else if let Some(hit) = cache.and_then(|c| c.get(&im.src)) {
                hit.clone()
            } else if remote {
                Err("remote image not fetched".to_string())
            } else {
                load_sync(&im.src)
            };
            match loaded {
                Ok(_media) if count >= MAX_IMAGES => {
                    warnings.push(format!(
                        "image skipped (at most {MAX_IMAGES} images per request): {}",
                        im.src
                    ));
                    out.push_str(&original[im.start..im.end]);
                }
                Ok(media) if total + media.bytes > MAX_TOTAL_BYTES => {
                    warnings.push(format!(
                        "image skipped (over {} MB of images): {}",
                        MAX_TOTAL_BYTES / (1024 * 1024),
                        im.src
                    ));
                    out.push_str(&original[im.start..im.end]);
                }
                Ok(media) => {
                    count += 1;
                    total += media.bytes;
                    let alt = im.alt.trim().replace(']', ")");
                    if alt.is_empty() {
                        out.push_str("[image]");
                    } else {
                        out.push_str(&format!("[image: {alt}]"));
                    }
                    attachments.push(MediaAttachment {
                        mime: media.mime,
                        data: media.base64,
                        alt: im.alt,
                    });
                }
                Err(e) => {
                    if !(remote && !preset.request_images) {
                        warnings.push(format!("image not inlined ({}): {e}", im.src));
                    }
                    out.push_str(&original[im.start..im.end]);
                }
            }
            last = im.end;
        }
        out.push_str(&original[last..]);
        if !attachments.is_empty() {
            m.content = out;
            m.attachments = attachments;
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_markdown_and_html_images_in_order() {
        let text = "Hi ![cat](a.png) then <img alt=\"dog\" src='b.jpg'>!";
        let got = parse_images(text);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].src, "a.png");
        assert_eq!(got[0].alt, "cat");
        assert_eq!(got[1].src, "b.jpg");
        assert_eq!(got[1].alt, "dog");
    }

    #[test]
    fn data_uri_loads_and_detects_mime() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        let uri = format!("data:image/png;base64,{}", crate::base64::encode(png));
        let m = load_sync(&uri).unwrap();
        assert_eq!(m.mime, "image/png");
        assert_eq!(m.bytes, png.len());
    }

    #[test]
    fn pasted_image_sources_are_recognized() {
        assert!(looks_like_image_source("https://example.test/a.png?x=1"));
        assert!(looks_like_image_source("data:image/png;base64,AAAA"));
        assert!(!looks_like_image_source("hello world"));
        assert!(!looks_like_image_source("https://example.test/page"));
    }

    #[test]
    fn image_attachments_have_explicit_token_accounting() {
        let m = ChatMsg {
            role: "user".into(),
            content: "[image]".into(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: vec![
                MediaAttachment {
                    mime: "image/png".into(),
                    data: "QUJD".into(),
                    alt: "a".into(),
                },
                MediaAttachment {
                    mime: "image/png".into(),
                    data: "QUJD".into(),
                    alt: "b".into(),
                },
            ],
        };
        assert_eq!(attached_tokens(&[m]), 2 * IMAGE_TOKENS_ESTIMATE);
    }

    #[test]
    fn chat_msg_serializes_attachments_as_openai_image_parts() {
        let m = ChatMsg {
            role: "user".into(),
            content: "see [image: dot]".into(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: vec![MediaAttachment {
                mime: "image/png".into(),
                data: "QUJD".into(),
                alt: "dot".into(),
            }],
        };
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(v["content"][1]["type"], "image_url");
        assert_eq!(
            v["content"][1]["image_url"]["url"],
            "data:image/png;base64,QUJD"
        );
    }

    #[tokio::test]
    async fn remote_images_fetch_when_requested() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await;
            let body = b"\x89PNG\r\n\x1a\nrest";
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            sock.write_all(body).await.unwrap();
        });
        let http = crate::conn::build_client().unwrap();
        let url = format!("http://{addr}/dot.png");
        let m = fetch_remote(&http, &url).await.unwrap();
        assert_eq!(m.mime, "image/png");
        assert_eq!(m.base64, crate::base64::encode(b"\x89PNG\r\n\x1a\nrest"));
        server.await.unwrap();

        // With a preloaded cache and request_images on, the remote image is inlined.
        let mut preset = Preset::default();
        preset.request_images = true;
        let mut cache = HashMap::new();
        cache.insert(url.clone(), Ok(m));
        let mut msgs = vec![ChatMsg {
            role: "user".into(),
            content: format!("![remote]({url})"),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
        }];
        let warns = inline_chat_messages(&mut msgs, Some(&preset), Some(&cache), true);
        assert!(warns.is_empty(), "{warns:?}");
        assert_eq!(msgs[0].attachments.len(), 1);
        assert!(msgs[0].content.contains("[image: remote]"));
    }

    #[test]
    fn inlining_respects_media_switch_request_images_and_caps() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        let uri = format!("data:image/png;base64,{}", crate::base64::encode(png));
        let mut preset = Preset::default();
        let mut msgs = vec![ChatMsg {
            role: "user".into(),
            content: format!("look ![x]({uri}) and ![remote](https://example.test/a.png)"),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
        }];
        // Defaults: media_inlining true, request_images false.
        let warns = inline_chat_messages(&mut msgs, Some(&preset), None, true);
        assert_eq!(msgs[0].attachments.len(), 1);
        assert!(msgs[0].content.contains("[image: x]"));
        assert!(msgs[0].content.contains("![remote]"));
        assert!(warns.is_empty(), "{warns:?}");
        // vision off on the connection leaves markdown untouched with a warning.
        let mut msgs = vec![ChatMsg {
            role: "user".into(),
            content: format!("look ![x]({uri})"),
            attachments: Vec::new(),
            ..msgs[0].clone()
        }];
        let warns = inline_chat_messages(&mut msgs, Some(&preset), None, false);
        assert!(msgs[0].attachments.is_empty());
        assert!(msgs[0].content.starts_with("look ![x]("));
        assert!(warns.iter().any(|w| w.contains("image input is off")));
        // media_inlining off leaves everything untouched.
        preset.media_inlining = false;
        let mut msgs = vec![ChatMsg {
            role: "user".into(),
            content: format!("![x]({uri})"),
            attachments: Vec::new(),
            ..msgs[0].clone()
        }];
        inline_chat_messages(&mut msgs, Some(&preset), None, true);
        assert!(msgs[0].attachments.is_empty());
        assert!(msgs[0].content.starts_with("![x]"));
    }
}
