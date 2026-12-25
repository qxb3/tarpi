//! Typed views over the slices of the settings blob tarpi reads and writes.
//!
//! The settings value is SillyTavern's `settings.json`: a large, external,
//! loosely-typed schema tarpi only partly owns. Typing the whole thing would
//! break the import round-trip (unknown fields must survive), so tarpi types
//! the slice it reads and writes in more than one place, and converts at this
//! boundary. Everything else stays a `Value` on purpose.
//!
//! Today the typed views are:
//! * [`PersonaInjection`] — `power_user.persona_description*`, written by
//!   [`crate::persona`] and read by the prompt builders.
//! * [`PowerUser`] — the other `power_user` keys the chat screen and the
//!   prompt builders read directly (`streaming_speed`, `trim_sentences`,
//!   `pin_examples`, `strip_examples`, `always_force_name2`, reply cleanup,
//!   display switches and custom stop strings).
//! * [`ApiSettings`] — `main_api`, the context/reply budget and the selected
//!   Text Completion connection (`max_context`, `amount_gen`,
//!   `textgenerationwebui_settings`).
//! * [`ContextTemplate`] and [`InstructTemplate`] — the formatted prompt
//!   templates (`power_user.context` / `power_user.instruct`).
//! * [`SysPromptSettings`] — the in-memory `power_user.sysprompt` block.
//! * [`PromptConfig`] — all of the above in one snapshot, which is what a
//!   prompt build is handed instead of the full settings blob.
//!
//! The samplers are already typed by [`crate::preset::Preset`], formatting is
//! stored in the typed [`crate::formatting::FormattingConfig`], cards in
//! [`crate::character::Card`], chat metadata in [`crate::chat::ChatMetadata`]
//! and chat messages in [`crate::chat::Message`].
//!
//! **Boundary:** the raw SillyTavern `settings.json` value only exists at the
//! import/export and test-compatibility boundary (`from_settings`, the legacy
//! `write_fields` / `apply` helpers). Runtime code assembles
//! [`PromptConfig`] directly from domain types via [`PromptConfig::from_domain`]
//! and never builds an overlay blob to read back. `raw_mut` is test-only.

use crate::jv::{jbool, ji64, jlenient_bool, jstr, set_i64, set_str};
use serde_json::{json, Value};

/// The in-memory settings blob, behind one named type.
///
/// It wraps SillyTavern's `settings.json` value: unknown fields have to
/// survive untouched, so the raw JSON is kept, but callers reach it through
/// typed views (`api`, `power_user`, `persona`, `prompt`) or the explicit
/// `raw`/`raw_mut` boundary instead of a loose `serde_json::Value` field.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings(Value);

impl Settings {
    pub fn new(value: Value) -> Settings {
        Settings(value)
    }

    pub fn raw(&self) -> &Value {
        &self.0
    }

    /// Mutable raw access, restricted to the legacy/test compatibility
    /// boundary: runtime config is assembled from domain types.
    #[cfg(test)]
    pub fn raw_mut(&mut self) -> &mut Value {
        &mut self.0
    }

    pub fn into_value(self) -> Value {
        self.0
    }

    pub fn api(&self) -> ApiSettings {
        ApiSettings::from_settings(&self.0)
    }

    pub fn power_user(&self) -> PowerUser {
        PowerUser::from_settings(&self.0)
    }

    pub fn persona(&self) -> PersonaInjection {
        PersonaInjection::from_settings(&self.0)
    }

    pub fn prompt(&self) -> PromptConfig {
        PromptConfig::from_settings(&self.0)
    }
}

impl From<Value> for Settings {
    fn from(v: Value) -> Settings {
        Settings(v)
    }
}

impl From<Settings> for Value {
    fn from(s: Settings) -> Value {
        s.0
    }
}

/// Where the active persona's description goes into the prompt, as
/// `power_user` stores it (`persona_description*`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PersonaInjection {
    pub description: String,
    /// 0 = story string, 1 = immediately after the character description,
    /// 4 = chat at `depth`, 2 / 3 = above / below the Author's Note,
    /// 9 = off (see [`crate::persona`]).
    pub position: i64,
    /// Chat messages from the end when `position` is 4.
    pub depth: i64,
    /// Role when `position` is 4: 0 system, 1 user, 2 assistant.
    pub role: i64,
    pub lorebook: String,
}

impl PersonaInjection {
    /// Read the view out of a settings value (missing keys take the defaults
    /// the prompt builders used before this type existed).
    pub fn from_settings(settings: &Value) -> PersonaInjection {
        let pu = settings.get("power_user").unwrap_or(&Value::Null);
        PersonaInjection {
            description: jstr(pu, "persona_description"),
            position: ji64(pu, "persona_description_position", 0),
            depth: ji64(pu, "persona_description_depth", 2).max(0),
            role: ji64(pu, "persona_description_role", 0).clamp(0, 2),
            lorebook: jstr(pu, "persona_description_lorebook"),
        }
    }

    /// Write the view back into a settings value, creating `power_user` when
    /// it is missing.
    pub fn write_into(&self, settings: &mut Value) {
        if !settings
            .get("power_user")
            .map(Value::is_object)
            .unwrap_or(false)
        {
            settings["power_user"] = json!({});
        }
        let pu = &mut settings["power_user"];
        set_str(pu, "persona_description", &self.description);
        set_i64(pu, "persona_description_position", self.position);
        set_i64(pu, "persona_description_depth", self.depth);
        set_i64(pu, "persona_description_role", self.role);
        set_str(pu, "persona_description_lorebook", &self.lorebook);
    }

    /// The chat depth clamped to a `usize` (never negative).
    pub fn depth_usize(&self) -> usize {
        self.depth.max(0) as usize
    }

    /// The chat role clamped to the 0/1/2 the chat format accepts.
    pub fn role_u8(&self) -> u8 {
        self.role.clamp(0, 2) as u8
    }
}

/// The `power_user` keys the chat screen and prompt builders read directly
/// (everything else under `power_user` is covered by a type of its own:
/// [`crate::formatting`] writes `context` / `instruct`, [`crate::preset`]
/// reads the samplers, [`PersonaInjection`] holds the persona block).
///
/// Reading through this instead of `jbool(pu, "…")` at each call site means a
/// renamed key is a compile error rather than a silent default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerUser {
    pub persona: PersonaInjection,
    /// Display-only throttle, streamed tokens per second (0 = as fast as it
    /// arrives).
    pub streaming_speed: usize,
    /// Trim a reply that stops mid-sentence. Set under `power_user` by tarpi,
    /// but SillyTavern keeps it in `power_user.context`, so both are read.
    pub trim_sentences: bool,
    pub pin_examples: bool,
    pub strip_examples: bool,
    /// How HTML/Markdown markup is shown in the chat: `render` (default),
    /// `strip` or `raw`. Legacy `hide_markup: true` reads as `strip`.
    pub markup_render: crate::markup::MarkupMode,
    /// How embedded images are shown: `render` (default), `text` (`[Image]`)
    /// or `hide`. Applies when `markup_render` is `render`.
    pub image_render: crate::markup::ImageRenderMode,
    /// Add `Char:` before a reply. `context.always_force_name2` wins when it
    /// is set; `power_user.always_force_name2` is the fallback, and true is
    /// the default when neither exists.
    pub always_force_name2: bool,
    /// Prefer the card's system prompt / post-history over the `/system` text.
    pub prefer_character_prompt: bool,
    pub prefer_character_jailbreak: bool,
    /// Stop at the first line break (`single_line` in `/formatting` Reply).
    pub single_line: bool,
    /// Collapse runs of blank lines in the prompt (`/formatting` Reply).
    pub collapse_newlines: bool,
    /// Extra stop strings (`custom_stopping_strings` as the JSON list the
    /// formatting editor writes).
    pub custom_stopping_strings: Vec<String>,
    /// Expand `{{macros}}` inside custom stop strings.
    pub custom_stopping_strings_macro: bool,
    /// How preset regex display scripts are shown: `native` (default) or `raw`.
    pub preset_display: String,
    /// How reasoning blocks are shown: `hidden`, `collapsed` (default) or `expanded`.
    pub thinking_display: String,
}

/// Parse the JSON list the formatting editor stores in
/// `custom_stopping_strings`. A missing, malformed or non-list value means no
/// custom stops (same fallback the old inline parser had).
fn parse_stop_strings(raw: &str) -> Vec<String> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

impl PowerUser {
    pub fn from_settings(settings: &Value) -> PowerUser {
        let null = Value::Null;
        let pu = settings.get("power_user").unwrap_or(&null);
        let ctx = pu.get("context").unwrap_or(&null);
        PowerUser {
            persona: PersonaInjection::from_settings(settings),
            streaming_speed: ji64(pu, "streaming_speed", 0).clamp(0, 9999) as usize,
            trim_sentences: jbool(ctx, "trim_sentences", false)
                || jbool(pu, "trim_sentences", false),
            pin_examples: jbool(pu, "pin_examples", false),
            strip_examples: jbool(pu, "strip_examples", false),
            markup_render: {
                let v = jstr(pu, "markup_render");
                if !v.is_empty() {
                    crate::markup::MarkupMode::from_setting(&v)
                } else if jlenient_bool(pu, "hide_markup", false) {
                    crate::markup::MarkupMode::Strip
                } else {
                    crate::markup::MarkupMode::Render
                }
            },
            image_render: crate::markup::ImageRenderMode::from_setting(&jstr(pu, "image_render")),
            always_force_name2: jbool(
                ctx,
                "always_force_name2",
                jbool(pu, "always_force_name2", true),
            ),
            prefer_character_prompt: jbool(pu, "prefer_character_prompt", true),
            prefer_character_jailbreak: jbool(pu, "prefer_character_jailbreak", true),
            single_line: jbool(pu, "single_line", false),
            collapse_newlines: jbool(pu, "collapse_newlines", false),
            custom_stopping_strings: parse_stop_strings(&jstr(pu, "custom_stopping_strings")),
            custom_stopping_strings_macro: jbool(pu, "custom_stopping_strings_macro", true),
            preset_display: {
                let v = jstr(pu, "preset_display");
                if v.is_empty() {
                    "native".to_string()
                } else {
                    v
                }
            },
            thinking_display: {
                let v = jstr(pu, "thinking_display");
                if v.is_empty() {
                    "collapsed".to_string()
                } else {
                    v
                }
            },
        }
    }
}

/// The typed `power_user` view of `settings`.
pub fn power_user(settings: &Value) -> PowerUser {
    PowerUser::from_settings(settings)
}

/// Which backend the settings point at, how much context/reply room it has,
/// and the selected Text Completion connection (`textgenerationwebui_settings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiSettings {
    /// `main_api` (`textgenerationwebui` for every tarpi connection).
    pub main_api: String,
    /// Maximum prompt + reply tokens (`max_context`).
    pub max_context: i64,
    /// Reply budget (`amount_gen`).
    pub amount_gen: i64,
    /// `textgenerationwebui_settings.type` (e.g. `chat`, `ollama`, `llamacpp`).
    pub textgen_type: String,
    /// `textgenerationwebui_settings.server_urls[textgen_type]`.
    pub server_url: String,
    /// Model name stored for the selected Text Completion type.
    pub model: String,
}

impl Default for ApiSettings {
    fn default() -> Self {
        ApiSettings {
            main_api: String::new(),
            max_context: 8192,
            amount_gen: 350,
            textgen_type: String::new(),
            server_url: String::new(),
            model: String::new(),
        }
    }
}

impl ApiSettings {
    pub fn from_settings(settings: &Value) -> ApiSettings {
        let t = settings
            .get("textgenerationwebui_settings")
            .unwrap_or(&Value::Null);
        let ty = jstr(t, "type");
        let urls = t.get("server_urls").unwrap_or(&Value::Null);
        let model_key = match ty.as_str() {
            "ooba" => "custom_model",
            "generic" => "generic_model",
            "vllm" => "vllm_model",
            "aphrodite" => "aphrodite_model",
            "ollama" => "ollama_model",
            "tabby" => "tabby_model",
            "llamacpp" => "llamacpp_model",
            _ => "",
        };
        ApiSettings {
            main_api: jstr(settings, "main_api"),
            max_context: ji64(settings, "max_context", 8192),
            amount_gen: ji64(settings, "amount_gen", 350),
            server_url: jstr(urls, &ty),
            model: if model_key.is_empty() {
                String::new()
            } else {
                jstr(t, model_key)
            },
            textgen_type: ty,
        }
    }

    /// Typed API/context settings for the active connection, assembled
    /// directly from the connection (no settings.json overlay).
    pub fn from_connection(c: Option<&crate::conn::Connection>) -> ApiSettings {
        let Some(c) = c else {
            return ApiSettings {
                main_api: "textgenerationwebui".to_string(),
                ..ApiSettings::default()
            };
        };
        let Some(p) = c.provider() else {
            return ApiSettings {
                main_api: "textgenerationwebui".to_string(),
                ..ApiSettings::default()
            };
        };
        let params = c.resolved();
        let (ctx, gen) = p.limits(&params);
        let ty = p.textgen_type().to_string();
        let model = crate::conn::configured_model(&p.params(), &params);
        ApiSettings {
            main_api: "textgenerationwebui".to_string(),
            max_context: ctx,
            amount_gen: gen,
            textgen_type: ty,
            server_url: c.base(),
            model,
        }
    }

    /// Whether `main_api` selects the Text Completion pipeline.
    pub fn is_textgen(&self) -> bool {
        self.main_api == "textgenerationwebui"
    }

    /// Whether this is a chat-completion Text Completion kind (the request
    /// carries chat `messages` instead of one text prompt).
    pub fn is_chat_completion(&self) -> bool {
        crate::textgen::is_chat_type(&self.textgen_type)
    }

    /// The context window clamped to the minimum the prompt builder accepts.
    pub fn context_window(&self) -> usize {
        self.max_context.max(256) as usize
    }

    /// The reply budget clamped to at least one token.
    pub fn reply_budget(&self) -> usize {
        self.amount_gen.max(1) as usize
    }
}

/// The `power_user.context` template values the prompt builder reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextTemplate {
    pub story_string: String,
    pub story_string_position: i64,
    pub story_string_depth: i64,
    pub story_string_role: i64,
    pub example_separator: String,
    pub chat_start: String,
    pub use_stop_strings: bool,
    pub names_as_stop_strings: bool,
}

impl Default for ContextTemplate {
    fn default() -> Self {
        ContextTemplate {
            story_string: String::new(),
            story_string_position: 0,
            story_string_depth: 1,
            story_string_role: 0,
            example_separator: String::new(),
            chat_start: String::new(),
            use_stop_strings: false,
            names_as_stop_strings: false,
        }
    }
}

impl ContextTemplate {
    pub fn from_value(v: &Value) -> ContextTemplate {
        ContextTemplate {
            story_string: jstr(v, "story_string"),
            story_string_position: ji64(v, "story_string_position", 0),
            story_string_depth: ji64(v, "story_string_depth", 1),
            story_string_role: ji64(v, "story_string_role", 0),
            example_separator: jstr(v, "example_separator"),
            chat_start: jstr(v, "chat_start"),
            use_stop_strings: jbool(v, "use_stop_strings", false),
            names_as_stop_strings: jbool(v, "names_as_stop_strings", false),
        }
    }

    pub fn from_settings(settings: &Value) -> ContextTemplate {
        let pu = settings.get("power_user").unwrap_or(&Value::Null);
        let ctx = pu.get("context").unwrap_or(&Value::Null);
        ContextTemplate::from_value(ctx)
    }

    /// The story-string depth clamped to a non-negative `usize`.
    pub fn story_depth(&self) -> usize {
        self.story_string_depth.max(0) as usize
    }

    /// The story-string role clamped to 0/1/2.
    pub fn story_role(&self) -> u8 {
        self.story_string_role.clamp(0, 2) as u8
    }

    /// Whether the story string is placed in the chat history (`position` 1).
    pub fn story_in_chat(&self) -> bool {
        self.story_string_position == 1
    }
}

/// The `power_user.instruct` template values, typed once at the settings
/// boundary instead of read with `jstr`/`jbool` per prompt build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructTemplate {
    pub enabled: bool,
    pub input_sequence: String,
    pub output_sequence: String,
    pub first_output_sequence: String,
    pub last_output_sequence: String,
    pub system_sequence: String,
    pub last_system_sequence: String,
    pub first_input_sequence: String,
    pub last_input_sequence: String,
    pub input_suffix: String,
    pub output_suffix: String,
    pub system_suffix: String,
    pub stop_sequence: String,
    pub wrap: bool,
    pub macro_on: bool,
    pub names_behavior: String,
    pub system_same_as_user: bool,
    pub skip_examples: bool,
    pub sequences_as_stop_strings: bool,
    pub story_string_prefix: String,
    pub story_string_suffix: String,
}

impl Default for InstructTemplate {
    fn default() -> Self {
        InstructTemplate {
            enabled: false,
            input_sequence: String::new(),
            output_sequence: String::new(),
            first_output_sequence: String::new(),
            last_output_sequence: String::new(),
            system_sequence: String::new(),
            last_system_sequence: String::new(),
            first_input_sequence: String::new(),
            last_input_sequence: String::new(),
            input_suffix: String::new(),
            output_suffix: String::new(),
            system_suffix: String::new(),
            stop_sequence: String::new(),
            wrap: true,
            macro_on: true,
            names_behavior: "force".to_string(),
            system_same_as_user: false,
            skip_examples: false,
            sequences_as_stop_strings: false,
            story_string_prefix: String::new(),
            story_string_suffix: String::new(),
        }
    }
}

impl InstructTemplate {
    pub fn from_value(v: &Value) -> InstructTemplate {
        let nb = jstr(v, "names_behavior");
        InstructTemplate {
            enabled: jbool(v, "enabled", false),
            input_sequence: jstr(v, "input_sequence"),
            output_sequence: jstr(v, "output_sequence"),
            first_output_sequence: jstr(v, "first_output_sequence"),
            last_output_sequence: jstr(v, "last_output_sequence"),
            system_sequence: jstr(v, "system_sequence"),
            last_system_sequence: jstr(v, "last_system_sequence"),
            first_input_sequence: jstr(v, "first_input_sequence"),
            last_input_sequence: jstr(v, "last_input_sequence"),
            input_suffix: jstr(v, "input_suffix"),
            output_suffix: jstr(v, "output_suffix"),
            system_suffix: jstr(v, "system_suffix"),
            stop_sequence: jstr(v, "stop_sequence"),
            wrap: jbool(v, "wrap", true),
            macro_on: jbool(v, "macro", true),
            names_behavior: if nb.is_empty() {
                "force".to_string()
            } else {
                nb
            },
            system_same_as_user: jbool(v, "system_same_as_user", false),
            skip_examples: jbool(v, "skip_examples", false),
            sequences_as_stop_strings: jbool(v, "sequences_as_stop_strings", false),
            story_string_prefix: jstr(v, "story_string_prefix"),
            story_string_suffix: jstr(v, "story_string_suffix"),
        }
    }

    pub fn from_settings(settings: &Value) -> InstructTemplate {
        let pu = settings.get("power_user").unwrap_or(&Value::Null);
        let ins = pu.get("instruct").unwrap_or(&Value::Null);
        InstructTemplate::from_value(ins)
    }
}

/// The in-memory `power_user.sysprompt` block written by [`crate::sysprompt`]
/// and read by the prompt builders.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SysPromptSettings {
    pub enabled: bool,
    pub name: String,
    pub content: String,
    pub post_history: String,
}

impl SysPromptSettings {
    /// Build the prompt-builder block from the active system prompt snapshot.
    pub fn from_prompt(p: Option<&crate::sysprompt::SysPrompt>) -> SysPromptSettings {
        match p {
            Some(p) => SysPromptSettings {
                enabled: true,
                name: p.name.clone(),
                content: p.content.clone(),
                post_history: p.post_history.clone(),
            },
            None => SysPromptSettings {
                enabled: true,
                ..SysPromptSettings::default()
            },
        }
    }

    pub fn from_settings(settings: &Value) -> SysPromptSettings {
        let pu = settings.get("power_user").unwrap_or(&Value::Null);
        let sp = pu.get("sysprompt").unwrap_or(&Value::Null);
        SysPromptSettings {
            enabled: jbool(sp, "enabled", false),
            name: jstr(sp, "name"),
            content: jstr(sp, "content"),
            post_history: jstr(sp, "post_history"),
        }
    }
}

/// Everything one prompt build reads from the settings blob, typed at the
/// boundary. Prompt jobs carry this snapshot instead of the full mutable
/// `serde_json::Value`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptConfig {
    pub api: ApiSettings,
    pub power: PowerUser,
    pub context: ContextTemplate,
    pub instruct: InstructTemplate,
    pub sysprompt: SysPromptSettings,
}

impl PromptConfig {
    /// Assemble the runtime prompt config directly from the domain types:
    /// no settings.json blob, no overlay, no reparse.
    pub fn from_domain(
        persona: &PersonaInjection,
        sysprompt: SysPromptSettings,
        formatting: &crate::formatting::Formatting,
        api: ApiSettings,
    ) -> PromptConfig {
        let f = formatting.config();
        PromptConfig {
            api,
            power: f.power_user(persona.clone()),
            context: f.context_template(),
            instruct: f.instruct_template(),
            sysprompt,
        }
    }

    /// Legacy SillyTavern settings adapter (import/export and tests only).
    pub fn from_settings(settings: &Value) -> PromptConfig {
        PromptConfig {
            api: ApiSettings::from_settings(settings),
            power: power_user(settings),
            context: ContextTemplate::from_settings(settings),
            instruct: InstructTemplate::from_settings(settings),
            sysprompt: SysPromptSettings::from_settings(settings),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_defaults_when_missing() {
        let pi = PersonaInjection::from_settings(&json!({}));
        assert_eq!(pi.description, "");
        assert_eq!(pi.lorebook, "");
        assert_eq!(pi.depth, 2);
        assert_eq!(pi.position, 0);
        assert_eq!(pi.role, 0);

        // merged: round_trips_through_settings

        let pi = PersonaInjection {
            description: "a pirate".into(),
            position: 4,
            depth: 3,
            role: 2,
            lorebook: "sea".into(),
        };
        let mut s = json!({"username": "Me"});
        pi.write_into(&mut s);
        assert_eq!(s["username"], json!("Me"));
        assert_eq!(s["power_user"]["persona_description"], json!("a pirate"));
        assert_eq!(s["power_user"]["persona_description_depth"], json!(3));
        assert_eq!(PersonaInjection::from_settings(&s), pi);

        // merged: clamps_role_and_depth

        let s = json!({"power_user": {
            "persona_description_role": 9,
            "persona_description_depth": -4
        }});
        let pi = PersonaInjection::from_settings(&s);
        assert_eq!(pi.role_u8(), 2);
        assert_eq!(pi.depth_usize(), 0);

        // merged: write_creates_power_user_even_from_null

        let mut s = Value::Null;
        PersonaInjection::default().write_into(&mut s);
        assert!(s["power_user"].is_object());
        assert_eq!(s["power_user"]["persona_description"], json!(""));
    }

    #[test]
    fn power_user_defaults() {
        let pu = power_user(&json!({}));
        assert_eq!(pu.streaming_speed, 0);
        assert!(!pu.trim_sentences);
        assert!(!pu.pin_examples);
        assert!(!pu.strip_examples);
        assert_eq!(pu.markup_render, crate::markup::MarkupMode::Render);
        assert_eq!(pu.image_render, crate::markup::ImageRenderMode::Render);
        // No `always_force_name2` anywhere means "add the name".
        assert!(pu.always_force_name2);

        // merged: power_user_reads_each_key

        let s = json!({"power_user": {
            "streaming_speed": 40,
            "pin_examples": true,
            "strip_examples": false,
            "always_force_name2": false,
            "persona_description": "me"
        }});
        let pu = power_user(&s);
        assert_eq!(pu.streaming_speed, 40);
        assert!(pu.pin_examples);
        assert!(!pu.strip_examples);
        assert!(!pu.always_force_name2);
        assert_eq!(pu.persona.description, "me");
    }

    #[test]
    fn markup_render_reads_modes_and_the_legacy_hide_toggle() {
        use crate::markup::MarkupMode;
        assert_eq!(
            power_user(&json!({"power_user": {"markup_render": "strip"}})).markup_render,
            MarkupMode::Strip
        );
        assert_eq!(
            power_user(&json!({"power_user": {"markup_render": "raw"}})).markup_render,
            MarkupMode::Raw
        );
        assert_eq!(
            power_user(&json!({"power_user": {"markup_render": "render"}})).markup_render,
            MarkupMode::Render
        );
        // Legacy boolean/string forms still mean strip (or render when off).
        assert_eq!(
            power_user(&json!({"power_user": {"hide_markup": "on"}})).markup_render,
            MarkupMode::Strip
        );
        assert_eq!(
            power_user(&json!({"power_user": {"hide_markup": true}})).markup_render,
            MarkupMode::Strip
        );
        assert_eq!(
            power_user(&json!({"power_user": {"hide_markup": "off"}})).markup_render,
            MarkupMode::Render
        );
        // The new key wins when both are present.
        assert_eq!(
            power_user(&json!({"power_user": {"hide_markup": true, "markup_render": "raw"}}))
                .markup_render,
            MarkupMode::Raw
        );
    }

    #[test]
    fn image_render_reads_modes() {
        use crate::markup::ImageRenderMode;
        assert_eq!(
            power_user(&json!({"power_user": {"image_render": "text"}})).image_render,
            ImageRenderMode::Text
        );
        assert_eq!(
            power_user(&json!({"power_user": {"image_render": "hide"}})).image_render,
            ImageRenderMode::Hide
        );
        assert_eq!(
            power_user(&json!({"power_user": {"image_render": "render"}})).image_render,
            ImageRenderMode::Render
        );
        assert_eq!(
            power_user(&json!({"power_user": {"image_render": "bogus"}})).image_render,
            ImageRenderMode::Render
        );
    }

    #[test]
    fn trim_sentences_is_read_from_both_places() {
        let in_context = json!({"power_user": {"context": {"trim_sentences": true}}});
        assert!(power_user(&in_context).trim_sentences);
        let in_power_user = json!({"power_user": {"trim_sentences": true}});
        assert!(power_user(&in_power_user).trim_sentences);

        // merged: context_always_force_name2_wins

        let s = json!({"power_user": {
            "context": {"always_force_name2": true},
            "always_force_name2": false
        }});
        assert!(power_user(&s).always_force_name2);

        // merged: streaming_speed_is_clamped

        let s = json!({"power_user": {"streaming_speed": 99999}});
        assert_eq!(power_user(&s).streaming_speed, 9999);
        let neg = json!({"power_user": {"streaming_speed": -5}});
        assert_eq!(power_user(&neg).streaming_speed, 0);

        // merged: broken_custom_stop_strings_fall_back_to_empty

        let s = json!({"power_user": {"custom_stopping_strings": "not json"}});
        assert!(power_user(&s).custom_stopping_strings.is_empty());
        let s = json!({"power_user": {"custom_stopping_strings": "[\"a\", 3, \"b\"]"}});
        assert_eq!(power_user(&s).custom_stopping_strings, vec!["a", "b"]);
    }

    #[test]
    fn prompt_config_reads_the_prompt_slices() {
        let s = json!({
            "main_api": "textgenerationwebui",
            "max_context": 4096,
            "amount_gen": 256,
            "textgenerationwebui_settings": {
                "type": "ollama",
                "server_urls": {"ollama": "http://localhost:11434"},
                "ollama_model": "llama3"
            },
            "power_user": {
                "context": {
                    "story_string": "{{description}}",
                    "story_string_position": 1,
                    "story_string_depth": 3,
                    "story_string_role": 2,
                    "chat_start": "BEGIN"
                },
                "instruct": {
                    "enabled": true,
                    "names_behavior": "always",
                    "wrap": false
                },
                "sysprompt": {
                    "enabled": true,
                    "name": "Main",
                    "content": "be nice",
                    "post_history": "stay in character"
                },
                "prefer_character_prompt": false,
                "single_line": true,
                "collapse_newlines": true,
                "custom_stopping_strings": "[\"END\", \"\"]",
                "custom_stopping_strings_macro": false
            }
        });
        let c = PromptConfig::from_settings(&s);
        assert_eq!(c.api.main_api, "textgenerationwebui");
        assert_eq!(c.api.max_context, 4096);
        assert_eq!(c.api.amount_gen, 256);
        assert_eq!(c.api.textgen_type, "ollama");
        assert_eq!(c.api.server_url, "http://localhost:11434");
        assert_eq!(c.api.model, "llama3");
        assert!(c.api.is_textgen());
        assert!(!c.api.is_chat_completion());
        assert_eq!(c.context.story_string, "{{description}}");
        assert!(c.context.story_in_chat());
        assert_eq!(c.context.story_depth(), 3);
        assert_eq!(c.context.story_role(), 2);
        assert_eq!(c.context.chat_start, "BEGIN");
        assert!(c.instruct.enabled);
        assert_eq!(c.instruct.names_behavior, "always");
        assert!(!c.instruct.wrap);
        assert!(c.sysprompt.enabled);
        assert_eq!(c.sysprompt.content, "be nice");
        assert_eq!(c.sysprompt.post_history, "stay in character");
        assert!(!c.power.prefer_character_prompt);
        assert!(c.power.prefer_character_jailbreak);
        assert!(c.power.single_line);
        assert!(c.power.collapse_newlines);
        assert_eq!(c.power.custom_stopping_strings, vec!["END"]);
        assert!(!c.power.custom_stopping_strings_macro);
    }

    #[test]
    fn prompt_config_defaults_match_an_empty_settings_blob() {
        let c = PromptConfig::from_settings(&json!({}));
        assert_eq!(c.api.max_context, 8192);
        assert_eq!(c.api.amount_gen, 350);
        assert_eq!(c.context.story_string, "");
        assert_eq!(c.context.story_depth(), 1);
        assert!(!c.context.names_as_stop_strings);
        assert!(!c.instruct.enabled);
        assert!(c.instruct.wrap);
        assert_eq!(c.instruct.names_behavior, "force");
        assert!(!c.sysprompt.enabled);
        assert!(c.power.prefer_character_prompt);
        assert!(c.power.prefer_character_jailbreak);
        assert!(c.power.custom_stopping_strings_macro);
        assert!(c.power.custom_stopping_strings.is_empty());
    }

    #[test]
    fn settings_wrapper_keeps_unknown_fields_and_uses_typed_views() {
        let mut s = Settings::new(json!({
            "username": "Me",
            "unknown_tool_field": {"keep": true},
            "main_api": "openai",
            "power_user": {"markup_render": "strip"}
        }));
        assert_eq!(s.api().main_api, "openai");
        assert_eq!(
            s.power_user().markup_render,
            crate::markup::MarkupMode::Strip
        );
        s.raw_mut()["power_user"]["markup_render"] = json!("raw");
        assert_eq!(s.power_user().markup_render, crate::markup::MarkupMode::Raw);
        let v = s.into_value();
        assert_eq!(v["unknown_tool_field"]["keep"], json!(true));

        // merged: settings_round_trip_preserves_unknown_fields_inside_known_sections

        let s = Settings::new(json!({
            "main_api": "openai",
            "power_user": {
                "markup_render": "strip",
                "unknown_power_user": {"nested": [1, 2]}
            },
            "unknown_section": 42
        }));
        // A typed read does not disturb unknown fields or sections.
        assert_eq!(s.api().main_api, "openai");
        let v = s.into_value();
        assert_eq!(
            v["power_user"]["unknown_power_user"],
            json!({"nested": [1, 2]})
        );
        assert_eq!(v["unknown_section"], json!(42));
    }

    #[test]
    fn prompt_config_from_domain_matches_the_legacy_settings_adapter_on_known_fields() {
        let s = json!({
            "main_api": "openai",
            "power_user": {
                "persona_description": "A careful tester.",
                "persona_description_position": 1,
                "persona_description_depth": 3,
                "persona_description_role": 2,
                "persona_description_lorebook": "lb"
            },
            "textgenerationwebui_settings": {
                "preset_settings": {"n_predict": 200, "max_context": 3000},
                "server_url": "http://localhost:5000",
                "type": "llamacpp"
            }
        });
        let formatting = crate::formatting::Formatting::default();
        let mut full = s.clone();
        formatting.apply(&mut full);
        let legacy = PromptConfig::from_settings(&full);
        let persona = crate::settings::PersonaInjection::from_settings(&full);
        let sys = SysPromptSettings::from_settings(&full);
        let domain = PromptConfig::from_domain(
            &persona,
            sys,
            &formatting,
            ApiSettings::from_settings(&full),
        );
        assert_eq!(domain.api, legacy.api);
        assert_eq!(domain.power, legacy.power);
        assert_eq!(domain.context, legacy.context);
        assert_eq!(domain.instruct, legacy.instruct);
        assert_eq!(domain.sysprompt, legacy.sysprompt);
    }
}
