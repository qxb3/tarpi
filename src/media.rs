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

/// Image extensions accepted for local files and remote image links.
const IMAGE_EXTENSIONS: [&str; 5] = [".png", ".jpg", ".jpeg", ".webp", ".gif"];

/// Whether an existing local path names a supported image (by extension or
/// by its magic bytes when the extension is missing or unusual).
pub(crate) fn is_image_path(path: &std::path::Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let lower = path.to_string_lossy().to_ascii_lowercase();
    if IMAGE_EXTENSIONS.iter().any(|ext| lower.ends_with(ext)) {
        return true;
    }
    let mut head = [0u8; 12];
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let n = f.read(&mut head).unwrap_or(0);
    detect_mime(&head[..n]).is_some()
}

/// Whether pasted text looks like a single image reference that should be
/// attached rather than pasted literally (a `data:image` URI, an image URL,
/// or an existing local image file path). Local paths may be quoted, use
/// `\ ` for spaces, be a `file://` URL or start with `~`.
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
        let path = lower.split(['?', '#']).next().unwrap_or(&lower);
        return IMAGE_EXTENSIONS.iter().any(|ext| path.ends_with(ext));
    }
    let path = local_path(t);
    if is_image_path(&path) {
        return true;
    }
    let decoded = crate::import::percent_decode(t);
    decoded != t && is_image_path(&crate::import::expand_path(&decoded))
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

/// Byte index just past the `>` closing a tag starting at `tag[0] == '<'`,
/// skipping `>` inside quoted attribute values. `None` when unclosed.
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (i, c) in tag.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '>' => return Some(i + 1),
            None => {}
        }
    }
    None
}

/// Value of attribute `name` on an HTML-ish opening tag. Attributes are
/// scanned left to right, respecting quoted values, so `data-src="..."` or
/// `src=` inside another attribute's value is not mistaken for `src`.
fn attr_value(tag: &str, name: &str) -> Option<String> {
    let mut i = 0usize;
    if tag.starts_with('<') {
        i = 1;
    }
    // Skip the element name.
    while i < tag.len() {
        let c = tag[i..].chars().next()?;
        if c.is_whitespace() || c == '>' || c == '/' {
            break;
        }
        i += c.len_utf8();
    }
    loop {
        while i < tag.len() {
            let c = tag[i..].chars().next()?;
            if c.is_whitespace() {
                i += c.len_utf8();
            } else {
                break;
            }
        }
        if i >= tag.len() {
            return None;
        }
        let first = tag[i..].chars().next()?;
        if first == '>' || first == '/' {
            return None;
        }
        let name_start = i;
        while i < tag.len() {
            let c = tag[i..].chars().next()?;
            if c.is_whitespace() || c == '=' || c == '>' || c == '/' {
                break;
            }
            i += c.len_utf8();
        }
        let attr_name = &tag[name_start..i];
        if attr_name.is_empty() {
            let c = tag[i..].chars().next()?;
            i += c.len_utf8();
            continue;
        }
        let mut j = i;
        while j < tag.len() {
            let c = tag[j..].chars().next()?;
            if c.is_whitespace() {
                j += c.len_utf8();
            } else {
                break;
            }
        }
        if j >= tag.len() || !tag[j..].starts_with('=') {
            if let Some(c) = tag[j..].chars().next() {
                if c == '>' || c == '/' {
                    return None;
                }
            }
            i = j;
            continue;
        }
        j += 1;
        while j < tag.len() {
            let c = tag[j..].chars().next()?;
            if c.is_whitespace() {
                j += c.len_utf8();
            } else {
                break;
            }
        }
        let value;
        if j >= tag.len() {
            value = String::new();
            i = j;
        } else {
            let first = tag[j..].chars().next()?;
            if first == '"' || first == '\'' {
                j += first.len_utf8();
                let start = j;
                let mut end = tag.len();
                while j < tag.len() {
                    let c = tag[j..].chars().next()?;
                    if c == first {
                        end = j;
                        j += c.len_utf8();
                        break;
                    }
                    j += c.len_utf8();
                }
                value = tag[start..end].to_string();
                i = j;
            } else {
                let start = j;
                while j < tag.len() {
                    let c = tag[j..].chars().next()?;
                    if c.is_whitespace() || c == '>' {
                        break;
                    }
                    j += c.len_utf8();
                }
                value = tag[start..j].to_string();
                i = j;
            }
        }
        if attr_name.eq_ignore_ascii_case(name) {
            return Some(value);
        }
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
            let Some(end_len) = tag_end(&text[start..]) else {
                break;
            };
            let end = start + end_len;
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
    if !meta.to_ascii_lowercase().contains(";base64") {
        return Err("only base64 data URIs are supported".to_string());
    }
    if data.len() > MAX_IMAGE_BYTES * 4 / 3 + 8 {
        return Err("image is too large".to_string());
    }
    let bytes = crate::base64::decode(data).ok_or_else(|| "bad base64 in data URI".to_string())?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("image is too large".to_string());
    }
    // Never trust a declared MIME alone: only bytes with a supported image
    // signature are sent to a model, and the detected type is authoritative.
    let mime = detect_mime(&bytes).ok_or_else(|| "not a supported image".to_string())?;
    Ok((mime.to_string(), bytes))
}

/// Decoded size of a standard base64 payload without allocating the bytes.
pub(crate) fn base64_decoded_len(data: &str) -> usize {
    let n = data.len();
    if n == 0 {
        return 0;
    }
    let pad = data
        .as_bytes()
        .iter()
        .rev()
        .take_while(|&&b| b == b'=')
        .count()
        .min(2);
    let full = (n / 4) * 3;
    let extra = match n % 4 {
        2 => 1,
        3 => 2,
        _ => 0,
    };
    full.saturating_add(extra).saturating_sub(pad)
}

/// Sniff the supported image formats from their leading bytes.
pub(crate) fn detect_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// A local image source as typed, escaped, quoted, `file://`, or `~`-prefixed.
pub(crate) fn local_path(src: &str) -> PathBuf {
    crate::import::expand_path(src)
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
    if !path.is_file() {
        let decoded = crate::import::percent_decode(src);
        if decoded != src {
            let candidate = crate::import::expand_path(&decoded);
            if candidate.is_file() {
                return load_local_path(&candidate);
            }
        }
    }
    load_local_path(&path)
}

/// Load one local image file, bounded to [`MAX_IMAGE_BYTES`].
pub(crate) fn load_local_path(path: &std::path::Path) -> Result<InlineMedia, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("image {}: {e}", path.display()))?;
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
    let mime = detect_mime(&bytes)
        .ok_or_else(|| "not a supported image".to_string())?
        .to_string();
    Ok(InlineMedia::new(mime, bytes))
}

/// Read at most `limit` bytes of a local file (used for text attachments).
pub(crate) fn read_bounded(
    path: &std::path::Path,
    limit: usize,
    what: &str,
) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{what} {}: {e}", path.display()))?;
    if let Ok(meta) = file.metadata() {
        if meta.len() as usize > limit {
            return Err("file is too large".to_string());
        }
    }
    let mut bytes = Vec::new();
    file.take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{what} read: {e}"))?;
    if bytes.len() > limit {
        return Err("file is too large".to_string());
    }
    Ok(bytes)
}

fn ip_blocked(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (64..=127).contains(&o[1]))
                || (o[0] == 198 && (18..=19).contains(&o[1]))
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6.is_multicast()
                || v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| ip_blocked(IpAddr::V4(v4)))
        }
    }
}

/// Why a remote source must not be fetched (private/loopback address, bad
/// scheme or unresolvable host); `None` when it is safe to request.
async fn remote_block_reason(src: &str) -> Option<String> {
    let url = reqwest::Url::parse(src).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return Some("only http(s) image URLs are supported".to_string());
    }
    let host = url.host_str()?.to_string();
    let lower = host.to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
    {
        return Some(format!(
            "image URL host '{host}' is a private/loopback address"
        ));
    }
    let port = url.port_or_known_default().unwrap_or(80);
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if ip_blocked(ip) {
            return Some(format!(
                "image URL host '{host}' is a private/loopback address"
            ));
        }
        return None;
    }
    let lookup = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::net::lookup_host((host.as_str(), port)),
    )
    .await;
    match lookup {
        Ok(Ok(addrs)) => {
            let list: Vec<std::net::IpAddr> = addrs.map(|a| a.ip()).collect();
            if list.is_empty() {
                return Some(format!("image URL host '{host}' did not resolve"));
            }
            if list.iter().any(|ip| ip_blocked(*ip)) {
                return Some(format!(
                    "image URL host '{host}' resolves to a private address"
                ));
            }
            None
        }
        _ => Some(format!("image URL host '{host}' did not resolve")),
    }
}

/// Fetch a remote http(s) image (bounded size and time). Private, loopback and
/// link-local destinations are refused so card/lore text cannot probe a local
/// network; redirects are not followed.
pub async fn fetch_remote(http: &reqwest::Client, src: &str) -> Result<InlineMedia, String> {
    fetch_remote_inner(http, src, false).await
}

async fn fetch_remote_inner(
    http: &reqwest::Client,
    src: &str,
    allow_private: bool,
) -> Result<InlineMedia, String> {
    if !allow_private {
        if let Some(reason) = remote_block_reason(src).await {
            return Err(reason);
        }
    }
    let _ = http;
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("image HTTP client")
    });
    let mut resp = tokio::time::timeout(
        Duration::from_secs(15),
        client.get(src).header("User-Agent", "tarpi").send(),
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
    let mime = detect_mime(&bytes)
        .ok_or_else(|| "not a supported image".to_string())?
        .to_string();
    Ok(InlineMedia::new(mime, bytes))
}

/// Inline images in the outgoing chat messages according to the active
/// preset. Returns human-readable warnings for images that could not be
/// loaded or were over the limits; unsupported references stay as text.
///
/// Budgets (image count and total bytes) are allocated newest-first, so a long
/// chat keeps its latest pictures. Local filesystem paths are only read from
/// user messages, never from card, lorebook or preset prompt text.
pub fn inline_chat_messages(
    messages: &mut [ChatMsg],
    preset: Option<&Preset>,
    cache: Option<&HashMap<String, Result<InlineMedia, String>>>,
    vision: bool,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let media_inlining = preset.is_some_and(|p| p.media_inlining);
    if !vision && media_inlining {
        let has_markdown = messages
            .iter()
            .any(|m| !parse_images(&m.content).is_empty());
        if has_markdown {
            warnings.push(
                "image input is off for this connection; media was left as markdown text"
                    .to_string(),
            );
        }
    }
    // Prepared attachments are explicit user content: they are always sent
    // (and budgeted) regardless of the preset or connection vision switch.
    // Markdown images still follow the preset + vision settings.
    let inline_markdown = vision && media_inlining;
    let parsed: Vec<Vec<ImageMatch>> = if inline_markdown {
        messages
            .iter()
            .map(|m| parse_images(&m.content))
            .collect()
    } else {
        vec![Vec::new(); messages.len()]
    };
    let mut keep_att: Vec<Vec<bool>> = messages
        .iter()
        .map(|m| vec![false; m.attachments.len()])
        .collect();
    let mut chosen: Vec<Vec<Option<InlineMedia>>> =
        parsed.iter().map(|v| vec![None; v.len()]).collect();
    let mut count = 0usize;
    let mut total = 0usize;
    for mi in (0..messages.len()).rev() {
        // Existing prepared attachments and markdown images share the same
        // per-request budgets (newest first).
        for ai in (0..messages[mi].attachments.len()).rev() {
            let a = &messages[mi].attachments[ai];
            let bytes = base64_decoded_len(&a.data);
            let label = if a.alt.trim().is_empty() {
                "attachment".to_string()
            } else {
                a.alt.clone()
            };
            if bytes > MAX_IMAGE_BYTES {
                warnings.push(format!(
                    "image attachment skipped (over {} MB): {label}",
                    MAX_IMAGE_BYTES / (1024 * 1024)
                ));
                continue;
            }
            if count >= MAX_IMAGES {
                warnings.push(format!(
                    "image skipped (at most {MAX_IMAGES} images per request): {label}"
                ));
                continue;
            }
            if total + bytes > MAX_TOTAL_BYTES {
                warnings.push(format!(
                    "image skipped (over {} MB of images): {label}",
                    MAX_TOTAL_BYTES / (1024 * 1024)
                ));
                continue;
            }
            count += 1;
            total += bytes;
            keep_att[mi][ai] = true;
        }
        let Some(preset) = preset else {
            continue;
        };
        if !preset.media_inlining {
            continue;
        }
        let trusted_local = messages[mi].local_media_trusted && messages[mi].role == "user";
        for ii in (0..parsed[mi].len()).rev() {
            let im = &parsed[mi][ii];
            let remote = is_remote(&im.src);
            let data_uri = im.src.starts_with("data:");
            // A data: URI needs no filesystem access, so it is safe from any
            // prompt text; local file paths are only read from the user's own
            // messages.
            if !remote && !data_uri && !trusted_local {
                warnings.push(format!(
                    "local image skipped (local files are only inlined from user chat messages): {}",
                    im.src
                ));
                continue;
            }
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
                }
                Ok(media) if total + media.bytes > MAX_TOTAL_BYTES => {
                    warnings.push(format!(
                        "image skipped (over {} MB of images): {}",
                        MAX_TOTAL_BYTES / (1024 * 1024),
                        im.src
                    ));
                }
                Ok(media) => {
                    count += 1;
                    total += media.bytes;
                    chosen[mi][ii] = Some(media);
                }
                Err(e) => {
                    if !(remote && !preset.request_images) {
                        warnings.push(format!("image not inlined ({}): {e}", im.src));
                    }
                }
            }
        }
    }
    for mi in 0..messages.len() {
        if !messages[mi].attachments.is_empty() {
            let old = std::mem::take(&mut messages[mi].attachments);
            messages[mi].attachments = old
                .into_iter()
                .enumerate()
                .filter_map(|(i, a)| keep_att[mi][i].then_some(a))
                .collect();
        }
        if parsed[mi].is_empty() {
            continue;
        }
        let original = messages[mi].content.clone();
        let mut out = String::with_capacity(original.len());
        let mut last = 0usize;
        let mut attachments = Vec::new();
        for (ii, im) in parsed[mi].iter().enumerate() {
            out.push_str(&original[last..im.start]);
            if let Some(media) = &chosen[mi][ii] {
                let alt = im.alt.trim().replace(']', ")");
                if alt.is_empty() {
                    out.push_str("[image]");
                } else {
                    out.push_str(&format!("[image: {alt}]"));
                }
                attachments.push(MediaAttachment {
                    mime: media.mime.clone(),
                    data: media.base64.clone(),
                    alt: im.alt.clone(),
                });
            } else {
                out.push_str(&original[im.start..im.end]);
            }
            last = im.end;
        }
        out.push_str(&original[last..]);
        if !attachments.is_empty() {
            messages[mi].content = out;
            messages[mi].attachments.extend(attachments);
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
    fn data_uri_images_inline_from_any_prompt_text_but_local_paths_do_not() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        let uri = format!("data:image/png;base64,{}", crate::base64::encode(png));
        let preset = crate::preset::Preset::default();
        // Non-user text (card/preset/lorebook/assistant) still allows data URIs.
        let mut msgs = vec![ChatMsg {
            role: "system".into(),
            content: format!("card lore ![dot]({uri})"),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: false,
        }];
        let warns = inline_chat_messages(&mut msgs, Some(&preset), None, true);
        assert_eq!(msgs[0].attachments.len(), 1, "{warns:?}");
        assert!(msgs[0].content.contains("[image: dot]"));
        assert!(
            !msgs[0].content.contains("data:image"),
            "{}",
            msgs[0].content
        );

        // Local file paths remain refused outside trusted user history.
        let mut msgs = vec![ChatMsg {
            role: "system".into(),
            content: "![secret](/etc/passwd)".into(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: false,
        }];
        let warns = inline_chat_messages(&mut msgs, Some(&preset), None, true);
        assert!(msgs[0].attachments.is_empty());
        assert!(msgs[0].content.contains("/etc/passwd"));
        assert!(warns.iter().any(|w| w.contains("local image skipped")));
    }

    #[test]
    fn pasted_image_sources_are_recognized() {
        assert!(looks_like_image_source("https://example.test/a.png?x=1"));
        assert!(looks_like_image_source("data:image/png;base64,AAAA"));
        assert!(!looks_like_image_source("hello world"));
        assert!(!looks_like_image_source("https://example.test/page"));

        let dir = std::env::temp_dir().join(format!(
            "tarpi-media-paste-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let spaced_dir = dir.join("with space");
        std::fs::create_dir_all(&spaced_dir).unwrap();
        let path = spaced_dir.join("pic.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let raw = path.to_string_lossy().into_owned();
        assert!(looks_like_image_source(&raw), "raw path");
        assert!(
            looks_like_image_source(&format!("'{raw}'")),
            "single-quoted path"
        );
        assert!(
            looks_like_image_source(&format!("\"{raw}\"")),
            "double-quoted path"
        );
        assert!(
            looks_like_image_source(&raw.replace(' ', "\\ ")),
            "backslash-escaped path"
        );
        let uri = format!("file://{}", raw.replace(' ', "%20"));
        assert!(looks_like_image_source(&uri), "file URI");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pasted_image_paths_with_spaces_inline_from_user_messages() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-media-inline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let spaced = dir.join("my pictures");
        std::fs::create_dir_all(&spaced).unwrap();
        let path = spaced.join("shot one.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let preset = Preset::default();
        let angle = format!("![shot](<{}>)", path.display());
        let uri = format!("file://{}", path.display().to_string().replace(' ', "%20"));
        let mut msgs = vec![ChatMsg {
            role: "user".into(),
            content: format!("{angle} and ![uri]({uri})"),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: true,
        }];
        let warns = inline_chat_messages(&mut msgs, Some(&preset), None, true);
        assert!(warns.is_empty(), "{warns:?}");
        assert_eq!(msgs[0].attachments.len(), 2);
        assert!(msgs[0].content.contains("[image: shot]"));
        assert!(msgs[0].content.contains("[image: uri]"));
        let _ = std::fs::remove_dir_all(&dir);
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
            local_media_trusted: false,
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
            local_media_trusted: false,
        };
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(v["content"][1]["type"], "image_url");
        assert_eq!(
            v["content"][1]["image_url"]["url"],
            "data:image/png;base64,QUJD"
        );
    }

    #[tokio::test]
    async fn remote_private_and_loopback_hosts_are_blocked() {
        for url in [
            "http://127.0.0.1/a.png",
            "http://localhost/a.png",
            "http://10.0.0.5/a.png",
            "http://192.168.1.2/a.png",
            "http://169.254.169.254/latest",
            "http://[::1]/a.png",
            "file:///etc/passwd",
        ] {
            assert!(remote_block_reason(url).await.is_some(), "must block {url}");
        }
        assert!(remote_block_reason("https://93.184.216.34/a.png")
            .await
            .is_none());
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
        assert!(remote_block_reason(&url).await.is_some());
        let m = fetch_remote_inner(&http, &url, true).await.unwrap();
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
            local_media_trusted: false,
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
            local_media_trusted: true,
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
            local_media_trusted: false,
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
            local_media_trusted: false,
            ..msgs[0].clone()
        }];
        inline_chat_messages(&mut msgs, Some(&preset), None, true);
        assert!(msgs[0].attachments.is_empty());
        assert!(msgs[0].content.starts_with("![x]"));
    }
    #[test]
    fn local_files_are_only_read_from_user_messages() {
        let dir = std::env::temp_dir().join(format!("tarpi-media-sec-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pic.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let src = path.to_str().unwrap().to_string();
        let preset = Preset::default();
        let mut msgs = vec![
            ChatMsg {
                role: "system".into(),
                content: format!("card text ![x]({src})"),
                name: None,
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_error: false,
                attachments: Vec::new(),
                local_media_trusted: false,
            },
            ChatMsg {
                role: "user".into(),
                content: format!("my image ![mine]({src})"),
                name: None,
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_error: false,
                attachments: Vec::new(),
                local_media_trusted: true,
            },
        ];
        let warns = inline_chat_messages(&mut msgs, Some(&preset), None, true);
        assert!(
            msgs[0].attachments.is_empty(),
            "system/card file read blocked"
        );
        assert!(msgs[0].content.starts_with("card text ![x]("));
        assert!(warns
            .iter()
            .any(|w| w.contains("only inlined from user chat messages")));
        assert_eq!(msgs[1].attachments.len(), 1, "user image attaches");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_budget_is_allocated_newest_first() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        let uri = format!("data:image/png;base64,{}", crate::base64::encode(png));
        let preset = Preset::default();
        let mut msgs: Vec<ChatMsg> = (0..MAX_IMAGES + 1)
            .map(|i| ChatMsg {
                role: "user".into(),
                content: format!("![n{i}]({uri})"),
                name: None,
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_error: false,
                attachments: Vec::new(),
                local_media_trusted: true,
            })
            .collect();
        let warns = inline_chat_messages(&mut msgs, Some(&preset), None, true);
        assert!(
            msgs[0].attachments.is_empty(),
            "oldest image is over budget"
        );
        assert!(
            msgs[0].content.starts_with("![n0]("),
            "oldest stays markdown"
        );
        for (i, m) in msgs.iter().enumerate().skip(1) {
            assert_eq!(m.attachments.len(), 1, "newer image {i} is attached");
            assert!(m.content.contains(&format!("[image: n{i}]")));
        }
        assert!(warns.iter().any(|w| w.contains("at most")));
    }
    #[test]
    fn data_uri_images_require_a_supported_image_signature() {
        assert!(parse_data_uri("data:image/png;base64,AAAA").is_err());
        assert!(parse_data_uri("data:image/svg+xml;base64,PHN2Zy8+").is_err());
        let png = b"\x89PNG\r\n\x1a\nrest";
        let declared_wrong = format!(
            "data:image/jpeg;base64,{}",
            crate::base64::encode(png)
        );
        let (mime, bytes) = parse_data_uri(&declared_wrong).unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bytes, png);
    }

    #[test]
    fn explicit_attachments_obey_request_budget_and_survive_media_inlining_off() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        let att = MediaAttachment {
            mime: "image/png".into(),
            data: crate::base64::encode(png),
            alt: "shot".into(),
        };
        let msg = |attachments: Vec<MediaAttachment>| ChatMsg {
            role: "user".into(),
            content: "see".into(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments,
            local_media_trusted: true,
        };
        let mut msgs: Vec<ChatMsg> = (0..MAX_IMAGES + 1)
            .map(|_| msg(vec![att.clone()]))
            .collect();
        let warns = inline_chat_messages(&mut msgs, None, None, true);
        assert!(msgs[0].attachments.is_empty(), "oldest explicit image dropped");
        for m in msgs.iter().skip(1) {
            assert_eq!(m.attachments.len(), 1, "newest explicit images kept");
        }
        assert!(warns.iter().any(|w| w.contains("at most")));

        // Prepared attachments survive media_inlining and vision being off.
        let mut preset = Preset::default();
        preset.media_inlining = false;
        let mut medias = vec![msg(vec![att])];
        let warns = inline_chat_messages(&mut medias, Some(&preset), None, true);
        assert_eq!(medias[0].attachments.len(), 1);
        assert!(warns.is_empty());
        let warns = inline_chat_messages(&mut medias, Some(&preset), None, false);
        assert_eq!(medias[0].attachments.len(), 1);
        assert!(warns.is_empty());
    }

    #[test]
    fn percent_encoded_local_paths_load_for_inlining() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-media-pct-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("my shot.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let encoded = path.to_string_lossy().replace(' ', "%20");
        let loaded = load_sync(&encoded).unwrap();
        assert_eq!(loaded.mime, "image/png");
        let mut msgs = vec![ChatMsg {
            role: "user".into(),
            content: format!("![shot]({encoded})"),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_error: false,
            attachments: Vec::new(),
            local_media_trusted: true,
        }];
        let warns = inline_chat_messages(&mut msgs, Some(&Preset::default()), None, true);
        assert!(warns.is_empty(), "{warns:?}");
        assert_eq!(msgs[0].attachments.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn html_attributes_are_parsed_without_lookalike_matches() {
        let got = parse_images(
            "<img data-src=\"placeholder.png\" alt=\"src=fake.png > still alt\" src=\"real.png\">",
        );
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].src, "real.png");
        assert_eq!(got[0].alt, "src=fake.png > still alt");
        let got = parse_images("<img alt='cat' sRc=one.png>");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].src, "one.png");
        assert_eq!(got[0].alt, "cat");
        assert!(parse_images("<img data-src=\"placeholder.png\" alt=\"x\">").is_empty());
    }

    #[test]
    fn oversized_base64_data_uri_is_rejected_before_decoding() {
        let data = "!".repeat(MAX_IMAGE_BYTES * 4 / 3 + 16);
        let err = parse_data_uri(&format!("data:image/png;base64,{data}")).unwrap_err();
        assert_eq!(err, "image is too large");
    }
}
