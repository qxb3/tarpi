//! Character cards: the typed model with unknown fields preserved.

use crate::jv::*;
use crate::lorebook::Lorebook;
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DepthPrompt {
    pub prompt: String,
    pub depth: usize,
    pub role: String,
}

/// The parts of a character card that matter for chatting.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Character {
    pub avatar: String,
    pub name: String,
    /// Numeric character id used to pick a per-character preset `prompt_order`
    /// group. Imported cards carry SillyTavern's index as
    /// `data.extensions.tarpi_character_id`.
    pub character_id: Option<i64>,
    /// Card tags (`data.tags`), used by lorebook character filters.
    pub tags: Vec<String>,
    pub description: String,
    pub personality: String,
    pub scenario: String,
    pub first_mes: String,
    pub mes_example: String,
    pub system_prompt: String,
    pub post_history_instructions: String,
    pub alternate_greetings: Vec<String>,
    pub depth_prompt: Option<DepthPrompt>,
    /// The card's `character_book`, if it has one that can do anything.
    pub lorebook: Option<Lorebook>,
}

impl Character {
    /// Mutable setters: prompt/card code changes a character through these
    /// instead of poking fields, and the owning `Card` applies the same
    /// updates while its private extra maps keep every unknown field.
    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
    }

    pub fn set_description(&mut self, text: impl Into<String>) {
        self.description = text.into();
    }

    pub fn set_personality(&mut self, text: impl Into<String>) {
        self.personality = text.into();
    }

    pub fn set_scenario(&mut self, text: impl Into<String>) {
        self.scenario = text.into();
    }

    pub fn set_first_mes(&mut self, text: impl Into<String>) {
        self.first_mes = text.into();
    }

    pub fn set_mes_example(&mut self, text: impl Into<String>) {
        self.mes_example = text.into();
    }

    pub fn set_system_prompt(&mut self, text: impl Into<String>) {
        self.system_prompt = text.into();
    }

    pub fn set_post_history_instructions(&mut self, text: impl Into<String>) {
        self.post_history_instructions = text.into();
    }

    pub fn set_alternate_greetings(&mut self, greetings: Vec<String>) {
        self.alternate_greetings = greetings;
    }

    pub fn add_alternate_greeting(&mut self, text: impl Into<String>) {
        self.alternate_greetings.push(text.into());
    }

    pub fn replace_alternate_greeting(&mut self, idx: usize, text: String) -> bool {
        if let Some(slot) = self.alternate_greetings.get_mut(idx) {
            *slot = text;
            true
        } else {
            false
        }
    }

    pub fn remove_alternate_greeting(&mut self, idx: usize) -> Option<String> {
        (idx < self.alternate_greetings.len()).then(|| self.alternate_greetings.remove(idx))
    }

    pub fn set_depth_prompt(&mut self, prompt: Option<DepthPrompt>) {
        self.depth_prompt = prompt;
    }
}

/// A normalized character card: typed fields for everything tarpi reads and
/// writes, plus private maps for every field it does not model so a load /
/// save round trip keeps unknown fields verbatim.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Card {
    avatar: String,
    spec: String,
    spec_version: String,
    fav: bool,
    character: Character,
    /// Unknown top-level fields.
    extra: Map<String, Value>,
    /// Unknown fields inside `data`.
    data_extra: Map<String, Value>,
    /// Unknown entries inside `data.extensions` (depth_prompt is typed).
    extensions_extra: Map<String, Value>,
}

const TOP_FIELDS: [&str; 7] = [
    "name",
    "description",
    "personality",
    "scenario",
    "first_mes",
    "mes_example",
    "creator_notes",
];

fn is_true(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true",
        _ => false,
    }
}

/// A V1 or Pygmalion card as a V2 one.
fn upgrade(raw: &Value) -> Value {
    let s = |k: &str| jstr(raw, k);
    // Some Pygmalion exports carry a generic `name` next to their own
    // `char_name`/`char_persona` fields. Any Pygmalion field marks the card,
    // and each field falls back to its V1 counterpart when blank.
    let is_pygmalion = [
        "char_name",
        "char_persona",
        "char_greeting",
        "world_scenario",
        "example_dialogue",
    ]
    .iter()
    .any(|k| raw.get(*k).is_some());
    let pick = |first: &str, fallback: &str| -> String {
        let a = s(first);
        if a.trim().is_empty() {
            s(fallback)
        } else {
            a
        }
    };
    let (name, description, personality, scenario, first_mes, mes_example) = if is_pygmalion {
        (
            pick("char_name", "name"),
            pick("char_persona", "description"),
            s("personality"),
            pick("world_scenario", "scenario"),
            pick("char_greeting", "first_mes"),
            pick("example_dialogue", "mes_example"),
        )
    } else {
        (
            s("name"),
            s("description"),
            s("personality"),
            s("scenario"),
            s("first_mes"),
            s("mes_example"),
        )
    };
    json!({
        "spec": "chara_card_v2",
        "spec_version": "2.0",
        "name": name,
        "description": description,
        "personality": personality,
        "scenario": scenario,
        "first_mes": first_mes,
        "mes_example": mes_example,
        "creator_notes": s("creatorcomment"),
        "fav": is_true(raw.get("fav")),
        "data": {
            "name": name,
            "description": description,
            "personality": personality,
            "scenario": scenario,
            "first_mes": first_mes,
            "mes_example": mes_example,
            "creator_notes": s("creatorcomment"),
            "system_prompt": "",
            "post_history_instructions": "",
            "alternate_greetings": [],
            "tags": [],
            "creator": "",
            "character_version": "",
            "extensions": {},
        },
    })
}

/// Deterministic numeric prompt-order id for a character card created
/// natively (not imported from SillyTavern's server list). Kept out of the
/// global/default and small ST server-index range so it can key a
/// per-character `prompt_order` group in `/presets`.
pub fn native_character_id(key: &str) -> i64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.trim().to_lowercase().as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    1_000_000_000_000 + (h % 1_000_000_000_000) as i64
}

impl Character {
    /// The numeric id used to select a per-character preset `prompt_order`:
    /// the stored SillyTavern / manual id, else a stable native id derived
    /// from the card's avatar (or name).
    pub fn effective_character_id(&self) -> Option<i64> {
        if let Some(id) = self.character_id {
            return Some(id);
        }
        let key = if !self.avatar.trim().is_empty() {
            self.avatar.as_str()
        } else {
            self.name.as_str()
        };
        (!key.trim().is_empty()).then(|| native_character_id(key))
    }
}

impl Card {
    /// Parse any supported card (V1, V2, V3 or Pygmalion) into the typed
    /// model, retaining every unknown field in private `extra` maps.
    pub fn from_raw(raw: &Value, avatar: &str) -> Card {
        let spec_raw = raw.get("spec").and_then(|s| s.as_str()).unwrap_or("");
        let has_data = raw.get("data").map(|d| d.is_object()).unwrap_or(false);
        let _ = spec_raw;
        let v = if has_data { raw.clone() } else { upgrade(raw) };
        let null = Value::Null;
        let data = v.get("data").filter(|d| d.is_object()).unwrap_or(&null);
        let pick = |key: &str| -> String {
            let d = jstr(data, key);
            if !d.trim().is_empty() {
                d
            } else {
                jstr(&v, key)
            }
        };

        let alternate_greetings = data
            .get("alternate_greetings")
            .and_then(|a| a.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str())
                    .filter(|x| !x.trim().is_empty())
                    .map(|x| x.to_string())
                    .collect::<Vec<String>>()
            })
            .unwrap_or_default();

        let extensions = data.get("extensions").unwrap_or(&null);
        let depth_prompt = extensions.get("depth_prompt").and_then(|d| {
            let prompt = jstr(d, "prompt");
            if prompt.trim().is_empty() {
                return None;
            }
            let role = match jstr(d, "role").as_str() {
                "user" => "user",
                "assistant" => "assistant",
                _ => "system",
            };
            Some(DepthPrompt {
                prompt,
                depth: ji64(d, "depth", 4).max(0) as usize,
                role: role.to_string(),
            })
        });

        let mut name = pick("name");
        if name.trim().is_empty() {
            name = "Character".to_string();
        }
        let avatar = if !avatar.trim().is_empty() {
            avatar.to_string()
        } else {
            let a = jstr(&v, "avatar");
            if a.trim().is_empty() {
                String::new()
            } else {
                a
            }
        };

        let mut extra = Map::new();
        if let Some(obj) = v.as_object() {
            for (k, val) in obj {
                if matches!(
                    k.as_str(),
                    "spec"
                        | "spec_version"
                        | "name"
                        | "description"
                        | "personality"
                        | "scenario"
                        | "first_mes"
                        | "mes_example"
                        | "data"
                        | "avatar"
                        | "fav"
                ) {
                    continue;
                }
                extra.insert(k.clone(), val.clone());
            }
        }
        let mut data_extra = Map::new();
        if let Some(obj) = data.as_object() {
            for (k, val) in obj {
                if matches!(
                    k.as_str(),
                    "name"
                        | "description"
                        | "personality"
                        | "scenario"
                        | "first_mes"
                        | "mes_example"
                        | "system_prompt"
                        | "post_history_instructions"
                        | "alternate_greetings"
                        | "tags"
                        | "extensions"
                ) {
                    continue;
                }
                data_extra.insert(k.clone(), val.clone());
            }
        }
        let mut extensions_extra = Map::new();
        if let Some(obj) = extensions.as_object() {
            for (k, val) in obj {
                if k == "depth_prompt" {
                    continue;
                }
                extensions_extra.insert(k.clone(), val.clone());
            }
        }
        let character_id = extensions
            .get("tarpi_character_id")
            .and_then(Value::as_i64)
            .or_else(|| extensions.get("character_id").and_then(Value::as_i64))
            .or_else(|| v.get("character_id").and_then(Value::as_i64));
        let tags: Vec<String> = data
            .get("tags")
            .or_else(|| v.get("tags"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let fav =
            is_true(raw.get("fav")) || is_true(data.get("extensions").and_then(|e| e.get("fav")));
        Card {
            avatar,
            spec: jstr(&v, "spec"),
            spec_version: jstr(&v, "spec_version"),
            fav,
            character: Character {
                avatar: String::new(),
                name,
                character_id,
                tags,
                description: pick("description"),
                personality: pick("personality"),
                scenario: pick("scenario"),
                first_mes: pick("first_mes"),
                mes_example: pick("mes_example"),
                system_prompt: jstr(data, "system_prompt"),
                post_history_instructions: jstr(data, "post_history_instructions"),
                alternate_greetings,
                depth_prompt,
                lorebook: Lorebook::from_card_data(data),
            },
            extra,
            data_extra,
            extensions_extra,
        }
    }

    /// This card as the normalized V2/V3 JSON stored in the file and embedded
    /// in a PNG. Unknown fields from the private extra maps are written back.
    pub fn to_value(&self) -> Value {
        let ch = &self.character;
        let mut top = self.extra.clone();
        let spec = if self.spec.is_empty() {
            "chara_card_v2"
        } else {
            &self.spec
        };
        let spec_version = if self.spec_version.is_empty() {
            "2.0"
        } else {
            &self.spec_version
        };
        top.insert("spec".into(), json!(spec));
        top.insert("spec_version".into(), json!(spec_version));
        top.insert("name".into(), json!(ch.name));
        top.insert("description".into(), json!(ch.description));
        top.insert("personality".into(), json!(ch.personality));
        top.insert("scenario".into(), json!(ch.scenario));
        top.insert("first_mes".into(), json!(ch.first_mes));
        top.insert("mes_example".into(), json!(ch.mes_example));
        top.insert("fav".into(), json!(self.fav));
        if !self.avatar.trim().is_empty() {
            top.insert("avatar".into(), json!(self.avatar));
        }

        let mut data = self.data_extra.clone();
        data.insert("name".into(), json!(ch.name));
        data.insert("description".into(), json!(ch.description));
        data.insert("personality".into(), json!(ch.personality));
        data.insert("scenario".into(), json!(ch.scenario));
        data.insert("first_mes".into(), json!(ch.first_mes));
        data.insert("mes_example".into(), json!(ch.mes_example));
        data.insert("system_prompt".into(), json!(ch.system_prompt));
        data.insert(
            "post_history_instructions".into(),
            json!(ch.post_history_instructions),
        );
        data.insert("alternate_greetings".into(), json!(ch.alternate_greetings));
        data.insert("tags".into(), json!(ch.tags));
        let mut ext = self.extensions_extra.clone();
        if let Some(id) = ch.character_id {
            ext.insert("tarpi_character_id".into(), json!(id));
        }
        if let Some(dp) = &ch.depth_prompt {
            ext.insert(
                "depth_prompt".into(),
                json!({
                    "prompt": dp.prompt,
                    "depth": dp.depth,
                    "role": dp.role,
                }),
            );
        }
        data.insert("extensions".into(), Value::Object(ext));
        top.insert("data".into(), Value::Object(data));
        Value::Object(top)
    }

    pub fn avatar(&self) -> &str {
        &self.avatar
    }

    pub fn name(&self) -> &str {
        &self.character.name
    }

    pub fn fav(&self) -> bool {
        self.fav
    }

    #[cfg(test)]
    pub fn character(&self) -> &Character {
        &self.character
    }

    pub fn into_character(mut self) -> Character {
        self.character.avatar = self.avatar;
        self.character
    }

    pub fn rename(&mut self, name: &str) {
        self.character.set_name(name);
    }

    pub fn first_mes(&self) -> &str {
        &self.character.first_mes
    }

    pub fn set_first_mes(&mut self, text: &str) {
        self.character.set_first_mes(text);
    }

    pub fn alternate_greetings(&self) -> &[String] {
        &self.character.alternate_greetings
    }

    pub fn set_alternate_greetings(&mut self, greetings: Vec<String>) {
        self.character.set_alternate_greetings(greetings);
    }

    /// The card's raw `character_book` value, for lorebook import/copying.
    pub fn character_book(&self) -> Option<&Value> {
        self.data_extra.get("character_book")
    }

    /// Apply one edited field (from `/char` or a greeting edit).
    pub fn set_field(&mut self, field: &str, value: &Value) {
        let s = || value.as_str().unwrap_or("").to_string();
        match field {
            "name" => self.character.set_name(s()),
            "description" => self.character.set_description(s()),
            "personality" => self.character.set_personality(s()),
            "scenario" => self.character.set_scenario(s()),
            "first_mes" => self.character.set_first_mes(s()),
            "mes_example" => self.character.set_mes_example(s()),
            "system_prompt" => self.character.set_system_prompt(s()),
            "post_history_instructions" => self.character.set_post_history_instructions(s()),
            "alternate_greetings" => {
                self.character.set_alternate_greetings(
                    value
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str())
                                .filter(|x| !x.trim().is_empty())
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                );
            }
            "depth_prompt" => {
                let prompt = jstr(value, "prompt");
                self.character
                    .set_depth_prompt(if prompt.trim().is_empty() {
                        None
                    } else {
                        Some(DepthPrompt {
                            prompt,
                            depth: ji64(value, "depth", 4).max(0) as usize,
                            role: match jstr(value, "role").as_str() {
                                "user" => "user",
                                "assistant" => "assistant",
                                _ => "system",
                            }
                            .to_string(),
                        })
                    });
            }
            "character_id" | "tarpi_character_id" => {
                let id = value.as_i64();
                self.character.character_id = id;
                self.extensions_extra.remove("character_id");
                match id {
                    Some(n) => {
                        self.extensions_extra
                            .insert("tarpi_character_id".into(), json!(n));
                    }
                    None => {
                        self.extensions_extra.remove("tarpi_character_id");
                    }
                }
            }
            "fav" => self.fav = is_true(Some(value)),
            other => {
                self.data_extra.insert(other.to_string(), value.clone());
                if TOP_FIELDS.contains(&other) {
                    self.extra.insert(other.to_string(), value.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_round_trips_unknown_fields() {
        let raw = json!({
            "spec": "chara_card_v2",
            "spec_version": "2.0",
            "name": "Tarpi",
            "description": "A baker.",
            "fav": true,
            "custom_top": {"keep": [1, 2, 3]},
            "data": {
                "name": "Tarpi",
                "description": "A baker.",
                "alternate_greetings": ["Hi", "Hello"],
                "tags": ["cozy"],
                "character_book": {"entries": [{"keys": ["bread"], "content": "fresh"}]},
                "extensions": {"depth_prompt": {"prompt": "Be kind", "depth": 2, "role": "user"}, "other": 7}
            }
        });
        let mut card = Card::from_raw(&raw, "Tarpi.png");
        assert_eq!(card.name(), "Tarpi");
        assert!(card.fav());
        assert_eq!(card.character().alternate_greetings, vec!["Hi", "Hello"]);
        assert_eq!(
            card.character().depth_prompt.as_ref().unwrap().prompt,
            "Be kind"
        );
        assert!(card.character().lorebook.is_some());
        card.set_first_mes("New first");
        card.set_field("alternate_greetings", &json!(["One", "Two"]));
        let out = card.to_value();
        assert_eq!(out["name"], json!("Tarpi"));
        assert_eq!(out["first_mes"], json!("New first"));
        assert_eq!(out["data"]["first_mes"], json!("New first"));
        assert_eq!(out["custom_top"], json!({"keep": [1, 2, 3]}));
        assert_eq!(out["data"]["tags"], json!(["cozy"]));
        assert_eq!(card.character().tags, vec!["cozy"]);
        assert_eq!(out["data"]["unknown_data"], Value::Null);
        assert_eq!(out["data"]["extensions"]["other"], json!(7));
        assert_eq!(out["data"]["extensions"]["depth_prompt"]["depth"], json!(2));
        assert_eq!(
            out["data"]["character_book"]["entries"][0]["content"],
            json!("fresh")
        );
        // A second parse of our own output is identical.
        let again = Card::from_raw(&out, "Tarpi.png");
        assert_eq!(again.character().first_mes, "New first");
        assert_eq!(again.character().alternate_greetings, vec!["One", "Two"]);
        assert_eq!(again.character_book(), card.character_book());
        assert_eq!(again.to_value(), out);
    }

    #[test]
    fn character_id_extension_round_trips_and_parses() {
        let raw = json!({
            "name": "Tarpi",
            "data": {"name": "Tarpi", "extensions": {"tarpi_character_id": 7}}
        });
        let mut card = Card::from_raw(&raw, "Tarpi.png");
        assert_eq!(card.character.character_id, Some(7));
        let ch = card.clone().into_character();
        assert_eq!(ch.character_id, Some(7));
        card.set_field("tarpi_character_id", &json!(12));
        assert_eq!(card.character.character_id, Some(12));
        let out = card.to_value();
        assert_eq!(out["data"]["extensions"]["tarpi_character_id"], json!(12));
        let again = Card::from_raw(&out, "Tarpi.png");
        assert_eq!(again.character.character_id, Some(12));
        card.set_field("character_id", &Value::Null);
        assert_eq!(card.character.character_id, None);
        let out = card.to_value();
        assert!(out["data"]["extensions"]
            .get("tarpi_character_id")
            .is_none());
    }

    #[test]
    fn pygmalion_fields_win_even_when_a_generic_name_is_present() {
        let raw = json!({
            "name": "Not the card",
            "description": "V1 description",
            "char_name": "Pyg",
            "char_persona": "Pyg description",
            "char_greeting": "Pyg greeting",
            "world_scenario": "Pyg scenario",
            "example_dialogue": "Pyg example",
        });
        let card = Card::from_raw(&raw, "");
        let ch = card.character();
        assert_eq!(ch.name, "Pyg");
        assert_eq!(ch.description, "Pyg description");
        assert_eq!(ch.first_mes, "Pyg greeting");
        assert_eq!(ch.scenario, "Pyg scenario");
        assert_eq!(ch.mes_example, "Pyg example");
    }

    #[test]
    fn v1_cards_upgrade_and_keep_their_fields() {
        let raw = json!({
            "name": "Old",
            "description": "desc",
            "personality": "kind",
            "scenario": "rain",
            "first_mes": "hello",
            "mes_example": "ex",
            "creatorcomment": "notes",
            "fav": true
        });
        let card = Card::from_raw(&raw, "");
        assert_eq!(card.name(), "Old");
        assert_eq!(card.character().description, "desc");
        assert_eq!(card.character().first_mes, "hello");
        assert!(card.fav());
        let out = card.to_value();
        assert_eq!(out["spec"], json!("chara_card_v2"));
        assert_eq!(out["data"]["creator_notes"], json!("notes"));
    }
}
