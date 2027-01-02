//! The `/commands` of the chat screen, for the completion menu that opens
//! above the input box while a command is being typed (see
//! `App::completion` and `ui::draw_completion`).
//!
//! Running a command is still done by the `match` in `App::submit_inner`;
//! this table only lists what the menu offers. Older spellings that still run
//! (`/characters`, `/character`, `/summarise`, ...) are deliberately not
//! listed, so `/char` offers `/char`, `/chars` and `/char-img` and nothing
//! else.

/// Section a command belongs to in the grouped `/` menu. The table is
/// ordered by section, so each header appears once (see
/// `sections_are_contiguous_and_cover_every_command` below).
pub const SECTION_HELP: &str = "Help";
pub const SECTION_CHARACTERS: &str = "Characters";
pub const SECTION_WRITING: &str = "Writing";
pub const SECTION_TOOLS: &str = "Tools";
pub const SECTION_CHAT: &str = "Chat";
pub const SECTION_PLUGINS: &str = "Plugins";

/// One entry of the completion menu.
pub struct Cmd {
    /// What the command is called, without the slash.
    pub name: &'static str,
    /// A short form that also finds it (`/summ` -> `/summarize`); empty if none.
    pub alias: &'static str,
    /// One line about what it does.
    pub desc: &'static str,
    /// Takes something after it (`/import <card>`, `/regen [nudge]`, `/undo [n]`):
    /// choosing it from the menu leaves a space for that instead of running it.
    pub args: bool,
    /// Group heading in the `/` menu.
    pub section: &'static str,
}

/// One entry of the live `/` command menu: a built-in command or a command
/// registered by an active plugin. Plugin commands carry a `Plugins` section
/// and are only listed while their plugin is active.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuCmd {
    pub name: String,
    pub aliases: Vec<String>,
    pub desc: String,
    pub args: bool,
    pub section: &'static str,
}

impl MenuCmd {
    pub fn from_builtin(c: &Cmd) -> Self {
        Self {
            name: c.name.to_string(),
            aliases: if c.alias.is_empty() {
                Vec::new()
            } else {
                vec![c.alias.to_string()]
            },
            desc: c.desc.to_string(),
            args: c.args,
            section: c.section,
        }
    }

    pub fn from_plugin(reg: &tarpi_plugin_protocol::CommandRegistration) -> Self {
        let mut aliases: Vec<String> = reg
            .aliases
            .iter()
            .filter(|a| !a.trim().is_empty())
            .cloned()
            .collect();
        aliases.sort();
        aliases.dedup();
        let schema = &reg.args_schema;
        let schema_args = schema
            .get("properties")
            .and_then(serde_json::Value::as_object)
            .is_some_and(|m| !m.is_empty())
            || schema
                .get("required")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|a| !a.is_empty());
        let usage_args = reg
            .usage
            .as_deref()
            .is_some_and(|u| u.contains('<') || u.contains('['));
        let desc = if reg.description.trim().is_empty() {
            reg.usage
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| reg.name.clone())
        } else {
            reg.description.trim().to_string()
        };
        Self {
            name: reg.name.clone(),
            aliases,
            desc,
            args: schema_args || usage_args,
            section: SECTION_PLUGINS,
        }
    }

    pub fn fill(&self) -> String {
        if self.args {
            format!("/{} ", self.name)
        } else {
            format!("/{}", self.name)
        }
    }

    pub fn label(&self) -> String {
        if self.aliases.is_empty() {
            format!("/{}", self.name)
        } else {
            let aliases = self
                .aliases
                .iter()
                .map(|a| format!("/{a}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("/{} ({})", self.name, aliases)
        }
    }
}

const fn cmd(
    section: &'static str,
    name: &'static str,
    alias: &'static str,
    desc: &'static str,
) -> Cmd {
    Cmd {
        name,
        alias,
        desc,
        args: false,
        section,
    }
}

const fn cmd_args(
    section: &'static str,
    name: &'static str,
    alias: &'static str,
    desc: &'static str,
) -> Cmd {
    Cmd {
        name,
        alias,
        desc,
        args: true,
        section,
    }
}

/// In the order the menu shows them (for a given prefix, the ones whose
/// *name* starts with it come first, then the ones found by their short form).
/// Sections are contiguous so the grouped menu shows every heading once.
pub const COMMANDS: &[Cmd] = &[
    cmd(SECTION_HELP, "help", "h", "all keys and commands"),
    cmd(
        SECTION_CHARACTERS,
        "chats",
        "",
        "open, create or delete chats",
    ),
    cmd(
        SECTION_CHARACTERS,
        "char",
        "",
        "view and edit this character's card",
    ),
    cmd(
        SECTION_CHARACTERS,
        "chars",
        "",
        "switch to another character",
    ),
    cmd(
        SECTION_CHARACTERS,
        "char-img",
        "",
        "show the card's picture",
    ),
    cmd_args(
        SECTION_CHARACTERS,
        "import",
        "",
        "add a character card, lorebook or preset: file, link or JSON",
    ),
    cmd(
        SECTION_CHARACTERS,
        "persona",
        "",
        "choose who you are in the chat",
    ),
    cmd(
        SECTION_CHARACTERS,
        "system",
        "",
        "choose, create or edit the system prompt",
    ),
    cmd(
        SECTION_CHARACTERS,
        "presets",
        "",
        "choose or edit RP presets (SillyTavern presets)",
    ),
    cmd(
        SECTION_WRITING,
        "impersonate",
        "imp",
        "write your next message for you",
    ),
    cmd(
        SECTION_WRITING,
        "prompt",
        "",
        "show the whole prompt of the next reply",
    ),
    cmd(
        SECTION_TOOLS,
        "note",
        "an",
        "edit the Author's Note of this chat",
    ),
    cmd(
        SECTION_TOOLS,
        "memory",
        "",
        "vector memory: recall older messages",
    ),
    cmd(
        SECTION_TOOLS,
        "api",
        "",
        "API connection and sampler settings",
    ),
    cmd(
        SECTION_TOOLS,
        "models",
        "",
        "switch the active connection's model",
    ),
    cmd(
        SECTION_TOOLS,
        "formatting",
        "",
        "context and instruct templates",
    ),
    cmd(
        SECTION_TOOLS,
        "lore",
        "",
        "lorebooks: write, import, switch on",
    ),
    cmd(
        SECTION_TOOLS,
        "embedding",
        "embed",
        "embedding connections (Api, LocalM2v or LocalOnnx) for lorebooks and vector memory",
    ),
    cmd_args(
        SECTION_TOOLS,
        "image",
        "attach",
        "attach an image to your next message: path or URL [description]",
    ),
    cmd(
        SECTION_TOOLS,
        "tools",
        "",
        "toggle model tools for this chat (/tools on|off|default)",
    ),
    cmd(
        SECTION_TOOLS,
        "config",
        "",
        "edit config.yaml (applied when saved)",
    ),
    cmd(
        SECTION_CHAT,
        "search",
        "find",
        "search this chat's messages",
    ),
    cmd(SECTION_CHAT, "new", "", "new chat with this character"),
    cmd(
        SECTION_CHAT,
        "newchat",
        "nc",
        "delete this chat, start a new one",
    ),
    cmd_args(
        SECTION_CHAT,
        "regen",
        "",
        "regenerate the last reply [nudge]",
    ),
    cmd_args(
        SECTION_CHAT,
        "swipe",
        "",
        "write a new swipe of the last reply [nudge]",
    ),
    cmd_args(
        SECTION_CHAT,
        "next",
        "n",
        "ask the character to reply [nudge]",
    ),
    cmd(SECTION_CHAT, "continue", "c", "continue the last reply"),
    cmd_args(SECTION_CHAT, "undo", "u", "delete the last message [n]"),
    cmd(
        SECTION_CHAT,
        "summarize",
        "summ",
        "summary of the chat as a new branch",
    ),
    cmd(
        SECTION_CHAT,
        "summarize-prompt",
        "summ-prompt",
        "edit the prompt /summarize sends",
    ),
    cmd(
        SECTION_CHAT,
        "deletebranch",
        "db",
        "delete the branch that is showing",
    ),
    cmd(
        SECTION_CHAT,
        "new-greeting",
        "ng",
        "add an alternate greeting and edit it",
    ),
    cmd(
        SECTION_CHAT,
        "del-greeting",
        "dg",
        "delete the greeting that is showing (asks first)",
    ),
    cmd(SECTION_CHAT, "quit", "q", "exit"),
    cmd(
        SECTION_CHAT,
        "plugins",
        "",
        "manage native plugins (host-only)",
    ),
];

/// The command word being typed, if `text` is one: it starts with `/` and has
/// no space or line break yet (after that it is arguments, or a message).
pub fn typed_word(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('/')?;
    if rest.chars().any(char::is_whitespace) {
        return None;
    }
    Some(rest)
}

/// The commands that `word` (typed without the slash) is the start of,
/// ignoring case. Matches on the name come before matches on the short form.
pub fn matches(word: &str) -> Vec<&'static Cmd> {
    let w = word.to_lowercase();
    let mut by_name: Vec<&'static Cmd> = Vec::new();
    let mut by_alias: Vec<&'static Cmd> = Vec::new();
    for c in COMMANDS {
        if c.name.starts_with(&w) {
            by_name.push(c);
        } else if !c.alias.is_empty() && c.alias.starts_with(&w) {
            by_alias.push(c);
        }
    }
    by_name.extend(by_alias);
    by_name
}

/// Reply-writing commands in the order Ctrl+T cycles through them.
const REPLY_COMMANDS: [&str; 3] = ["regen", "swipe", "next"];

/// When `text` begins with one of the reply commands (`/regen`, `/swipe`,
/// `/next`, or an accepted alias such as `/n`), replace just that command
/// with the next one in the cycle, keep everything after it (the nudge) as
/// written, and map `cursor` (a char index) into the new text. Returns `None`
/// when the input is not one of these commands.
pub fn cycle_reply_mode(text: &str, cursor: usize) -> Option<(String, usize)> {
    let start = text.len() - text.trim_start().len();
    let rest = &text[start..];
    let tok_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let token = &rest[..tok_end];
    let word = token.strip_prefix('/')?;
    let idx = match word.to_ascii_lowercase().as_str() {
        "regen" => 0,
        "swipe" => 1,
        "next" | "n" => 2,
        _ => return None,
    };
    let next = REPLY_COMMANDS[(idx + 1) % REPLY_COMMANDS.len()];
    let new_token = format!("/{next}");
    let token_start = text[..start].chars().count();
    let old_len = token.chars().count();
    let new_len = new_token.chars().count();
    let new_cursor = if cursor <= token_start {
        cursor
    } else if cursor <= token_start + old_len {
        token_start + (cursor - token_start).min(new_len)
    } else {
        ((cursor as isize) + new_len as isize - old_len as isize).max(0) as usize
    };
    let mut out = String::with_capacity(text.len() + new_len);
    out.push_str(&text[..start]);
    out.push_str(&new_token);
    out.push_str(&rest[tok_end..]);
    let max = out.chars().count();
    Some((out, new_cursor.min(max)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(word: &str) -> Vec<&'static str> {
        matches(word).iter().map(|c| c.name).collect()
    }

    #[test]
    fn a_bare_slash_lists_everything() {
        assert_eq!(names("").len(), COMMANDS.len());
    }

    #[test]
    fn matches_looks_up_names_prefixes_and_aliases() {
        assert_eq!(names("char"), vec!["char", "chars", "char-img"]);
        assert_eq!(names("chars"), vec!["chars"]);
        assert!(names("characters").is_empty());

        // merged: import_is_offered

        assert_eq!(names("imp"), vec!["import", "impersonate"]);
        assert_eq!(names("i"), vec!["import", "impersonate", "image"]);

        // merged: summ_finds_summarize

        assert_eq!(names("summ"), vec!["summarize", "summarize-prompt"]);
        assert_eq!(names("SUM"), vec!["summarize", "summarize-prompt"]);
        // `/next` is offered by name and as `/n`.
        assert_eq!(names("next"), vec!["next"]);
        assert!(names("n").contains(&"next"));
        assert_eq!(matches("next")[0].alias, "n");
        // The shorthand finds the prompt editor, and only it.
        assert_eq!(names("summ-prompt"), vec!["summarize-prompt"]);
        assert_eq!(names("summarize-prompt"), vec!["summarize-prompt"]);
        assert_eq!(matches("summ-prompt")[0].alias, "summ-prompt");

        // merged: models_is_offered

        assert_eq!(names("mod"), vec!["models"]);
        assert_eq!(
            matches("models")[0].desc,
            "switch the active connection's model"
        );

        // merged: embedding_command_has_embed_alias

        assert_eq!(names("emb"), vec!["embedding"]);
        assert_eq!(names("embed"), vec!["embedding"]);
        assert_eq!(names("embedding"), vec!["embedding"]);
        assert_eq!(matches("embed")[0].alias, "embed");

        // merged: short_forms_find_their_command

        assert_eq!(names("nc"), vec!["newchat"]);
        assert_eq!(names("db"), vec!["deletebranch"]);
        // `c` is the start of several names; `continue` is also found by its alias.
        let c = names("c");
        assert_eq!(c[..4], ["chats", "char", "chars", "char-img"]);
        assert!(c.contains(&"continue"));
    }

    #[test]
    fn only_commands_with_arguments_leave_a_space() {
        let fill = |w: &str| MenuCmd::from_builtin(matches(w)[0]).fill();
        assert_eq!(fill("import"), "/import ");
        assert_eq!(fill("regen"), "/regen ");
        assert_eq!(fill("swipe"), "/swipe ");
        assert_eq!(fill("next"), "/next ");
        assert_eq!(fill("undo"), "/undo ");
        assert_eq!(fill("chats"), "/chats");
        assert_eq!(fill("config"), "/config");
    }

    #[test]
    fn sections_are_contiguous_and_cover_every_command() {
        let mut seen: Vec<&'static str> = Vec::new();
        let mut last = "";
        for c in COMMANDS {
            if c.section != last {
                assert!(
                    !seen.contains(&c.section),
                    "section {:?} is split at /{}",
                    c.section,
                    c.name
                );
                seen.push(c.section);
                last = c.section;
            }
        }
        assert_eq!(
            seen,
            [
                SECTION_HELP,
                SECTION_CHARACTERS,
                SECTION_WRITING,
                SECTION_TOOLS,
                SECTION_CHAT
            ]
        );
        let section_of = |name: &str| {
            COMMANDS
                .iter()
                .find(|c| c.name == name)
                .map(|c| c.section)
                .unwrap_or("")
        };
        assert_eq!(section_of("search"), SECTION_CHAT);
        assert_eq!(section_of("models"), SECTION_TOOLS);
        let in_section = |sec: &str| {
            COMMANDS
                .iter()
                .filter(|c| c.section == sec)
                .map(|c| c.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            in_section(SECTION_TOOLS),
            [
                "note",
                "memory",
                "api",
                "models",
                "formatting",
                "lore",
                "embedding",
                "image",
                "tools",
                "config"
            ]
        );
        assert!(in_section(SECTION_CHAT).starts_with(&["search", "new", "newchat"]));
    }

    #[test]
    fn every_name_and_alias_is_unique() {
        for (i, a) in COMMANDS.iter().enumerate() {
            for b in &COMMANDS[i + 1..] {
                assert_ne!(a.name, b.name);
                if !a.alias.is_empty() {
                    assert_ne!(a.alias, b.alias);
                    assert_ne!(a.alias, b.name);
                }
            }
        }
    }

    #[test]
    fn reply_commands_cycle_and_keep_the_nudge() {
        let cycle = |text: &str| cycle_reply_mode(text, text.chars().count()).map(|(t, _)| t);
        assert_eq!(cycle("/regen").as_deref(), Some("/swipe"));
        assert_eq!(cycle("/swipe").as_deref(), Some("/next"));
        assert_eq!(cycle("/next").as_deref(), Some("/regen"));
        assert_eq!(cycle("/n").as_deref(), Some("/regen"));
        assert_eq!(cycle("/n some nudge").as_deref(), Some("/regen some nudge"));
        assert_eq!(
            cycle("/regen some nudge").as_deref(),
            Some("/swipe some nudge")
        );
        assert_eq!(
            cycle("/swipe some nudge").as_deref(),
            Some("/next some nudge")
        );
        // Case is ignored; the replacement uses the canonical name.
        assert_eq!(cycle("/N Some").as_deref(), Some("/regen Some"));
        // Surrounding whitespace and multi-line nudges are kept as written.
        assert_eq!(cycle("  /n  hi  ").as_deref(), Some("  /regen  hi  "));
        assert_eq!(cycle("/swipe\nline").as_deref(), Some("/next\nline"));
        assert_eq!(cycle("/regen ").as_deref(), Some("/swipe "));
        // Anything else is left alone.
        for other in ["", "/", "/regens", "/regenx y", "hello /regen", "/undo 2"] {
            assert_eq!(cycle(other), None, "{other:?}");
        }
    }

    #[test]
    fn reply_command_cycle_moves_the_cursor_with_the_command() {
        // Cursor after the nudge shifts by the command length diff (`/n` -> `/regen`, +4).
        let (text, cursor) = cycle_reply_mode("/n some nudge", 12).unwrap();
        assert_eq!(text, "/regen some nudge");
        assert_eq!(cursor, 16);
        // Cursor at the end stays at the new end.
        let (_, cursor) = cycle_reply_mode("/swipe x", 8).unwrap();
        assert_eq!(cursor, 7);
        // Cursor inside the command stays inside the replacement.
        let (_, cursor) = cycle_reply_mode("/regen x", 3).unwrap();
        assert_eq!(cursor, 3);
        // Cursor before a leading-space command is unchanged.
        let (_, cursor) = cycle_reply_mode("  /n x", 1).unwrap();
        assert_eq!(cursor, 1);
    }

    #[test]
    fn plugin_commands_become_plugin_section_menu_entries() {
        use serde_json::json;
        let reg = tarpi_plugin_protocol::CommandRegistration {
            name: "one-shot".into(),
            aliases: vec![],
            description: "lock this chat (permanent)".into(),
            usage: None,
            args_schema: json!({"type": "object"}),
            hidden: false,
        };
        let cmd = MenuCmd::from_plugin(&reg);
        assert_eq!(cmd.name, "one-shot");
        assert_eq!(cmd.section, SECTION_PLUGINS);
        assert_eq!(cmd.label(), "/one-shot");
        assert_eq!(cmd.fill(), "/one-shot");
        assert!(!cmd.args);

        let takes_args = tarpi_plugin_protocol::CommandRegistration {
            name: "fixture".into(),
            aliases: vec!["fx".into()],
            description: "Fixture command".into(),
            usage: Some("/fixture [action]".into()),
            args_schema: json!({"type": "object", "properties": {"action": {"type": "string"}}}),
            hidden: false,
        };
        let cmd = MenuCmd::from_plugin(&takes_args);
        assert_eq!(cmd.label(), "/fixture (/fx)");
        assert_eq!(cmd.fill(), "/fixture ");
        assert!(cmd.args);
    }

    #[test]
    fn only_a_lone_command_word_is_completed() {
        assert_eq!(typed_word("/ch"), Some("ch"));
        assert_eq!(typed_word("/"), Some(""));
        assert_eq!(typed_word("/regen soft"), None);
        assert_eq!(typed_word("hello /ch"), None);
        assert_eq!(typed_word("/a\nb"), None);
    }
}
