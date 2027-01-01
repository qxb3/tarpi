//! The text of the searchable help reference: keys and commands grouped by
//! the job they do. The overlay filters these entries as you type and keeps
//! the full reference scrollable.

use crate::keybinds::{Action, Keybinds};

/// One key or command in the reference.
pub struct HelpEntry {
    pub key: String,
    pub desc: &'static str,
}

/// A named group of entries.
pub struct HelpSection {
    pub title: &'static str,
    pub entries: Vec<HelpEntry>,
}

fn entry(key: impl Into<String>, desc: &'static str) -> HelpEntry {
    HelpEntry {
        key: key.into(),
        desc,
    }
}

fn pair(kb: &Keybinds, a: Action, b: Action) -> String {
    format!("{} / {}", kb.compact(a), kb.compact(b))
}

/// Build the reference with the user's current keybind labels.
pub fn sections(kb: &Keybinds) -> Vec<HelpSection> {
    vec![
        HelpSection {
            title: "Chat",
            entries: vec![
                entry(
                    kb.compact(Action::Send),
                    "send (saves while editing a message); also accepts menus",
                ),
                entry(kb.compact(Action::Newline), "new line in the composer"),
                entry(
                    kb.compact(Action::PasteClipboard),
                    "paste clipboard text, file paths or an image as an attachment",
                ),
                entry(
                    "drag & drop",
                    "drop images or files into the box to attach them",
                ),
                entry("empty box", "an empty send asks the character to reply"),
                entry(
                    kb.compact(Action::Continue),
                    "continue the last reply (/continue, /c)",
                ),
                entry(
                    "/next [nudge] (/n)",
                    "ask the character to reply without a message (like an empty send)",
                ),
                entry(
                    kb.compact(Action::Regenerate),
                    "regenerate the last reply (replaces it and its swipes)",
                ),
                entry(
                    kb.compact(Action::CycleReplyMode),
                    "cycle /regen, /swipe and /next in the composer, nudge kept",
                ),
                entry(
                    kb.compact(Action::EditLast),
                    "edit the character's last reply",
                ),
                entry(kb.compact(Action::EditUser), "edit your own last message"),
                entry(
                    kb.compact(Action::SaveCard),
                    "save the greeting to the card while editing it",
                ),
                entry(
                    pair(kb, Action::SwipePrev, Action::SwipeNext),
                    "previous / next swipe or greeting with an empty box",
                ),
                entry(
                    pair(kb, Action::BranchPrev, Action::BranchNext),
                    "previous / next summary branch (wraps)",
                ),
                entry(
                    kb.compact(Action::Complete),
                    "spelling suggestions / command completion",
                ),
                entry(
                    kb.compact(Action::Stop),
                    "stop generating / cancel an edit / close a menu",
                ),
                entry(
                    kb.compact(Action::QuitOrClear),
                    "clear a non-empty box; quit when it is empty",
                ),
                entry(
                    kb.compact(Action::DeleteOrQuit),
                    "delete forward; quit when the box is empty",
                ),
                entry(
                    format!("{}, wheel", pair(kb, Action::PageUp, Action::PageDown)),
                    "scroll the chat (wheel over the box scrolls the box)",
                ),
                entry(kb.compact(Action::Help), "open this help"),
            ],
        },
        HelpSection {
            title: "Editing",
            entries: vec![
                entry(
                    "click / tap",
                    "edit a message; click an image to open it full screen; fold thinking",
                ),
                entry(kb.compact(Action::LineEnd), "end of the line"),
                entry(
                    format!(
                        "{} / {} / {}",
                        kb.compact(Action::LineStart),
                        kb.compact(Action::DeleteWord),
                        kb.compact(Action::ClearLine)
                    ),
                    "line start / delete word / clear the line",
                ),
                entry(
                    format!(
                        "{} / {}",
                        kb.compact(Action::HalfPageUp),
                        kb.compact(Action::HalfPageDown)
                    ),
                    "half a box up/down in NORMAL / VISUAL",
                ),
                entry(kb.compact(Action::Backspace), "delete before the cursor"),
                entry(kb.compact(Action::Delete), "delete at the cursor"),
                entry(
                    pair(kb, Action::WordLeft, Action::WordRight),
                    "move one word left / right",
                ),
                entry(
                    "Card fields",
                    "// notes show in grey and stay off the prompt",
                ),
            ],
        },
        HelpSection {
            title: "Vim",
            entries: vec![
                entry(
                    "qq",
                    "leave INSERT for NORMAL (keys and on/off: config vim)",
                ),
                entry("i a I A o O", "back to INSERT in different positions"),
                entry(
                    "h j k l w W b B e E 0 ^ $ gg G",
                    "motions; counts work with d / c / y",
                ),
                entry("x X r dd D cc C yy p P u", "change and yank text; u undoes"),
                entry("v / V", "VISUAL character / line selection; o swaps ends"),
                entry(
                    "gcc / gc",
                    "toggle // or /* */ comments (card fields) or # comments (/config)",
                ),
                entry(
                    "%s/find/new/[gi]",
                    "replace in all lines; :s on one line; :3,5s, '<,'>s from VISUAL",
                ),
                entry(
                    "<leader>y",
                    "yank a motion, line or VISUAL selection to the clipboard",
                ),
            ],
        },
        HelpSection {
            title: "Chat commands",
            entries: vec![
                entry("/continue (/c)", "continue the last reply"),
                entry(
                    "/regen [nudge]",
                    "regenerate the last reply (replaces its swipes)",
                ),
                entry(
                    "/swipe [nudge]",
                    "write a new swipe of the last reply, keeping the old ones",
                ),
                entry(
                    "/next [nudge] (/n)",
                    "ask the character to reply without a message, optionally steered",
                ),
                entry("/undo [n] (/u)", "delete the last message, or the last n"),
                entry("/new", "start a new chat with this character"),
                entry("/newchat (/nc)", "delete THIS chat and start a new one"),
                entry(
                    "/summarize (/summ)",
                    "write a summary branch of the conversation",
                ),
                entry(
                    "/summarize-prompt (/summ-prompt)",
                    "edit the prompt /summarize sends (:default restores the built-in one)",
                ),
                entry(
                    "/search [text]",
                    "find text in this chat; Enter jumps to a message",
                ),
                entry("/deletebranch (/db)", "delete the branch that is showing"),
                entry(
                    "/one-shot",
                    "lock this chat permanently (type it twice to confirm)",
                ),
                entry("/quit", "exit tarpi"),
            ],
        },
        HelpSection {
            title: "Characters & pickers",
            entries: vec![
                entry("/chats", "open, create or delete chats of any character"),
                entry(
                    "/chars",
                    "switch to another character, or delete one (asks first)",
                ),
                entry("/char", "view and edit this character's card"),
                entry("/char-img", "show the card's picture in a square window"),
                entry(
                    "/import <card>",
                    "add a character card, lorebook or preset: file, link or JSON",
                ),
                entry(
                    "/persona",
                    "choose who you are in the chat; p sets its prompt position",
                ),
                entry(
                    "/system",
                    "choose, create (+), edit (e) or delete (d) the system prompt",
                ),
                entry(
                    "/presets",
                    "choose or edit RP presets (form, blocks, preset-text variables, lint)",
                ),
                entry(
                    "/new-greeting (/ng)",
                    "add an alternate greeting and edit it",
                ),
                entry(
                    "/del-greeting (/dg)",
                    "delete the greeting that is showing (asks first)",
                ),
            ],
        },
        HelpSection {
            title: "Tools",
            entries: vec![
                entry(
                    "/prompt",
                    "show the whole prompt of the next reply (scroll; Esc closes)",
                ),
                entry(
                    "/impersonate",
                    "write your next message for you; lands in the box",
                ),
                entry(
                    "/note (/an)",
                    "edit this chat's Author's Note: text, position, depth, role, interval",
                ),
                entry(
                    "/memory",
                    "vector memory: switch it on, recall older messages, where they go",
                ),
                entry(
                    "/api",
                    "open the API connection and sampler settings (q returns)",
                ),
                entry(
                    "/models",
                    "switch the active connection's model (full-screen picker; saved at once)",
                ),
                entry(
                    "/formatting",
                    "edit the context and instruct templates (q returns)",
                ),
                entry(
                    "/lore",
                    "manage lorebooks: write, edit, import, switch on (q returns)",
                ),
                entry(
                    "/embedding (/embed)",
                    "HTTP embedding setup for lorebooks and vector memory",
                ),
                entry(
                    "/image (/attach)",
                    "attach an image to your next message: path, URL or pasted image [description]",
                ),
                entry(
                    "/tools",
                    "turn model tools on or off for this chat (/tools on|off|default)",
                ),
                entry(
                    "/config",
                    "edit config.yaml in a window (keybinds are saved there too)",
                ),
                entry("/help (?)", "this searchable reference; F1 opens it too"),
            ],
        },
        HelpSection {
            title: "Command line & history",
            entries: vec![
                entry("/", "open the command menu above the box"),
                entry(
                    pair(kb, Action::Complete, Action::MenuPrev),
                    "next / previous command or path; fills it in",
                ),
                entry(
                    kb.compact(Action::Send),
                    "choose the highlighted command (adds a space when it takes an argument)",
                ),
                entry(
                    pair(kb, Action::HistoryPrev, Action::HistoryNext),
                    "walk command and message history from an empty or one-line draft",
                ),
                entry(
                    pair(kb, Action::Stop, Action::QuitOrClear),
                    "hide any menu above the box without doing anything else",
                ),
                entry(
                    "After /import",
                    "Tab lists folders and card files; Enter opens a folder or imports a file",
                ),
            ],
        },
    ]
}
