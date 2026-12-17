//! The text of the searchable help reference: keys and commands grouped by
//! the job they do. The overlay filters these entries as you type and keeps
//! the full reference scrollable.

/// One key or command in the reference.
pub struct HelpEntry {
    pub key: &'static str,
    pub desc: &'static str,
}

/// A named group of entries.
pub struct HelpSection {
    pub title: &'static str,
    pub entries: &'static [HelpEntry],
}

macro_rules! entry {
    ($key:expr, $desc:expr) => {
        HelpEntry { key: $key, desc: $desc }
    };
}

pub const SECTIONS: &[HelpSection] = &[
    HelpSection {
        title: "Chat",
        entries: &[
            entry!("Enter", "send (saves while editing a message)"),
            entry!("Shift+Enter", "new line in the composer"),
            entry!("empty box", "an empty send asks the character to reply"),
            entry!("Ctrl+K", "continue the last reply (/continue, /c)"),
            entry!("Ctrl+R", "regenerate the last reply (replaces it and its swipes)"),
            entry!("Ctrl+P", "edit the character's last reply"),
            entry!("Ctrl+O", "edit your own last message"),
            entry!("Ctrl+S", "save the greeting to the card while editing it"),
            entry!("Left/Right", "previous / next swipe or greeting with an empty box"),
            entry!("Ctrl+Left/Right", "previous / next summary branch (wraps)"),
            entry!("Tab", "spelling suggestions for the word under the cursor"),
            entry!("Esc", "stop generating / cancel an edit"),
            entry!("Ctrl+C", "clear a non-empty box; quit when it is empty"),
            entry!("PgUp/PgDn, wheel", "scroll the chat (wheel over the box scrolls the box)"),
        ],
    },
    HelpSection {
        title: "Editing",
        entries: &[
            entry!("click / tap", "edit a message; click an image to open it full screen; fold thinking"),
            entry!("Ctrl+E (editing)", "jump to the end of the line"),
            entry!("Ctrl+A / Ctrl+W / Ctrl+U", "line start / delete word / clear the line"),
            entry!("Ctrl+U / Ctrl+D", "half a box up/down; in forms previous/next field"),
            entry!("Card fields", "// notes show in grey and stay off the prompt"),
        ],
    },
    HelpSection {
        title: "Vim",
        entries: &[
            entry!("qq", "leave INSERT for NORMAL (keys and on/off: config vim)"),
            entry!("i a I A o O", "back to INSERT in different positions"),
            entry!("h j k l w W b B e E 0 ^ $ gg G", "motions; counts work with d / c / y"),
            entry!("x X r dd D cc C yy p P u", "change and yank text; u undoes"),
            entry!("v / V", "VISUAL character / line selection; o swaps ends"),
            entry!("gcc / gc", "toggle // or /* */ comments (card fields) or # comments (/config)"),
            entry!("%s/find/new/[gi]", "replace in all lines; :s on one line; :3,5s, '<,'>s from VISUAL"),
            entry!("<leader>y", "yank a motion, line or VISUAL selection to the clipboard"),
        ],
    },
    HelpSection {
        title: "Chat commands",
        entries: &[
            entry!("/continue (/c)", "continue the last reply"),
            entry!("/regen [nudge]", "regenerate the last reply (replaces its swipes)"),
            entry!("/swipe [nudge]", "write a new swipe of the last reply, keeping the old ones"),
            entry!("/undo [n] (/u)", "delete the last message, or the last n"),
            entry!("/new", "start a new chat with this character"),
            entry!("/newchat (/nc)", "delete THIS chat and start a new one"),
            entry!("/summarize (/summ)", "write a summary branch of the conversation"),
            entry!("/search [text]", "find text in this chat; Enter jumps to a message"),
            entry!("/deletebranch (/db)", "delete the branch that is showing"),
            entry!("/one-shot", "lock this chat permanently (type it twice to confirm)"),
            entry!("/quit", "exit tarpi"),
        ],
    },
    HelpSection {
        title: "Characters & pickers",
        entries: &[
            entry!("/chats", "open, create or delete chats of this character"),
            entry!("/chars", "switch to another character, or delete one (asks first)"),
            entry!("/char", "view and edit this character's card"),
            entry!("/char-img", "show the card's picture in a square window"),
            entry!("/import <card>", "add a character card, lorebook or preset: file, link or JSON"),
            entry!("/persona", "choose who you are in the chat; p sets its prompt position"),
            entry!("/system", "choose, create (+), edit (e) or delete (d) the system prompt"),
            entry!("/presets", "choose or edit RP presets (form, blocks, preset-text variables, lint)"),
            entry!("/new-greeting (/ng)", "add an alternate greeting and edit it"),
            entry!("/del-greeting (/dg)", "delete the greeting that is showing (asks first)"),
        ],
    },
    HelpSection {
        title: "Tools",
        entries: &[
            entry!("/prompt", "show the whole prompt of the next reply (scroll; Esc closes)"),
            entry!("/impersonate", "write your next message for you; lands in the box"),
            entry!("/note (/an)", "edit this chat's Author's Note: text, position, depth, role, interval"),
            entry!("/memory", "vector memory: switch it on, recall older messages, where they go"),
            entry!("/api", "open the API connection and sampler settings (q returns)"),
            entry!("/formatting", "edit the context and instruct templates (q returns)"),
            entry!("/lore", "manage lorebooks: write, edit, import, switch on (q returns)"),
            entry!("/config", "edit config.yaml in a window; Ctrl+S saves and applies"),
            entry!("/help (?)", "this searchable reference; F1 opens it too"),
        ],
    },
    HelpSection {
        title: "Command line & history",
        entries: &[
            entry!("/", "open the command menu above the box"),
            entry!("Tab / Shift+Tab", "next / previous command or path; fills it in"),
            entry!("Enter", "choose the highlighted command (adds a space when it takes an argument)"),
            entry!("Up / Down", "walk command and message history from an empty or one-line draft"),
            entry!("Esc / Ctrl+C", "hide any menu above the box without doing anything else"),
            entry!("After /import", "Tab lists folders and card files; Enter opens a folder or imports a file"),
        ],
    },
];
