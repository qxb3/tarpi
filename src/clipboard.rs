//! System clipboard access: copy text (`<leader>y`) and read text, file
//! lists or images back (`Ctrl+V`).
//!
//! No extra crates: copy goes to whatever clipboard tool the machine has
//! (wl-copy, xclip, xsel, pbcopy, termux-clipboard-set, clip.exe) and, as a
//! fallback that also works over SSH, to the terminal itself with the OSC 52
//! escape sequence (most modern terminals accept it; tmux needs
//! `set -g set-clipboard on`).
//!
//! Reading prefers real image data (`image/png`, ...), then a
//! `text/uri-list` (files copied in a file manager), then text. Every tool
//! runs with a bounded output read and a timeout in the UI loop, so a hung
//! clipboard helper never blocks the terminal.

use std::io::{Read, Write};
use std::process::{Command, Stdio};

/// Largest image read from the clipboard (matches the media inlining cap).
const MAX_IMAGE_BYTES: usize = crate::media::MAX_IMAGE_BYTES;
/// Largest text snippet read from the clipboard.
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;
/// Target lists (`TARGETS`, `--list-types`) are tiny.
const MAX_TARGET_BYTES: usize = 64 * 1024;
/// PowerShell returns base64 for an image or text.
const MAX_PS_BYTES: usize = MAX_IMAGE_BYTES * 2 + 64 * 1024;
/// macOS `osascript` returns PNG data as hexadecimal text.
const MAX_OSA_BYTES: usize = MAX_IMAGE_BYTES * 2 + 1024;

/// What the system clipboard held when asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Paste {
    /// Real image bytes and their detected MIME type.
    Image { mime: String, bytes: Vec<u8> },
    /// Plain text, or a `text/uri-list` payload.
    Text(String),
    /// A clipboard tool worked, but the clipboard was empty.
    Empty,
}

/// Copy `text`; returns a short description of where it went.
pub fn copy(text: &str) -> Result<&'static str, String> {
    for (prog, args) in tools() {
        if pipe_to(prog, args, text) {
            return Ok(prog);
        }
    }
    osc52(text)
}

/// Read the system clipboard: image first, then file list / text. Returns
/// [`Paste::Empty`] when a clipboard tool ran but nothing was there.
pub fn paste() -> Result<Paste, String> {
    let mut out = Outcomes::default();
    let wsl = std::env::var_os("WSL_DISTRO_NAME").is_some();
    let termux = std::env::var_os("TERMUX_VERSION").is_some() || cfg!(target_os = "android");
    let mac = cfg!(target_os = "macos");
    let windows = cfg!(windows) || wsl;

    if termux {
        out.add(
            "termux-clipboard-get",
            read_text_tool("termux-clipboard-get", &[]),
        );
        if out.data.is_some() {
            return Ok(out.data.unwrap());
        }
    }
    if windows {
        out.add("powershell", windows_attempt());
        if out.data.is_some() {
            return Ok(out.data.unwrap());
        }
    }
    if !mac && !cfg!(windows) {
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        let x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        if wayland || !x11 {
            out.add("wl-paste", wayland_attempt());
            if out.data.is_some() {
                return Ok(out.data.unwrap());
            }
        }
        if x11 || !wayland {
            out.add("xclip", xclip_attempt());
            if out.data.is_some() {
                return Ok(out.data.unwrap());
            }
            out.add("xsel", read_text_tool("xsel", &["--clipboard", "--output"]));
            if out.data.is_some() {
                return Ok(out.data.unwrap());
            }
        }
    }
    if mac {
        out.add("macOS clipboard", mac_attempt());
        if out.data.is_some() {
            return Ok(out.data.unwrap());
        }
    }
    finish(out)
}

fn finish(out: Outcomes) -> Result<Paste, String> {
    if let Some(p) = out.data {
        return Ok(p);
    }
    if out.empty {
        return Ok(Paste::Empty);
    }
    if !out.errors.is_empty() {
        return Err(format!("clipboard: {}", out.errors.join("; ")));
    }
    Err("no clipboard tool found (install wl-clipboard, xclip, xsel or pngpaste)".to_string())
}

#[derive(Default)]
struct Outcomes {
    data: Option<Paste>,
    empty: bool,
    errors: Vec<String>,
}

impl Outcomes {
    fn add(&mut self, source: &str, attempt: Attempt) {
        match attempt {
            Attempt::Data(p) => {
                if self.data.is_none() {
                    self.data = Some(p);
                }
            }
            Attempt::Empty => self.empty = true,
            Attempt::Failed(e) => self.errors.push(format!("{source}: {e}")),
            Attempt::Missing => {}
        }
    }
}

enum Attempt {
    Data(Paste),
    Empty,
    Missing,
    Failed(String),
}

fn failed(prog: &str, e: ToolError) -> Attempt {
    match e {
        ToolError::Missing => Attempt::Missing,
        ToolError::Failed(msg) => Attempt::Failed(msg),
        ToolError::TooLarge => Attempt::Failed(format!("{prog}: clipboard is too large")),
    }
}

fn read_text_tool(prog: &str, args: &[&str]) -> Attempt {
    match run_bounded(prog, args, MAX_TEXT_BYTES) {
        Ok(bytes) if bytes.is_empty() => Attempt::Empty,
        Ok(bytes) => Attempt::Data(Paste::Text(String::from_utf8_lossy(&bytes).into_owned())),
        Err(e) => failed(prog, e),
    }
}

/// Clipboard programs worth trying for writing text, best guess first.
fn tools() -> Vec<(&'static str, &'static [&'static str])> {
    let mut v: Vec<(&'static str, &'static [&'static str])> = Vec::new();
    if std::env::var_os("TERMUX_VERSION").is_some() || cfg!(target_os = "android") {
        v.push(("termux-clipboard-set", &[]));
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        v.push(("wl-copy", &[]));
    }
    if std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
        v.push(("xclip", &["-selection", "clipboard"]));
        v.push(("xsel", &["--clipboard", "--input"]));
    }
    if cfg!(target_os = "macos") {
        v.push(("pbcopy", &[]));
    }
    if cfg!(windows) || std::env::var_os("WSL_DISTRO_NAME").is_some() {
        v.push(("clip.exe", &[]));
    }
    v
}

/// Run `prog` with `text` on its stdin. False when it is missing or fails.
fn pipe_to(prog: &str, args: &[&str], text: &str) -> bool {
    let child = Command::new(prog)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(text.as_bytes()).is_err() {
            // Drop the pipe before reaping so the child sees EOF, and stop a
            // tool that ignored its input instead of waiting on it forever.
            drop(stdin);
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        // Dropping stdin closes it so the tool sees the end of the text.
    }
    matches!(child.wait(), Ok(st) if st.success())
}

/// Ask the terminal to set the clipboard (OSC 52).
fn osc52(text: &str) -> Result<&'static str, String> {
    // Terminals cap the payload (xterm: about 100 kB).
    if text.len() > 74_000 {
        return Err("text too long for the terminal clipboard".to_string());
    }
    let seq = format!("\x1b]52;c;{}\x07", crate::base64::encode(text.as_bytes()));
    let mut out = std::io::stdout();
    out.write_all(seq.as_bytes())
        .and_then(|_| out.flush())
        .map_err(|e| format!("clipboard: {}", e))?;
    Ok("terminal (OSC 52)")
}

#[derive(Debug)]
enum ToolError {
    Missing,
    Failed(String),
    TooLarge,
}

/// Run a command and capture at most `limit` bytes of stdout. A tool that
/// writes more is killed instead of filling memory.
fn run_bounded(prog: &str, args: &[&str], limit: usize) -> Result<Vec<u8>, ToolError> {
    let mut child = match Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ToolError::Missing),
        Err(e) => return Err(ToolError::Failed(format!("{prog}: {e}"))),
    };
    let mut out = Vec::new();
    let mut too_large = false;
    if let Some(stdout) = child.stdout.take() {
        let mut reader = stdout.take(limit as u64 + 1);
        if let Err(e) = reader.read_to_end(&mut out) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ToolError::Failed(format!("{prog}: reading output: {e}")));
        }
        if out.len() > limit {
            too_large = true;
        }
    }
    if too_large {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ToolError::TooLarge);
    }
    match child.wait() {
        Ok(st) if st.success() => Ok(out),
        Ok(st) => Err(ToolError::Failed(format!("{prog} exited with {st}"))),
        Err(e) => Err(ToolError::Failed(format!("{prog}: wait: {e}"))),
    }
}

fn image_paste(bytes: Vec<u8>) -> Option<Paste> {
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let mime = crate::media::detect_mime(&bytes)?;
    Some(Paste::Image {
        mime: mime.to_string(),
        bytes,
    })
}

fn parse_targets(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// MIME targets to try, best first, using the exact names the clipboard
/// listed (xclip/wl-paste are case- and parameter-sensitive).
fn preferred_image_targets(targets: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for want in ["image/png", "image/jpeg", "image/webp", "image/gif"] {
        for raw in targets {
            let base = raw.split(';').next().unwrap_or("").trim();
            let mut norm = base.to_ascii_lowercase();
            if norm == "image/jpg" {
                norm = "image/jpeg".to_string();
            }
            if norm == want && !seen.contains(&norm) {
                seen.push(norm);
                out.push(base.to_string());
            }
        }
    }
    out
}

fn is_uri_list(targets: &[String]) -> bool {
    targets.iter().any(|t| {
        t.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("text/uri-list")
    })
}

fn wayland_attempt() -> Attempt {
    let list = match run_bounded("wl-paste", &["--list-types"], MAX_TARGET_BYTES) {
        Ok(v) => v,
        Err(e) => return failed("wl-paste", e),
    };
    let targets = parse_targets(&list);
    let mut errors = Vec::new();
    for target in preferred_image_targets(&targets) {
        match run_bounded(
            "wl-paste",
            &["--no-newline", "--type", &target],
            MAX_IMAGE_BYTES,
        ) {
            Ok(bytes) => {
                if let Some(p) = image_paste(bytes) {
                    return Attempt::Data(p);
                }
                errors.push(format!("wl-paste: unsupported image data for {target}"));
            }
            Err(ToolError::Missing) => return Attempt::Missing,
            Err(ToolError::TooLarge) => errors.push("image is too large".to_string()),
            Err(ToolError::Failed(e)) => errors.push(e),
        }
    }
    if is_uri_list(&targets) {
        if let Ok(bytes) = run_bounded(
            "wl-paste",
            &["--no-newline", "--type", "text/uri-list"],
            MAX_TEXT_BYTES,
        ) {
            if !bytes.is_empty() {
                return Attempt::Data(Paste::Text(String::from_utf8_lossy(&bytes).into_owned()));
            }
        }
    }
    match run_bounded("wl-paste", &["--no-newline"], MAX_TEXT_BYTES) {
        Ok(bytes) if bytes.is_empty() => {
            if errors.is_empty() {
                Attempt::Empty
            } else {
                Attempt::Failed(errors.join("; "))
            }
        }
        Ok(bytes) => Attempt::Data(Paste::Text(String::from_utf8_lossy(&bytes).into_owned())),
        Err(e) => failed("wl-paste", e),
    }
}

fn xclip_attempt() -> Attempt {
    let mut errors = Vec::new();
    match run_bounded(
        "xclip",
        &["-selection", "clipboard", "-t", "TARGETS", "-o"],
        MAX_TARGET_BYTES,
    ) {
        Ok(list) => {
            let targets = parse_targets(&list);
            for target in preferred_image_targets(&targets) {
                match run_bounded(
                    "xclip",
                    &["-selection", "clipboard", "-t", &target, "-o"],
                    MAX_IMAGE_BYTES,
                ) {
                    Ok(bytes) => {
                        if let Some(p) = image_paste(bytes) {
                            return Attempt::Data(p);
                        }
                        errors.push(format!("xclip: unsupported image data for {target}"));
                    }
                    Err(ToolError::Missing) => return Attempt::Missing,
                    Err(ToolError::TooLarge) => errors.push("image is too large".to_string()),
                    Err(ToolError::Failed(e)) => errors.push(e),
                }
            }
            if is_uri_list(&targets) {
                if let Ok(bytes) = run_bounded(
                    "xclip",
                    &["-selection", "clipboard", "-t", "text/uri-list", "-o"],
                    MAX_TEXT_BYTES,
                ) {
                    if !bytes.is_empty() {
                        return Attempt::Data(Paste::Text(
                            String::from_utf8_lossy(&bytes).into_owned(),
                        ));
                    }
                }
            }
            match run_bounded("xclip", &["-selection", "clipboard", "-o"], MAX_TEXT_BYTES) {
                Ok(bytes) if bytes.is_empty() => {}
                Ok(bytes) => {
                    return Attempt::Data(Paste::Text(String::from_utf8_lossy(&bytes).into_owned()))
                }
                Err(ToolError::Missing) => return Attempt::Missing,
                Err(e) => errors.push(describe_tool("xclip", e)),
            }
        }
        Err(ToolError::Missing) => return Attempt::Missing,
        Err(e) => errors.push(describe_tool("xclip", e)),
    }
    if !errors.is_empty() {
        Attempt::Failed(errors.join("; "))
    } else {
        Attempt::Empty
    }
}

fn describe_tool(prog: &str, e: ToolError) -> String {
    match e {
        ToolError::Missing => format!("{prog}: not found"),
        ToolError::Failed(msg) => msg,
        ToolError::TooLarge => format!("{prog}: clipboard is too large"),
    }
}

const MAC_PNG_SCRIPT: &str =
    "try\nset d to (the clipboard as «class PNGf»)\nreturn d\non error\nreturn \"\"\nend try";
const MAC_FILE_SCRIPT: &str =
    "try\nPOSIX path of (the clipboard as «class furl»)\non error\nreturn \"\"\nend try";

fn mac_attempt() -> Attempt {
    let mut errors = Vec::new();
    let mut empty = false;
    // Optional helper: pngpaste writes the clipboard image to stdout when
    // given no output file.
    match run_bounded("pngpaste", &[], MAX_IMAGE_BYTES) {
        Ok(bytes) if !bytes.is_empty() => {
            if let Some(p) = image_paste(bytes) {
                return Attempt::Data(p);
            }
            errors.push("pngpaste: unsupported image data".to_string());
        }
        Ok(_) => {}
        Err(ToolError::Missing) => {}
        Err(e) => errors.push(describe_tool("pngpaste", e)),
    }
    // AppleScript returns PNG clipboard data as «data PNGf<hex>».
    match run_bounded("osascript", &["-e", MAC_PNG_SCRIPT], MAX_OSA_BYTES) {
        Ok(bytes) if !bytes.is_empty() => {
            if let Some(raw) = parse_macos_data(&bytes) {
                if let Some(p) = image_paste(raw) {
                    return Attempt::Data(p);
                }
            }
        }
        Ok(_) => {}
        Err(ToolError::Missing) => {}
        Err(e) => errors.push(describe_tool("osascript", e)),
    }
    // A file copied in Finder.
    if let Ok(bytes) = run_bounded("osascript", &["-e", MAC_FILE_SCRIPT], MAX_TEXT_BYTES) {
        let text = String::from_utf8_lossy(&bytes).trim().to_string();
        if !text.is_empty() && std::path::Path::new(&text).is_file() {
            return Attempt::Data(Paste::Text(text));
        }
    }
    match run_bounded("pbpaste", &[], MAX_TEXT_BYTES) {
        Ok(bytes) if bytes.is_empty() => empty = true,
        Ok(bytes) => {
            return Attempt::Data(Paste::Text(String::from_utf8_lossy(&bytes).into_owned()))
        }
        Err(ToolError::Missing) => {}
        Err(e) => errors.push(describe_tool("pbpaste", e)),
    }
    if !errors.is_empty() {
        Attempt::Failed(errors.join("; "))
    } else if empty {
        Attempt::Empty
    } else {
        Attempt::Failed("no macOS clipboard tool found".to_string())
    }
}

fn parse_macos_data(bytes: &[u8]) -> Option<Vec<u8>> {
    if crate::media::detect_mime(bytes).is_some() {
        return Some(bytes.to_vec());
    }
    let text = String::from_utf8_lossy(bytes);
    let marker = "«data PNGf";
    let start = text.find(marker)? + marker.len();
    let end = text[start..].find("»")? + start;
    let hex: String = text[start..end]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if hex.is_empty() || hex.len() % 2 != 0 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    let b = hex.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        let hi = (b[i] as char).to_digit(16)? as u8;
        let lo = (b[i + 1] as char).to_digit(16)? as u8;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Some(out)
}

const PS_SCRIPT: &str = r#"Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$img = [System.Windows.Forms.Clipboard]::GetImage()
if ($img -ne $null) {
  $ms = New-Object System.IO.MemoryStream
  $img.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
  Write-Output ('IMG:' + [Convert]::ToBase64String($ms.ToArray()))
} else {
  $files = [System.Windows.Forms.Clipboard]::GetFileDropList()
  if ($files -ne $null -and $files.Count -gt 0) {
    $uris = @()
    foreach ($f in $files) { $uris += ([System.Uri]::new($f)).AbsoluteUri }
    Write-Output ('TXT:' + [Convert]::ToBase64String([System.Text.Encoding]::UTF8.GetBytes(($uris -join "`n"))))
  } else {
    $text = [System.Windows.Forms.Clipboard]::GetText()
    if ($null -ne $text -and $text.Length -gt 0) {
      Write-Output ('TXT:' + [Convert]::ToBase64String([System.Text.Encoding]::UTF8.GetBytes($text)))
    }
  }
}"#;

fn windows_attempt() -> Attempt {
    let progs: &[&str] = if cfg!(windows) {
        &["powershell.exe", "powershell", "pwsh"]
    } else {
        &["powershell.exe", "pwsh"]
    };
    let mut errors = Vec::new();
    let mut empty = false;
    for prog in progs {
        match run_bounded(
            prog,
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Sta",
                "-Command",
                PS_SCRIPT,
            ],
            MAX_PS_BYTES,
        ) {
            Ok(bytes) => match parse_powershell_output(&bytes) {
                Attempt::Data(p) => return Attempt::Data(p),
                Attempt::Empty => empty = true,
                Attempt::Failed(e) => errors.push(e),
                Attempt::Missing => {}
            },
            Err(ToolError::Missing) => {}
            Err(e) => errors.push(describe_tool(prog, e)),
        }
    }
    if empty {
        Attempt::Empty
    } else if errors.is_empty() {
        Attempt::Missing
    } else {
        Attempt::Failed(errors.join("; "))
    }
}

fn decode_powershell_text(bytes: &[u8]) -> String {
    // Windows PowerShell redirects stdout as UTF-16LE with a BOM; PowerShell
    // Core usually emits UTF-8. Decode both, including BOM-less UTF-16LE
    // where ASCII characters alternate with NUL bytes.
    let utf16 = if bytes.starts_with(&[0xFF, 0xFE]) {
        Some((&bytes[2..], true))
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        Some((&bytes[2..], false))
    } else if bytes.len() >= 4 && bytes.len().is_multiple_of(2) {
        let even_zero = bytes.iter().step_by(2).filter(|&&b| b == 0).count();
        let odd_zero = bytes
            .iter()
            .skip(1)
            .step_by(2)
            .filter(|&&b| b == 0)
            .count();
        let half = bytes.len() / 2;
        if odd_zero * 2 >= half && odd_zero > even_zero {
            Some((bytes, true))
        } else if even_zero * 2 >= half && even_zero > odd_zero {
            Some((bytes, false))
        } else {
            None
        }
    } else {
        None
    };
    if let Some((body, little)) = utf16 {
        let units: Vec<u16> = body
            .chunks_exact(2)
            .map(|c| {
                if little {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            })
            .collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn parse_powershell_output(bytes: &[u8]) -> Attempt {
    let text = decode_powershell_text(bytes);
    for line in text.lines() {
        let line = line.trim_start_matches('\u{feff}').trim();
        if let Some(rest) = line.strip_prefix("IMG:") {
            let Some(raw) = crate::base64::decode(rest.trim()) else {
                return Attempt::Failed("PowerShell returned bad image base64".to_string());
            };
            return match image_paste(raw) {
                Some(p) => Attempt::Data(p),
                None => Attempt::Failed(
                    "clipboard image is not PNG, JPEG, WebP or GIF (or is too large)".to_string(),
                ),
            };
        }
        if let Some(rest) = line.strip_prefix("TXT:") {
            let Some(raw) = crate::base64::decode(rest.trim()) else {
                return Attempt::Failed("PowerShell returned bad text base64".to_string());
            };
            if raw.is_empty() {
                return Attempt::Empty;
            }
            return Attempt::Data(Paste::Text(String::from_utf8_lossy(&raw).into_owned()));
        }
    }
    Attempt::Empty
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn failed_pipe_write_does_not_wait_for_a_hung_child() {
        // The child closes stdin and then sleeps. A payload larger than the
        // pipe buffer makes write_all fail with EPIPE while it is still alive;
        // pipe_to must not wait for the sleeping process after that.
        let text = "x".repeat(2 * 1024 * 1024);
        let start = Instant::now();
        let ok = pipe_to("sh", &["-c", "exec 0<&-; exec sleep 5"], &text);
        assert!(!ok);
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "pipe_to waited on a hung child"
        );
    }

    #[test]
    fn targets_prefer_png_and_keep_names() {
        let targets = vec![
            "text/plain".to_string(),
            "image/gif".to_string(),
            "image/JPEG;charset=binary".to_string(),
            "image/jpg".to_string(),
            "image/png".to_string(),
        ];
        assert_eq!(
            preferred_image_targets(&targets),
            vec!["image/png", "image/JPEG", "image/gif"]
        );
        assert!(is_uri_list(&["text/uri-list".to_string()]));
        assert!(!is_uri_list(&["text/plain".to_string()]));
        assert_eq!(parse_targets(b"a\r\nb\n\n"), vec!["a", "b"]);
    }

    #[test]
    fn powershell_output_decodes_image_and_text() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        let out = format!("IMG:{}\r\n", crate::base64::encode(png));
        match parse_powershell_output(out.as_bytes()) {
            Attempt::Data(Paste::Image { mime, bytes }) => {
                assert_eq!(mime, "image/png");
                assert_eq!(bytes, png);
            }
            _ => panic!("expected image"),
        }
        let out = format!("TXT:{}\r\n", crate::base64::encode(b"hello"));
        match parse_powershell_output(out.as_bytes()) {
            Attempt::Data(Paste::Text(s)) => assert_eq!(s, "hello"),
            _ => panic!("expected text"),
        }
        assert!(matches!(parse_powershell_output(b""), Attempt::Empty));
        assert!(matches!(
            parse_powershell_output(b"IMG:!!!"),
            Attempt::Failed(_)
        ));
    }

    #[test]
    fn powershell_output_decodes_utf16_redirect_encodings() {
        let line = "TXT:aGVsbG8=\r\n";
        let le: Vec<u8> = line.encode_utf16().flat_map(u16::to_le_bytes).collect();
        match parse_powershell_output(&le) {
            Attempt::Data(Paste::Text(s)) => assert_eq!(s, "hello"),
            _ => panic!("expected UTF-16LE text"),
        }
        let mut with_bom = vec![0xFF, 0xFE];
        with_bom.extend_from_slice(&le);
        match parse_powershell_output(&with_bom) {
            Attempt::Data(Paste::Text(s)) => assert_eq!(s, "hello"),
            _ => panic!("expected BOM-prefixed UTF-16LE text"),
        }
        let be: Vec<u8> = line.encode_utf16().flat_map(u16::to_be_bytes).collect();
        let mut be_bom = vec![0xFE, 0xFF];
        be_bom.extend_from_slice(&be);
        match parse_powershell_output(&be_bom) {
            Attempt::Data(Paste::Text(s)) => assert_eq!(s, "hello"),
            _ => panic!("expected UTF-16BE text"),
        }
    }

    #[test]
    fn macos_applescript_data_is_hex_decoded() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        let hex: String = png.iter().map(|b| format!("{b:02X}")).collect();
        let wrapped = format!("«data PNGf{hex}»\n");
        assert_eq!(parse_macos_data(wrapped.as_bytes()).unwrap(), png);
        // Raw PNG output is accepted too.
        assert_eq!(parse_macos_data(png).unwrap(), png);
        assert!(parse_macos_data(b"not data").is_none());
    }

    #[test]
    fn bounded_read_caps_output_and_reports_missing_tools() {
        assert!(matches!(
            run_bounded("sh", &["-c", "printf 'abcdefghij'"], 4),
            Err(ToolError::TooLarge)
        ));
        assert_eq!(
            run_bounded("sh", &["-c", "printf 'abc'"], 4).unwrap(),
            b"abc"
        );
        assert!(matches!(
            run_bounded("definitely-no-such-clipboard-tool-xyz", &[], 4),
            Err(ToolError::Missing)
        ));
    }
}
