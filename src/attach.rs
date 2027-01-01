//! Files and images brought into the chat by drag-and-drop or clipboard
//! paste.
//!
//! Terminals deliver a dragged file as its path(s) in a bracketed paste:
//! shell-escaped (`/tmp/a\ b.png`), quoted (`'/tmp/a b.png'`), as a
//! `file://` URL, one per line, or as a `text/uri-list`. File-manager copy
//! and paste also produces that list. This module parses the whole paste as
//! a file list, and turns image files into Markdown image attachments (the
//! form the media inliner already understands). Other existing files are
//! kept as clean paths in the draft.
//!
//! Clipboard images and text-file data are prepared into pending
//! attachments by [`crate::attachment`].

use crate::media;
use std::path::{Path, PathBuf};

/// Ignore absurdly long drag selections instead of reading every path.
const MAX_PASTED_FILES: usize = 32;
/// Larger pasted text is never parsed as a file list.
const MAX_PASTE_TEXT: usize = 1 << 20;

/// One image found in a paste, ready to become `![alt](src)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PastedImage {
    /// Markdown destination: a path (wrapped in `<...>` when needed), a
    /// `file://` URI, an http(s) URL or a `data:` URI.
    pub src: String,
    pub alt: String,
}

/// Everything found in a paste that resolved to files or image sources.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pasted {
    pub images: Vec<PastedImage>,
    /// Existing files that are not images, in the order given.
    pub files: Vec<PathBuf>,
}

impl Pasted {
    pub fn is_empty(&self) -> bool {
        self.images.is_empty() && self.files.is_empty()
    }

    /// Command-line arguments for a path-taking slash command (`/import`,
    /// `/image`): clean paths, quoted when they contain spaces, never
    /// Markdown image syntax.
    pub fn argument_text(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut parts: Vec<String> = self
            .images
            .iter()
            .map(|i| {
                if i.src.starts_with("data:") || media::is_remote(&i.src) {
                    i.src.clone()
                } else {
                    path_argument(Path::new(&i.src))
                }
            })
            .collect();
        parts.extend(self.files.iter().map(|p| path_argument(p)));
        Some(parts.join(" "))
    }


}

/// Interpret `text` as a dragged/pasted list of files (or a single image
/// URL / `data:` URI). Returns `None` when any part is not an existing file
/// or image source, so ordinary text is pasted untouched.
pub fn classify(text: &str) -> Option<Pasted> {
    if text.is_empty() || text.len() > MAX_PASTE_TEXT || text.contains('\0') {
        return None;
    }
    // `text/uri-list` allows comment lines starting with `#`.
    let cleaned = text
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    // A single dragged path may contain unescaped spaces when copied by a
    // file manager or pasted from an old terminal; try the whole string first.
    if !trimmed.contains('\n') {
        let whole = crate::import::expand_existing_path(trimmed);
        if whole.is_file() {
            return Some(pasted_from_path(whole));
        }
    }
    // Some file managers paste one raw path per line, spaces and all.
    if trimmed.contains('\n') {
        let lines: Vec<&str> = trimmed
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.len() > MAX_PASTED_FILES {
            return None;
        }
        let paths: Vec<PathBuf> = lines
            .iter()
            .map(|l| crate::import::expand_existing_path(l))
            .collect();
        if !paths.is_empty() && paths.iter().all(|p| p.is_file()) {
            let mut out = Pasted::default();
            for p in paths {
                if media::is_image_path(&p) {
                    out.images.push(PastedImage {
                        alt: path_alt(&p),
                        src: p.to_string_lossy().into_owned(),
                    });
                } else {
                    out.files.push(p);
                }
            }
            return Some(out);
        }
    }
    let tokens = tokenize_shell(&cleaned)?;
    if tokens.is_empty() || tokens.len() > MAX_PASTED_FILES {
        return None;
    }
    let mut out = Pasted::default();
    for token in tokens {
        if token.is_empty() {
            return None;
        }
        if token.starts_with("data:image/") {
            out.images.push(PastedImage {
                src: token,
                alt: "image".to_string(),
            });
            continue;
        }
        if media::is_remote(&token) {
            if !media::looks_like_image_source(&token) {
                return None;
            }
            out.images.push(PastedImage {
                alt: remote_alt(&token),
                src: token,
            });
            continue;
        }
        let path = crate::import::expand_existing_path(&token);
        if !path.is_file() {
            return None;
        }
        if media::is_image_path(&path) {
            out.images.push(PastedImage {
                src: path.to_string_lossy().into_owned(),
                alt: path_alt(&path),
            });
        } else {
            out.files.push(path);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn pasted_from_path(path: PathBuf) -> Pasted {
    let mut out = Pasted::default();
    if media::is_image_path(&path) {
        out.images.push(PastedImage {
            alt: path_alt(&path),
            src: path.to_string_lossy().into_owned(),
        });
    } else {
        out.files.push(path);
    }
    out
}

/// Split a paste into shell-like tokens: quotes preserve spaces, backslash
/// escapes whitespace/quotes, and newlines separate paths. `None` for an
/// unclosed quote or a dangling escape.
fn tokenize_shell(text: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == ' ' || c == '\t' || c == '\r' || c == '\n' {
            if in_token {
                tokens.push(std::mem::take(&mut cur));
                in_token = false;
            }
            continue;
        }
        in_token = true;
        match c {
            '\'' => {
                let mut closed = false;
                while let Some(x) = chars.next() {
                    if x == '\'' {
                        closed = true;
                        break;
                    }
                    cur.push(x);
                }
                if !closed {
                    return None;
                }
            }
            '"' => {
                let mut closed = false;
                while let Some(x) = chars.next() {
                    if x == '"' {
                        closed = true;
                        break;
                    }
                    if x == '\\' {
                        match chars.peek().copied() {
                            Some(n @ ('"' | '\\' | '$' | '`')) => {
                                cur.push(n);
                                chars.next();
                            }
                            Some('\n') => {
                                chars.next();
                            }
                            Some('\r') => {
                                chars.next();
                                if chars.peek() == Some(&'\n') {
                                    chars.next();
                                }
                            }
                            _ => cur.push('\\'),
                        }
                    } else if x != '\r' {
                        cur.push(x);
                    }
                }
                if !closed {
                    return None;
                }
            }
            '\\' => match chars.peek().copied() {
                Some('\n') => {
                    chars.next();
                    if cur.is_empty() {
                        in_token = false;
                    }
                }
                Some('\r') => {
                    chars.next();
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    if cur.is_empty() {
                        in_token = false;
                    }
                }
                Some(n) if is_escapable(n) => {
                    cur.push(n);
                    chars.next();
                }
                Some(_) => cur.push('\\'),
                None => return None,
            },
            _ => cur.push(c),
        }
    }
    if in_token {
        tokens.push(cur);
    }
    Some(tokens)
}

/// Characters a terminal shell-quotes when pasting a dragged path.
fn is_escapable(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\''
                | '\\'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '#'
                | '&'
                | ';'
                | '$'
                | '`'
                | '!'
                | '*'
                | '?'
                | '<'
                | '>'
                | '|'
        )
}

/// Split one command argument from the rest, the same way a dragged path is
/// written on the command line. Used by `/image <path-or-url> [description]`.
pub fn split_first_token(text: &str) -> Option<(String, String)> {
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    let mut chars = trimmed.char_indices().peekable();
    let mut quote: Option<char> = None;
    while let Some((i, c)) = chars.next() {
        match quote {
            Some(q) => {
                if c == '\\' && q == '"' {
                    chars.next();
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                '\'' | '"' => quote = Some(c),
                '\\' => {
                    chars.next();
                }
                c if c.is_whitespace() => {
                    let rest = trimmed[i + c.len_utf8()..].trim().to_string();
                    return Some((trimmed[..i].to_string(), rest));
                }
                _ => {}
            },
        }
    }
    if quote.is_some() {
        return None;
    }
    Some((trimmed.to_string(), String::new()))
}

/// Build a Markdown image with a safe alt text and destination.
pub fn markdown_image(src: &str, alt: &str) -> String {
    let alt = alt.trim();
    let alt = if alt.is_empty() { "image" } else { alt };
    let alt = alt.replace(']', ")").replace(['\n', '\r'], " ");
    format!("![{}]({})", alt, markdown_destination(src))
}

/// Wrap spaces/parentheses in `<...>` (the Markdown parser's angle form), and
/// percent-encode awkward absolute paths as a `file://` URL.
fn markdown_destination(src: &str) -> String {
    let special = src
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>'));
    if !special {
        return src.to_string();
    }
    if !src.contains(['<', '>', '\n', '\r']) {
        return format!("<{src}>");
    }
    if let Some(uri) = file_url(src) {
        return uri;
    }
    // Last resort: percent-encode the path characters that break Markdown.
    format!(
        "<{}>",
        src.replace('>', "%3E")
            .replace('<', "%3C")
            .replace(['\n', '\r'], "")
    )
}

fn file_url(path: &str) -> Option<String> {
    let p = Path::new(path);
    if !p.is_absolute() {
        return None;
    }
    let normalized = path.replace('\\', "/");
    let mut encoded = String::with_capacity(normalized.len() + 8);
    for b in normalized.bytes() {
        let keep =
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~' | b':');
        if keep {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{:02X}", b));
        }
    }
    if encoded.starts_with('/') {
        Some(format!("file://{encoded}"))
    } else {
        Some(format!("file:///{encoded}"))
    }
}

/// Quote a path so `/import` and `/image` parse it back as one argument.
pub fn path_argument(path: &Path) -> String {
    let s = path.to_string_lossy();
    if !s
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '\'' | '"'))
    {
        return s.into_owned();
    }
    if !s.contains('\'') {
        format!("'{s}'")
    } else if !s.contains('"') {
        format!("\"{s}\"")
    } else {
        s.replace(' ', "\\ ")
    }
}

fn path_alt(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "image".to_string())
}

fn remote_alt(src: &str) -> String {
    let last = src
        .rsplit('/')
        .next()
        .unwrap_or("image")
        .split(['?', '#'])
        .next()
        .unwrap_or("image");
    if last.trim().is_empty() {
        "image".to_string()
    } else {
        last.to_string()
    }
}

/// Make an `/image` argument safe as a Markdown destination, resolving
/// local paths that were quoted or shell-escaped.
pub fn command_image_source(raw: &str) -> String {
    let t = raw.trim();
    if t.starts_with("data:") || media::is_remote(t) {
        return markdown_destination(t);
    }
    let path = crate::import::expand_existing_path(t);
    if path.is_file() {
        return markdown_destination(&path.to_string_lossy());
    }
    markdown_destination(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-attach-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn tokenizes_quoted_and_escaped_paths() {
        let tokens =
            tokenize_shell("'/tmp/a b.png' \"/tmp/c d.png\" /tmp/e\\ f.png\n/tmp/g.png").unwrap();
        assert_eq!(
            tokens,
            vec!["/tmp/a b.png", "/tmp/c d.png", "/tmp/e f.png", "/tmp/g.png"]
        );
        assert!(tokenize_shell("'/tmp/unclosed.png").is_none());
        // A Windows separator is not an escape unless it precedes quoted text.
        assert_eq!(
            tokenize_shell("C:\\dir\\a.png").unwrap(),
            vec!["C:\\dir\\a.png"]
        );
        // Adjacent quoted and bare pieces form one token.
        assert_eq!(
            tokenize_shell("'/tmp/a b'.png").unwrap(),
            vec!["/tmp/a b.png"]
        );
    }

    #[test]
    fn classify_recognises_multiple_dragged_images_and_files() {
        let dir = temp_dir("drag");
        let png = dir.join("my image.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let other = dir.join("notes.txt");
        std::fs::write(&other, "hello").unwrap();
        let escaped = png.to_string_lossy().replace(' ', "\\ ");
        let quoted = format!("'{}'", png.display());
        let list = format!("{escaped}\n{}", other.display());
        let got = classify(&list).expect("file list");
        assert_eq!(got.images.len(), 1);
        assert_eq!(got.images[0].alt, "my image.png");
        assert_eq!(got.images[0].src, png.display().to_string());
        assert_eq!(got.files, vec![other.clone()]);

        let uri = format!(
            "# a comment\nfile://{}\n",
            png.to_string_lossy().replace(' ', "%20")
        );
        let got = classify(&uri).unwrap();
        assert_eq!(got.images.len(), 1);
        assert!(got.files.is_empty());

        let one = classify(&quoted).unwrap();
        assert_eq!(one.images.len(), 1);
        let raw = classify(&png.to_string_lossy()).unwrap();
        assert_eq!(raw.images.len(), 1);
        let raw_file = classify(&other.to_string_lossy()).unwrap();
        assert_eq!(raw_file.files, vec![other.clone()]);
        // One raw path per line (spaces unescaped) also resolves.
        let other_space = dir.join("more notes.txt");
        std::fs::write(&other_space, "hello").unwrap();
        let lines = format!("{}\n{}", png.display(), other_space.display());
        let got = classify(&lines).unwrap();
        assert_eq!(got.images.len(), 1);
        assert_eq!(got.files, vec![other_space]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tokenize_handles_line_continuations_and_dangling_escape() {
        assert_eq!(
            tokenize_shell("a\\\nb").unwrap(),
            vec!["ab"],
            "escaped newline joins the token"
        );
        assert_eq!(
            tokenize_shell("a\\\r\nb").unwrap(),
            vec!["ab"],
            "CRLF line continuation"
        );
        assert_eq!(
            tokenize_shell("\"a\\\nb\"").unwrap(),
            vec!["ab"],
            "line continuation inside double quotes"
        );
        assert!(tokenize_shell("foo\\").is_none(), "dangling escape");
    }

    #[test]
    fn raw_pasted_file_lists_are_capped() {
        let dir = temp_dir("rawcap");
        let file = dir.join("one.png");
        std::fs::write(&file, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let one = file.to_string_lossy().into_owned();
        assert!(classify(&one).is_some());
        let too_many = (0..=MAX_PASTED_FILES)
            .map(|_| one.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            classify(&too_many).is_none(),
            "raw one-path-per-line lists must obey the same cap"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ordinary_text_is_not_mistaken_for_files() {
        assert!(classify("hello world").is_none());
        assert!(classify("").is_none());
        assert!(classify("![alt](a.png)").is_none());
        assert!(classify("https://example.test/page").is_none());
        assert!(classify(&format!("{} missing.png", temp_dir("mixed").display())).is_none());
        let got = classify("https://example.test/a.png?x=1").unwrap();
        assert_eq!(got.images[0].alt, "a.png");
        let got = classify("data:image/png;base64,AAAA").unwrap();
        assert_eq!(got.images[0].src, "data:image/png;base64,AAAA");
        assert_eq!(got.images[0].alt, "image");
    }

    #[test]
    fn command_source_handles_dragged_paths_and_urls() {
        let dir = temp_dir("cmd");
        let png = dir.join("a b.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let quoted = format!("\"{}\"", png.display());
        let (src, rest) = split_first_token(&format!("{quoted} my picture")).unwrap();
        assert_eq!(rest, "my picture");
        assert_eq!(command_image_source(&src), format!("<{}>", png.display()));
        let (src, rest) = split_first_token("data:image/png;base64,AAAA dot").unwrap();
        assert_eq!(rest, "dot");
        assert_eq!(command_image_source(&src), "data:image/png;base64,AAAA");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
