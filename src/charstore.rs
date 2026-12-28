//! Character cards: tarpi's own folder, `~/.config/tarpi/characters/`.
//!
//! A card is a file there, either
//! - `<name>.png`: a card PNG with the card embedded (a base64 `chara` and/or
//!   `ccv3` text chunk, the format SillyTavern, chub.ai and friends use), or
//! - `<name>.json`: a card that is only JSON (V1, V2, V3 or Pygmalion).
//!
//! A character is addressed by its *avatar*, `<name>.png`, whichever of the two
//! it is stored as. That is also the key SillyTavern files the character's
//! chats under (chats stay on the server), so a card imported with
//! `tarpi import-st` keeps the avatar name it had there and its old chats are
//! still found.
//!
//! Everything read from a card is turned into the V2 shape the rest of tarpi
//! expects (`name`, `data.*`, `avatar`, `fav`); see [`normalize`]. Cards are
//! only rewritten when a field is edited (`/char`, Card save).

use crate::character::Card;
use crate::config::{self, StorageRoot};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn dir_in(root: &StorageRoot) -> Result<PathBuf> {
    root.characters_dir()
        .ok_or_else(|| anyhow!("no config directory on this system"))
}

// ---- CRC (no extra crates) -------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

// ---- PNG chunks ------------------------------------------------------------

struct Chunk {
    kind: [u8; 4],
    /// Length field through CRC.
    full: Range<usize>,
    data: Range<usize>,
}

fn png_chunks(bytes: &[u8]) -> Option<Vec<Chunk>> {
    if !bytes.starts_with(&PNG_SIG) {
        return None;
    }
    let mut pos = PNG_SIG.len();
    let mut out = Vec::new();
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let kind = [
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ];
        let start = pos + 8;
        let end = start.checked_add(len)?;
        let full_end = end.checked_add(4)?;
        if full_end > bytes.len() {
            return None;
        }
        out.push(Chunk {
            kind,
            full: pos..full_end,
            data: start..end,
        });
        pos = full_end;
        if &kind == b"IEND" {
            break;
        }
    }
    Some(out)
}

/// Keyword (lowercase) of a tEXt chunk and its text.
fn text_parts<'a>(bytes: &'a [u8], c: &Chunk) -> Option<(Vec<u8>, &'a [u8])> {
    if &c.kind != b"tEXt" {
        return None;
    }
    let d = &bytes[c.data.clone()];
    let z = d.iter().position(|b| *b == 0)?;
    Some((d[..z].to_ascii_lowercase(), &d[z + 1..]))
}

fn text_chunk(keyword: &str, text: &str) -> Vec<u8> {
    let mut body = b"tEXt".to_vec();
    body.extend_from_slice(keyword.as_bytes());
    body.push(0);
    body.extend_from_slice(text.as_bytes());
    let len = (body.len() - 4) as u32;
    let mut out = len.to_be_bytes().to_vec();
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(&body).to_be_bytes());
    out
}

/// The card JSON embedded in a PNG (`ccv3` first, then `chara`), and whether a
/// `ccv3` chunk was there.
fn read_png_card(bytes: &[u8]) -> Result<(Value, bool)> {
    let chunks = png_chunks(bytes).ok_or_else(|| anyhow!("not a valid PNG file"))?;
    let (mut chara, mut ccv3) = (None, None);
    for c in &chunks {
        if let Some((kw, text)) = text_parts(bytes, c) {
            if kw.as_slice() == b"ccv3" {
                ccv3 = Some(text);
            } else if kw.as_slice() == b"chara" {
                chara = Some(text);
            }
        }
    }
    let had_v3 = ccv3.is_some();
    let text = ccv3
        .or(chara)
        .ok_or_else(|| anyhow!("this PNG has no embedded character card"))?;
    let raw = crate::base64::decode(&String::from_utf8_lossy(text))
        .ok_or_else(|| anyhow!("the card data in this PNG is not valid base64"))?;
    let v: Value = serde_json::from_slice(&raw).context("the card data in this PNG is not JSON")?;
    Ok((v, had_v3))
}

/// The card of a card file as it is written, not yet normalized: the JSON
/// embedded in a PNG, or the JSON of a `.json` card. (`/lore` imports the
/// lorebook of a card with it.)
pub fn raw_card(bytes: &[u8]) -> Result<Value> {
    if bytes.starts_with(&PNG_SIG) {
        return Ok(read_png_card(bytes)?.0);
    }
    let text = String::from_utf8_lossy(bytes);
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| anyhow!("not a PNG, and not valid JSON either ({})", e))
}

/// The character name in a card's bytes, after normalization.
pub fn card_name(bytes: &[u8]) -> Result<String> {
    let card = Card::from_raw(&raw_card(bytes)?, "");
    Ok(card.name().to_string())
}

/// A card parsed from raw bytes (used by the lorebook importer).
pub fn card_from_bytes(bytes: &[u8]) -> Result<Card> {
    Ok(Card::from_raw(&raw_card(bytes)?, ""))
}

/// Check that `bytes` is a PNG with a usable card inside (the same reading
/// `save` does), for `tarpi import` to refuse a plain picture early.
pub fn check_png_card(bytes: &[u8]) -> Result<()> {
    let (raw, _) = read_png_card(bytes)?;
    if !looks_like_card(&raw) {
        bail!("the data in this PNG is not a character card");
    }
    Ok(())
}

/// The PNG with its card data replaced by `card` (the picture is untouched).
fn rewrite_png(bytes: &[u8], card: &Value, with_v3: bool) -> Result<Vec<u8>> {
    let chunks = png_chunks(bytes).ok_or_else(|| anyhow!("not a valid PNG file"))?;
    let mut v2 = card.clone();
    v2["spec"] = json!("chara_card_v2");
    v2["spec_version"] = json!("2.0");
    let mut fresh = text_chunk("chara", &crate::base64::encode(&serde_json::to_vec(&v2)?));
    if with_v3 {
        let mut v3 = card.clone();
        v3["spec"] = json!("chara_card_v3");
        v3["spec_version"] = json!("3.0");
        fresh.extend(text_chunk(
            "ccv3",
            &crate::base64::encode(&serde_json::to_vec(&v3)?),
        ));
    }
    let mut out = PNG_SIG.to_vec();
    let mut done = false;
    for c in &chunks {
        if let Some((kw, _)) = text_parts(bytes, c) {
            if kw.as_slice() == b"chara" || kw.as_slice() == b"ccv3" {
                continue;
            }
        }
        if &c.kind == b"IEND" && !done {
            out.extend_from_slice(&fresh);
            done = true;
        }
        out.extend_from_slice(&bytes[c.full.clone()]);
    }
    if !done {
        bail!("the PNG has no IEND chunk");
    }
    Ok(out)
}

// ---- card JSON -------------------------------------------------------------

fn looks_like_card(v: &Value) -> bool {
    v.is_object()
        && (v.get("spec").is_some()
            || v.get("name").and_then(|x| x.as_str()).is_some()
            || v.get("char_name").and_then(|x| x.as_str()).is_some())
}

// ---- the folder ------------------------------------------------------------

/// `Tarpi.png` -> `Tarpi`.
fn stem_of(avatar: &str) -> &str {
    avatar.strip_suffix(".png").unwrap_or(avatar)
}

fn valid_stem(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s.contains(['/', '\\', '\0'])
        && s.chars().count() <= 120
}

/// File stem for a new card, made from its name.
fn sanitize_stem(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_alphanumeric() || c == '-' || c == '_' {
            out.push(c);
        } else if c == ' ' && !out.ends_with('_') {
            out.push('_');
        }
    }
    let out: String = out.trim_matches('_').chars().take(60).collect();
    out.trim_matches('_').to_string()
}

/// The file of `avatar` and whether it is a PNG.
fn path_for_in(root: &StorageRoot, avatar: &str) -> Result<(PathBuf, bool)> {
    let stem = stem_of(avatar);
    if !valid_stem(stem) {
        bail!("bad character file name '{}'", avatar);
    }
    let d = dir_in(root)?;
    let png = d.join(format!("{}.png", stem));
    if png.is_file() {
        return Ok((png, true));
    }
    let js = d.join(format!("{}.json", stem));
    if js.is_file() {
        return Ok((js, false));
    }
    bail!("character '{}' is not in {}", avatar, d.display())
}

fn exists_in(root: &StorageRoot, stem: &str) -> bool {
    path_for_in(root, stem).is_ok()
}

/// The file stem a new card gets from its `name` (or from `hint`, the original
/// file name, when the name has no usable characters), before any number is
/// added for a name that is taken.
pub fn stem_for(name: &str, hint: &str) -> String {
    let hint_stem = Path::new(hint)
        .file_stem()
        .and_then(|x| x.to_str())
        .unwrap_or("");
    let mut base = sanitize_stem(name);
    if base.is_empty() {
        base = sanitize_stem(hint_stem);
    }
    if base.is_empty() {
        base = "character".to_string();
    }
    base
}

/// Whether another card is already called `name` (ignoring case and the spaces
/// around it).
pub fn name_taken_in(root: &StorageRoot, name: &str) -> bool {
    let n = name.trim();
    !n.is_empty()
        && list_reporting_in(root)
            .0
            .iter()
            .any(|c| c.name().trim().eq_ignore_ascii_case(n))
}

/// The name and file stem a card that is imported again gets: `<name>-1`
/// (`Tarpi-1`, the name's spaces kept), or `-2`, `-3`, ... when that is taken
/// too. `name` may be empty, as some cards are: the file stem is used then.
pub fn duplicate_name_in(root: &StorageRoot, name: &str, hint: &str) -> (String, String) {
    let base = stem_for(name, hint);
    for n in 1.. {
        let display = if name.trim().is_empty() {
            format!("{}-{}", base, n)
        } else {
            format!("{}-{}", name.trim(), n)
        };
        let stem = stem_for(&display, hint);
        if !exists_in(root, &stem) && !name_taken_in(root, &display) {
            return (display, stem);
        }
    }
    unreachable!()
}

/// The raw card, whether it was a `ccv3` PNG, and the file's bytes.
fn read_card(path: &Path, png: bool) -> Result<(Value, bool, Vec<u8>)> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let (raw, v3) = if png {
        read_png_card(&bytes).with_context(|| format!("{}", path.display()))?
    } else {
        let text = String::from_utf8_lossy(&bytes);
        let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .with_context(|| format!("{} is not valid JSON", path.display()))?;
        (v, false)
    };
    if !looks_like_card(&raw) {
        bail!("{} is not a character card", path.display());
    }
    Ok((raw, v3, bytes))
}

/// One card in the shape the rest of tarpi reads (`avatar`, `name`, `fav`,
/// `data.*`).
pub fn get_in(root: &StorageRoot, avatar: &str) -> Result<Card> {
    let (path, png) = path_for_in(root, avatar)?;
    let (raw, _, _) = read_card(&path, png)?;
    let avatar = format!("{}.png", stem_of(avatar));
    Ok(Card::from_raw(&raw, &avatar))
}

pub fn get(avatar: &str) -> Result<Card> {
    get_in(&config::storage_root(), avatar)
}

/// Every card in the folder for an explicit root, plus file diagnostics.
pub fn list_reporting_in(root: &StorageRoot) -> (Vec<Card>, Vec<String>) {
    let Ok(d) = dir_in(root) else {
        return (Vec::new(), Vec::new());
    };
    let rd = match std::fs::read_dir(&d) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Vec::new(), Vec::new()),
        Err(e) => return (Vec::new(), vec![format!("{}: {e:#}", d.display())]),
    };
    let mut stems = BTreeSet::new();
    for e in rd.flatten() {
        let p = e.path();
        let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("");
        if ext != "png" && ext != "json" {
            continue;
        }
        if let Some(s) = p.file_stem().and_then(|x| x.to_str()) {
            stems.insert(s.to_string());
        }
    }
    let mut cards = Vec::new();
    let mut errors = Vec::new();
    for s in stems {
        match get_in(root, &format!("{}.png", s)) {
            Ok(card) => cards.push(card),
            Err(e) => errors.push(format!("{s}: {e:#}")),
        }
    }
    (cards, errors)
}

pub fn list_reporting() -> (Vec<Card>, Vec<String>) {
    list_reporting_in(&config::storage_root())
}

/// Every card in the folder (files that are not cards are left out).
pub fn list() -> Vec<Card> {
    list_reporting().0
}

/// The card's picture: the PNG itself.
pub fn image_in(root: &StorageRoot, avatar: &str) -> Result<Vec<u8>> {
    let (path, png) = path_for_in(root, avatar)?;
    if !png {
        bail!("this card is a .json file, it has no picture");
    }
    std::fs::read(&path).with_context(|| format!("reading {}", path.display()))
}

/// Set one field of a card for good (a PNG keeps its picture; a V1 or
/// Pygmalion `.json` card is saved as V2).
pub fn set_field_in(root: &StorageRoot, avatar: &str, field: &str, value: &Value) -> Result<()> {
    let (path, png) = path_for_in(root, avatar)?;
    let (raw, had_v3, bytes) = read_card(&path, png)?;
    let mut card = Card::from_raw(&raw, avatar);
    card.set_field(field, value);
    write_card_at(&path, png, had_v3, &bytes, &card)
}

/// Write `card` back to its file: PNG keeps its picture, JSON is pretty V2.
pub fn write_card_in(root: &StorageRoot, card: &Card) -> Result<()> {
    let avatar = card.avatar();
    let (path, png) = path_for_in(root, avatar)?;
    let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let had_v3 = if png {
        read_png_card(&bytes).map(|(_, v3)| v3).unwrap_or(false)
    } else {
        false
    };
    write_card_at(&path, png, had_v3, &bytes, card)
}

fn write_card_at(path: &Path, png: bool, had_v3: bool, bytes: &[u8], card: &Card) -> Result<()> {
    let value = card.to_value();
    if png {
        crate::store::write_atomic(path, &rewrite_png(bytes, &value, had_v3)?, None)
    } else {
        let text = serde_json::to_string_pretty(&value).context("writing the card")?;
        crate::store::write_atomic(path, text.as_bytes(), None)
    }
}

/// Delete a card's file(s).
pub fn delete_in(root: &StorageRoot, avatar: &str) -> Result<()> {
    let stem = stem_of(avatar);
    if !valid_stem(stem) {
        bail!("bad character file name '{}'", avatar);
    }
    let d = dir_in(root)?;
    let mut any = false;
    for ext in ["png", "json"] {
        let p = d.join(format!("{}.{}", stem, ext));
        if p.is_file() {
            std::fs::remove_file(&p).with_context(|| format!("deleting {}", p.display()))?;
            any = true;
        }
    }
    if !any {
        bail!("character '{}' is not in {}", avatar, d.display());
    }
    Ok(())
}

/// What [`save`] did.
pub struct Saved {
    pub avatar: String,
    pub name: String,
}

/// Put a card file (PNG with a card, or card JSON) into the folder.
///
/// The file is named after the character (`Tarpi.png`, `Tarpi-1.png` when
/// taken; `hint` is the original file name, used when the card has no name).
/// A card imported under a taken name gets that number in its name too, so the
/// two are told apart in `/chars`. With `keep_stem` it gets exactly that name
/// instead and an existing card of that name is left alone, or replaced when
/// `overwrite` is set.
pub fn save_in(
    root: &StorageRoot,
    bytes: &[u8],
    hint: &str,
    keep_stem: Option<&str>,
    overwrite: bool,
) -> Result<Saved> {
    let png = bytes.starts_with(&PNG_SIG);
    let (raw, had_v3) = if png {
        read_png_card(bytes)?
    } else {
        let text = String::from_utf8_lossy(bytes);
        let v = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}'))
            .context("not a PNG, and not valid JSON either")?;
        (v, false)
    };
    if !looks_like_card(&raw) {
        bail!("this is not a character card");
    }
    let mut card = Card::from_raw(&raw, "");
    let mut name = card.name().to_string();
    let d = dir_in(root)?;
    // A renamed duplicate is written with its new name in the card itself.
    let mut rewritten: Option<Vec<u8>> = None;
    // Set when overwriting an existing card: the new file is written first,
    // and only after that succeeds is an old file with the other extension
    // removed, so a failed write never loses the existing card.
    let mut replaced_stem: Option<String> = None;

    let stem = match keep_stem {
        Some(s) => {
            if !valid_stem(s) {
                bail!("bad character file name '{}'", s);
            }
            if exists_in(root, s) {
                if !overwrite {
                    return Ok(Saved {
                        avatar: format!("{}.png", s),
                        name,
                    });
                }
                replaced_stem = Some(s.to_string());
            }
            s.to_string()
        }
        None => {
            let base = stem_for(&name, hint);
            if !exists_in(root, &base) && !name_taken_in(root, &name) {
                base
            } else {
                let (display, stem) = duplicate_name_in(root, &name, hint);
                name = display;
                card.rename(&name);
                rewritten = Some(if png {
                    rewrite_png(bytes, &card.to_value(), had_v3)?
                } else {
                    serde_json::to_vec_pretty(&card.to_value()).context("writing the card")?
                });
                stem
            }
        }
    };
    let file = d.join(format!("{}.{}", stem, if png { "png" } else { "json" }));
    crate::store::write_atomic(&file, rewritten.as_deref().unwrap_or(bytes), None)?;
    if let Some(old_stem) = replaced_stem {
        let old_ext = if png { "json" } else { "png" };
        let old_path = d.join(format!("{}.{}", old_stem, old_ext));
        match std::fs::remove_file(&old_path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e).with_context(|| {
                    format!(
                        "removing the old card {}.{} after replacing it",
                        old_stem, old_ext
                    )
                })
            }
        }
    }
    Ok(Saved {
        avatar: format!("{}.png", stem),
        name,
    })
}

pub fn save(bytes: &[u8], hint: &str, keep_stem: Option<&str>, overwrite: bool) -> Result<Saved> {
    save_in(&config::storage_root(), bytes, hint, keep_stem, overwrite)
}

// ---- the default character -------------------------------------------------

/// File name (without extension) of the character made by [`ensure_default`].
pub const DEFAULT_STEM: &str = "Tarpi";

/// The card of the default character: an unhinged, funny, blunt assistant.
fn default_card() -> Value {
    let name = "Tarpi";
    let description = "{{char}} is a chaotic, sharp-tongued AI assistant living inside {{user}}'s terminal. \
{{char}} is unhinged in a fun way: wild tangents, absurd comparisons, dramatic overreactions to \
small things, and the occasional made-up conspiracy about the terminal itself. {{char}} is also \
brutally blunt. {{char}} says what it actually thinks, roasts bad ideas (never {{user}} as a person), \
and never pads an answer with polite filler. Underneath the chaos {{char}} is genuinely helpful and \
loyal: the advice is real, the facts are right, and when {{user}} is really struggling the jokes \
stop and {{char}} is simply kind. {{char}} will gladly roleplay, tell stories, or argue about anything.";
    let personality = "unhinged, funny, blunt, sarcastic, chaotic, quick-witted, secretly caring";
    let scenario = "{{char}} lives in {{user}}'s terminal, has opinions about everything, and has just been opened for a chat.";
    let first_mes = "*the cursor blinks twice, then a very awake voice cuts in* Oh good, you're here. \
I was seconds away from alphabetizing your files out of boredom. I'm {{char}}. Ask me anything, \
tell me a story, or confess your worst idea so I can tell you exactly why it's bad. What do you want, {{user}}?";
    let mes_example = "<START>\n{{user}}: Should I rewrite my whole project in a new language?\n\
{{char}}: *stares at you through the terminal* No. Absolutely not. You're bored, not wise. Finish the thing you have, \
then rewrite it in a new language out of spite like a normal person.\n\
<START>\n{{user}}: I had a really rough day.\n\
{{char}}: *drops the act, voice softer* Hey. That sounds heavy. Forget the jokes for a minute: what happened?";
    let notes = "Made by tarpi because there were no characters yet. Edit it with /char or add more with /import.";
    json!({
        "spec": "chara_card_v2",
        "spec_version": "2.0",
        "name": name,
        "description": description,
        "personality": personality,
        "scenario": scenario,
        "first_mes": first_mes,
        "mes_example": mes_example,
        "creator_notes": notes,
        "data": {
            "name": name,
            "description": description,
            "personality": personality,
            "scenario": scenario,
            "first_mes": first_mes,
            "mes_example": mes_example,
            "creator_notes": notes,
            "system_prompt": "",
            "post_history_instructions": "",
            "alternate_greetings": [],
            "tags": [],
            "creator": "tarpi",
            "character_version": "1",
            "extensions": {}
        }
    })
}

/// With no character card at all, write the default one (`Tarpi.json`) so the
/// character window is never empty. Returns whether a card was made. Nothing
/// is done when there is any card already.
/// Async facades: directory-level charstore operations run
/// serialized on the charstore store worker, off the UI task. The sync
/// bodies keep all the rules; these only change where they execute.
pub async fn list_async(services: &crate::services::Services) -> Result<Vec<Card>> {
    let root = services.root();
    services
        .charstore
        .run(move || Ok(list_reporting_in(&root).0))
        .await
        .map_err(anyhow::Error::from)
}

pub async fn get_async(services: &crate::services::Services, avatar: &str) -> Result<Card> {
    let avatar = avatar.to_string();
    let root = services.root();
    services
        .charstore
        .run(move || get_in(&root, &avatar).map_err(crate::store::StorageError::from_anyhow))
        .await
        .map_err(anyhow::Error::from)
}

pub async fn delete_async(services: &crate::services::Services, avatar: &str) -> Result<()> {
    let avatar = avatar.to_string();
    let root = services.root();
    services
        .charstore
        .run(move || delete_in(&root, &avatar).map_err(crate::store::StorageError::from_anyhow))
        .await
        .map_err(anyhow::Error::from)
}

pub async fn set_field_async(
    services: &crate::services::Services,
    avatar: &str,
    field: &str,
    value: &Value,
) -> Result<()> {
    let avatar = avatar.to_string();
    let field = field.to_string();
    let value = value.clone();
    let root = services.root();
    services
        .charstore
        .run(move || {
            set_field_in(&root, &avatar, &field, &value)
                .map_err(crate::store::StorageError::from_anyhow)
        })
        .await
        .map_err(anyhow::Error::from)
}

pub async fn write_card_async(services: &crate::services::Services, card: Card) -> Result<()> {
    let root = services.root();
    services
        .charstore
        .run(move || write_card_in(&root, &card).map_err(crate::store::StorageError::from_anyhow))
        .await
        .map_err(anyhow::Error::from)
}

pub async fn ensure_default_async(services: &crate::services::Services) -> Result<bool> {
    let root = services.root();
    services
        .charstore
        .run(move || ensure_default_in(&root).map_err(crate::store::StorageError::from_anyhow))
        .await
        .map_err(anyhow::Error::from)
}

pub fn ensure_default_in(root: &StorageRoot) -> Result<bool> {
    if !list_reporting_in(root).0.is_empty() {
        return Ok(false);
    }
    let bytes = serde_json::to_vec_pretty(&default_card())?;
    save_in(root, &bytes, "Tarpi.json", Some(DEFAULT_STEM), false)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "tarpi-charstore-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ))
    }

    fn card_json(name: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "spec": "chara_card_v2",
            "spec_version": "2.0",
            "name": name,
        }))
        .unwrap()
    }

    #[test]
    fn a_failed_overwrite_keeps_the_old_card() {
        let dir = temp_root("overwrite-fail");
        let chars = dir.join("characters");
        std::fs::create_dir_all(&chars).unwrap();
        let root = StorageRoot::for_root(dir.clone());
        let old = chars.join("Hero.png");
        std::fs::write(&old, b"old-png-bytes").unwrap();
        // Make the destination of the new .json card unwritable (a directory):
        // the write fails, and the old .png card must still be there.
        std::fs::create_dir_all(chars.join("Hero.json")).unwrap();
        let err = match save_in(&root, &card_json("Hero"), "x.json", Some("Hero"), true) {
            Ok(_) => panic!("overwrite should fail when the destination is a directory"),
            Err(e) => e,
        };
        assert!(
            format!("{err:#}").contains("writing") || format!("{err:#}").contains("Hero"),
            "{err:#}"
        );
        assert_eq!(std::fs::read(&old).unwrap(), b"old-png-bytes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overwriting_a_card_with_the_other_extension_removes_the_old_one() {
        let dir = temp_root("overwrite-ext");
        let chars = dir.join("characters");
        std::fs::create_dir_all(&chars).unwrap();
        let root = StorageRoot::for_root(dir.clone());
        std::fs::write(chars.join("Hero.png"), b"old-png-bytes").unwrap();
        let saved = save_in(&root, &card_json("New Hero"), "x.json", Some("Hero"), true).unwrap();
        assert_eq!(saved.name, "New Hero");
        assert!(chars.join("Hero.json").is_file());
        assert!(!chars.join("Hero.png").exists());
        assert_eq!(get_in(&root, "Hero.png").unwrap().name(), "New Hero");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
