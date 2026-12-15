//! Typed views over the slices of the settings blob tarpi reads and writes.
//!
//! The settings value is SillyTavern's `settings.json`: a large, external,
//! loosely-typed schema tarpi only partly owns. Typing the whole thing would
//! break the import round-trip (unknown fields must survive), so tarpi types
//! the slice it reads and writes in more than one place, and converts at this
//! boundary. Everything else stays a `Value` on purpose.
//!
//! Today that is two slices: the persona injection
//! (`power_user.persona_description*`), written by [`crate::persona`] and read
//! by the prompt builders, and [`PowerUser`], the rest of the `power_user`
//! keys the chat screen and the prompt builders read directly
//! (`streaming_speed`, `trim_sentences`, `pin_examples`, `strip_examples`,
//! `always_force_name2`). The samplers are already typed by
//! [`crate::preset::Preset`], the formatting by [`crate::formatting`] and the
//! chat messages by the accessors in [`crate::chat`].

use crate::jv::{jbool, ji64, jlenient_bool, jstr, set_i64, set_str};
use serde_json::{json, Value};

/// Where the active persona's description goes into the prompt, as
/// `power_user` stores it (`persona_description*`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PersonaInjection {
    pub description: String,
    /// 0 = story string, 4 = chat at `depth`, 2 / 3 = above / below the
    /// Author's Note, 9 = off (see [`crate::persona`]).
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
    /// Hide HTML/Markdown markup in the chat display (display only: the
    /// stored text is untouched). Hand-edited files write `"on"` / `"true"`.
    pub hide_markup: bool,
    /// Add `Char:` before a reply. `context.always_force_name2` wins when it
    /// is set; `power_user.always_force_name2` is the fallback, and true is
    /// the default when neither exists.
    pub always_force_name2: bool,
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
            hide_markup: jlenient_bool(pu, "hide_markup", false),
            always_force_name2: jbool(
                ctx,
                "always_force_name2",
                jbool(pu, "always_force_name2", true),
            ),
        }
    }
}

/// The typed `power_user` view of `settings`.
pub fn power_user(settings: &Value) -> PowerUser {
    PowerUser::from_settings(settings)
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
    }

    #[test]
    fn round_trips_through_settings() {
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
    }

    #[test]
    fn clamps_role_and_depth() {
        let s = json!({"power_user": {
            "persona_description_role": 9,
            "persona_description_depth": -4
        }});
        let pi = PersonaInjection::from_settings(&s);
        assert_eq!(pi.role_u8(), 2);
        assert_eq!(pi.depth_usize(), 0);
    }

    #[test]
    fn write_creates_power_user_even_from_null() {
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
        assert!(!pu.hide_markup);
        // No `always_force_name2` anywhere means "add the name".
        assert!(pu.always_force_name2);
    }

    #[test]
    fn power_user_reads_each_key() {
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
    fn hide_markup_accepts_the_string_form() {
        assert!(power_user(&json!({"power_user": {"hide_markup": "on"}})).hide_markup);
        assert!(power_user(&json!({"power_user": {"hide_markup": true}})).hide_markup);
        assert!(!power_user(&json!({"power_user": {"hide_markup": "off"}})).hide_markup);
    }

    #[test]
    fn trim_sentences_is_read_from_both_places() {
        let in_context = json!({"power_user": {"context": {"trim_sentences": true}}});
        assert!(power_user(&in_context).trim_sentences);
        let in_power_user = json!({"power_user": {"trim_sentences": true}});
        assert!(power_user(&in_power_user).trim_sentences);
    }

    #[test]
    fn context_always_force_name2_wins() {
        let s = json!({"power_user": {
            "context": {"always_force_name2": true},
            "always_force_name2": false
        }});
        assert!(power_user(&s).always_force_name2);
    }

    #[test]
    fn streaming_speed_is_clamped() {
        let s = json!({"power_user": {"streaming_speed": 99999}});
        assert_eq!(power_user(&s).streaming_speed, 9999);
        let neg = json!({"power_user": {"streaming_speed": -5}});
        assert_eq!(power_user(&neg).streaming_speed, 0);
    }
}
