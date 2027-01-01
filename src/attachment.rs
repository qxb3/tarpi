//! Prepared draft attachments and their saved-message form.
//!
//! Pasting or dropping an image or file prepares it immediately (image bytes
//! decoded and base64-encoded, text files read as UTF-8) into a pending
//! attachment shown in the composer strip. On send the attachments are saved
//! on the user message's `extra.tarpi_attachments` and folded into every
//! prompt build: images become model-readable media parts (independent of the
//! markdown media-inlining switch), and text files are sent as labelled text
//! blocks. Transcript rendering shows the same attachments.

use crate::chat;
use crate::media;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Most attachments one draft message may carry.
pub const MAX_PENDING_ATTACHMENTS: usize = 8;
/// Largest text file attached from disk (images keep the media size cap).
pub const MAX_TEXT_FILE_BYTES: usize = 1024 * 1024;
/// Key under a message's `extra` object holding the saved attachments.
pub const EXTRA_KEY: &str = "tarpi_attachments";

/// How a file attachment's text is encoded in the prompt block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileEncoding {
    #[default]
    Text,
    Base64,
}

/// One prepared attachment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum StoredAttachment {
    /// Image bytes ready for the API (`data` is base64 without the prefix).
    Image {
        name: String,
        mime: String,
        data: String,
        #[serde(default)]
        alt: String,
    },
    /// UTF-8 text file, sent as a labelled fenced block in the prompt.
    File {
        name: String,
        #[serde(default)]
        mime: String,
        text: String,
        #[serde(default)]
        encoding: FileEncoding,
    },
}

impl StoredAttachment {
    pub fn kind_label(&self) -> &'static str {
        match self {
            StoredAttachment::Image { .. } => "image",
            StoredAttachment::File { .. } => "file",
        }
    }

    pub fn is_image(&self) -> bool {
        matches!(self, StoredAttachment::Image { .. })
    }

    pub fn name(&self) -> &str {
        match self {
            StoredAttachment::Image { name, .. } | StoredAttachment::File { name, .. } => name,
        }
    }

    /// The payload size used for the draft budget.
    pub fn payload_bytes(&self) -> usize {
        match self {
            StoredAttachment::Image { data, .. } => media::base64_decoded_len(data),
            StoredAttachment::File { text, .. } => text.len(),
        }
    }

    /// What the chat transcript shows after the message is sent.
    pub fn display_markdown(&self) -> String {
        match self {
            StoredAttachment::Image {
                name,
                mime,
                data,
                alt,
                ..
            } => {
                let alt = if alt.trim().is_empty() { name } else { alt };
                crate::attach::markdown_image(&format!("data:{};base64,{}", mime, data), alt)
            }
            StoredAttachment::File { name, .. } => format!("[file: {name}]"),
        }
    }
}

/// The attachments gathered for a draft message (shown above the input box).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PendingAttachments {
    items: Vec<StoredAttachment>,
    total_bytes: usize,
}

impl PendingAttachments {
    pub fn items(&self) -> &[StoredAttachment] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn push(&mut self, att: StoredAttachment) -> Result<(), String> {
        if self.items.len() >= MAX_PENDING_ATTACHMENTS {
            return Err(format!(
                "too many attachments (max {MAX_PENDING_ATTACHMENTS})"
            ));
        }
        let bytes = att.payload_bytes();
        if self.total_bytes.saturating_add(bytes) > media::MAX_TOTAL_BYTES {
            return Err(format!(
                "attachments are too large (max {} MB)",
                media::MAX_TOTAL_BYTES / (1024 * 1024)
            ));
        }
        self.total_bytes += bytes;
        self.items.push(att);
        Ok(())
    }

    pub fn remove(&mut self, index: usize) -> Option<StoredAttachment> {
        if index >= self.items.len() {
            return None;
        }
        let att = self.items.remove(index);
        self.total_bytes = self.total_bytes.saturating_sub(att.payload_bytes());
        Some(att)
    }

    pub fn pop(&mut self) -> Option<StoredAttachment> {
        let att = self.items.pop()?;
        self.total_bytes = self.total_bytes.saturating_sub(att.payload_bytes());
        Some(att)
    }

    pub fn take(&mut self) -> Vec<StoredAttachment> {
        self.total_bytes = 0;
        std::mem::take(&mut self.items)
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.total_bytes = 0;
    }
}

/// The JSON stored under `extra.tarpi_attachments`.
pub fn message_attachments(m: &chat::Message) -> Vec<StoredAttachment> {
    let Some(v) = m.get("extra").and_then(|e| e.get(EXTRA_KEY)).cloned() else {
        return Vec::new();
    };
    serde_json::from_value::<Vec<StoredAttachment>>(v).unwrap_or_default()
}

/// Save attachments on a message (removing the key when the list is empty).
pub fn set_message_attachments(m: &mut chat::Message, list: &[StoredAttachment]) {
    if list.is_empty() {
        if let Some(extra) = m
            .value_mut()
            .get_mut("extra")
            .and_then(|e| e.as_object_mut())
        {
            extra.remove(EXTRA_KEY);
        }
        return;
    }
    if !m
        .value()
        .get("extra")
        .is_some_and(serde_json::Value::is_object)
    {
        m.value_mut()["extra"] = serde_json::json!({});
    }
    if let Some(extra) = m
        .value_mut()
        .get_mut("extra")
        .and_then(|e| e.as_object_mut())
    {
        extra.insert(
            EXTRA_KEY.to_string(),
            serde_json::to_value(list).unwrap_or(serde_json::Value::Null),
        );
    }
}

/// Append attachments to a message's existing saved attachments.
pub fn append_message_attachments(m: &mut chat::Message, mut list: Vec<StoredAttachment>) {
    if list.is_empty() {
        return;
    }
    let mut existing = message_attachments(m);
    existing.append(&mut list);
    set_message_attachments(m, &existing);
}

/// Add stored file images (if any) to a prompt message and append text-file
/// blocks to its text. Only user messages are trusted to carry attachments.
pub fn fold_prompt_attachments(
    m: &chat::Message,
    base: String,
) -> (String, Vec<media::MediaAttachment>) {
    if !chat::is_user(m) {
        return (base, Vec::new());
    }
    let atts = message_attachments(m);
    if atts.is_empty() {
        return (base, Vec::new());
    }
    let mut mes = base;
    let mut media_out = Vec::new();
    for att in atts {
        match att {
            StoredAttachment::Image {
                name,
                mime,
                data,
                alt,
                ..
            } => {
                let label = if alt.trim().is_empty() { name } else { alt };
                if !mes.is_empty() && !mes.ends_with('\n') {
                    mes.push('\n');
                }
                mes.push_str(&format!("[image: {label}]"));
                media_out.push(media::MediaAttachment {
                    mime,
                    data,
                    alt: label,
                });
            }
            StoredAttachment::File {
                name,
                mime,
                text,
                encoding,
            } => {
                if !mes.is_empty() {
                    if !mes.ends_with('\n') {
                        mes.push('\n');
                    }
                    if !mes.ends_with("\n\n") {
                        mes.push('\n');
                    }
                }
                mes.push_str(&file_prompt_block(&name, &text, encoding, &mime));
            }
        }
    }
    (mes, media_out)
}

/// A labelled, fence-safe block for a file attachment.
pub fn file_prompt_block(name: &str, text: &str, encoding: FileEncoding, mime: &str) -> String {
    let fence = backtick_fence(text);
    let body = if encoding == FileEncoding::Text {
        text.trim_end_matches('\n')
    } else {
        text
    };
    let label = if encoding == FileEncoding::Base64 {
        let mime = if mime.trim().is_empty() {
            "application/octet-stream"
        } else {
            mime
        };
        format!("[Attached file: {name} ({mime}, base64)]")
    } else {
        format!("[Attached file: {name}]")
    };
    format!("{label}\n{fence}\n{body}\n{fence}")
}

fn backtick_fence(text: &str) -> String {
    let mut longest = 0usize;
    let mut run = 0usize;
    for c in text.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat((longest + 1).max(3))
}

/// The transcript representation of a message's saved attachments.
pub fn display_attachments(m: &chat::Message) -> String {
    let atts = message_attachments(m);
    atts.iter()
        .map(StoredAttachment::display_markdown)
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Append saved attachment display markup to a message's transcript text.
pub fn with_display_attachments(m: &chat::Message, base: &str) -> String {
    let atts = display_attachments(m);
    if atts.is_empty() {
        return base.to_string();
    }
    if base.trim().is_empty() {
        atts
    } else if base.ends_with("\n\n") {
        format!("{base}{atts}")
    } else if base.ends_with('\n') {
        format!("{base}\n{atts}")
    } else {
        format!("{base}\n\n{atts}")
    }
}

fn image_ext(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "img",
    }
}

fn with_image_ext(name: &str, mime: &str) -> String {
    if Path::new(name).extension().is_some() {
        name.to_string()
    } else {
        format!("{name}.{}", image_ext(mime))
    }
}

/// Prepare raw image bytes (clipboard screenshots, data URIs).
pub fn prepare_image_bytes(
    base_name: &str,
    bytes: &[u8],
    alt: &str,
) -> Result<StoredAttachment, String> {
    if bytes.is_empty() {
        return Err("image is empty".to_string());
    }
    if bytes.len() > media::MAX_IMAGE_BYTES {
        return Err(format!(
            "image is too large (max {} MB)",
            media::MAX_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    let mime = media::detect_mime(bytes)
        .ok_or_else(|| "image is not PNG, JPEG, WebP or GIF".to_string())?;
    let name = with_image_ext(base_name, mime);
    Ok(StoredAttachment::Image {
        name,
        mime: mime.to_string(),
        data: crate::base64::encode(bytes),
        alt: if alt.trim().is_empty() {
            base_name.to_string()
        } else {
            alt.to_string()
        },
    })
}

/// Prepare one local image file.
pub fn prepare_image_file(path: &Path) -> Result<StoredAttachment, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "image".to_string());
    let img = media::load_local_path(path)?;
    Ok(StoredAttachment::Image {
        alt: name.clone(),
        name,
        mime: img.mime,
        data: img.base64,
    })
}

/// Prepare a `data:image/...` URI.
pub fn prepare_image_data_uri(src: &str, alt: &str) -> Result<StoredAttachment, String> {
    let img = media::load_sync(src)?;
    let base = "pasted";
    let name = with_image_ext(base, &img.mime);
    Ok(StoredAttachment::Image {
        name,
        mime: img.mime,
        data: img.base64,
        alt: if alt.trim().is_empty() {
            "image".to_string()
        } else {
            alt.to_string()
        },
    })
}

/// Prepare a non-image text file as a UTF-8 file attachment.
pub fn prepare_text_file(path: &Path) -> Result<StoredAttachment, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "file".to_string());
    let bytes = media::read_bounded(path, MAX_TEXT_FILE_BYTES, "file").map_err(|e| {
        if e == "file is too large" {
            format!(
                "file {name} is too large (max {} KB)",
                MAX_TEXT_FILE_BYTES / 1024
            )
        } else {
            format!("file {name}: {e}")
        }
    })?;
    let lower = name.to_ascii_lowercase();
    let known_mime = if lower.ends_with(".json") {
        Some("application/json")
    } else if lower.ends_with(".md") || lower.ends_with(".markdown") {
        Some("text/markdown")
    } else if lower.ends_with(".csv") {
        Some("text/csv")
    } else if lower.ends_with(".txt") || lower.ends_with(".log") {
        Some("text/plain")
    } else {
        None
    };
    let (text, encoding, mime) = match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => (
            text,
            FileEncoding::Text,
            known_mime.unwrap_or("text/plain").to_string(),
        ),
        Err(e) => {
            let bytes = e.into_bytes();
            (
                crate::base64::encode(&bytes),
                FileEncoding::Base64,
                known_mime.unwrap_or("application/octet-stream").to_string(),
            )
        }
        Ok(text) => (
            crate::base64::encode(text.as_bytes()),
            FileEncoding::Base64,
            "application/octet-stream".to_string(),
        ),
    };
    Ok(StoredAttachment::File {
        name,
        mime,
        text,
        encoding,
    })
}

/// Prepare any existing path: images as images, other files as text.
pub fn prepare_path(path: &Path) -> Result<StoredAttachment, String> {
    if media::is_image_path(path) {
        prepare_image_file(path)
    } else {
        prepare_text_file(path)
    }
}

/// Result of preparing a pasted/dropped file list.
#[derive(Default)]
pub struct PreparedPaste {
    pub attachments: Vec<StoredAttachment>,
    pub errors: Vec<String>,
    /// Remote image URLs keep the legacy markdown destination behaviour.
    pub remote_markdown: Vec<String>,
}

/// Prepare every file/image from a classified drag-and-drop paste.
pub fn prepare_pasted(pasted: &crate::attach::Pasted) -> PreparedPaste {
    let mut out = PreparedPaste::default();
    let mut over = false;
    for img in &pasted.images {
        if media::is_remote(&img.src) {
            out.remote_markdown
                .push(crate::attach::markdown_image(&img.src, &img.alt));
            continue;
        }
        if out.attachments.len() >= MAX_PENDING_ATTACHMENTS {
            over = true;
            continue;
        }
        let res = if img.src.starts_with("data:") {
            prepare_image_data_uri(&img.src, &img.alt)
        } else {
            let literal = Path::new(&img.src);
            let path = if literal.is_file() {
                literal.to_path_buf()
            } else {
                crate::import::expand_existing_path(&img.src)
            };
            prepare_image_file(&path).map(|mut att| {
                if let StoredAttachment::Image { alt, .. } = &mut att {
                    if !img.alt.trim().is_empty() {
                        *alt = img.alt.clone();
                    }
                }
                att
            })
        };
        match res {
            Ok(att) => out.attachments.push(att),
            Err(e) => out.errors.push(e),
        }
    }
    for path in &pasted.files {
        if out.attachments.len() >= MAX_PENDING_ATTACHMENTS {
            over = true;
            continue;
        }
        match prepare_path(path) {
            Ok(att) => out.attachments.push(att),
            Err(e) => out.errors.push(e),
        }
    }
    if over {
        out.errors.push(format!(
            "too many attachments (max {MAX_PENDING_ATTACHMENTS})"
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-attachment-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn prepares_images_and_text_files_with_caps() {
        let dir = temp_dir("prep");
        let png = dir.join("shot.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let txt = dir.join("notes.md");
        std::fs::write(&txt, "hello\nworld").unwrap();
        let bin = dir.join("blob.bin");
        std::fs::write(&bin, [0u8, 1, 2, 3]).unwrap();

        let img = prepare_path(&png).unwrap();
        assert!(matches!(img, StoredAttachment::Image { ref mime, .. } if mime == "image/png"));
        assert_eq!(img.name(), "shot.png");
        let file = prepare_path(&txt).unwrap();
        match &file {
            StoredAttachment::File {
                name,
                text,
                mime,
                encoding,
            } => {
                assert_eq!(name, "notes.md");
                assert_eq!(text, "hello\nworld");
                assert_eq!(mime, "text/markdown");
                assert_eq!(*encoding, FileEncoding::Text);
            }
            _ => panic!("expected text file"),
        }
        let binary = prepare_path(&bin).unwrap();
        assert!(matches!(
            binary,
            StoredAttachment::File {
                encoding: FileEncoding::Base64,
                ..
            }
        ));
        assert!(prepare_path(&dir).is_err());

        let mut pending = PendingAttachments::default();
        pending.push(img.clone()).unwrap();
        pending.push(file).unwrap();
        assert_eq!(pending.len(), 2);
        pending.remove(0).unwrap();
        assert_eq!(pending.len(), 1);
        pending.clear();
        assert!(pending.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pasted_attachments_are_capped_before_preparing_and_decode_sizes_are_exact() {
        let dir = temp_dir("cap");
        let png = dir.join("shot.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let img = crate::attach::PastedImage {
            src: png.to_string_lossy().into_owned(),
            alt: "shot.png".into(),
        };
        let pasted = crate::attach::Pasted {
            images: vec![img; MAX_PENDING_ATTACHMENTS + 2],
            files: vec![],
        };
        let prep = prepare_pasted(&pasted);
        assert_eq!(prep.attachments.len(), MAX_PENDING_ATTACHMENTS);
        assert!(prep
            .errors
            .iter()
            .any(|e| e.contains("too many attachments")));
        assert!(prepare_image_data_uri("data:image/png;base64,AAAA", "").is_err());
        // 5 MiB of raw bytes is exactly MAX_IMAGE_BYTES, not over.
        let raw = vec![0u8; media::MAX_IMAGE_BYTES];
        let encoded = StoredAttachment::Image {
            name: "big.png".into(),
            mime: "image/png".into(),
            data: crate::base64::encode(&raw),
            alt: String::new(),
        };
        assert_eq!(encoded.payload_bytes(), media::MAX_IMAGE_BYTES);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stored_attachments_round_trip_on_message_and_fold_into_prompts() {
        let mut m = chat::user_message("Bob", "please read this");
        let img = prepare_image_bytes("clipboard", b"\x89PNG\r\n\x1a\nrest", "clipboard").unwrap();
        let file = StoredAttachment::File {
            name: "notes.txt".into(),
            mime: "text/plain".into(),
            text: "line one\n```\nline two".into(),
            encoding: FileEncoding::Text,
        };
        set_message_attachments(&mut m, &[img, file]);
        let back = message_attachments(&m);
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].name(), "clipboard.png");
        let (mes, media) = fold_prompt_attachments(&m, chat::mes(&m).to_string());
        assert!(mes.contains("[image: clipboard]"), "{mes}");
        assert!(mes.contains("[Attached file: notes.txt]"), "{mes}");
        assert!(
            mes.contains("````"),
            "fence avoids embedded backticks: {mes}"
        );
        assert_eq!(media.len(), 1);
        assert_eq!(media[0].mime, "image/png");
        assert!(with_display_attachments(&m, "please read this").contains("data:image/png;base64,"));
        assert!(m.get("extra").and_then(|e| e.get(EXTRA_KEY)).is_some());
    }
}
