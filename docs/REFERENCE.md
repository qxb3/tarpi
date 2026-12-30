# tarpi reference

This is the full manual for tarpi. For installing and a first chat, start with the [README](../README.md).

## How to use this manual

Each section covers one part of tarpi and can be read on its own. Commands are shown as you type them. Keys are the defaults; every chat shortcut can be remapped (see [Configuration](#configuration)).

## Contents

- [Glossary](#glossary)
- [Starting tarpi](#starting-tarpi)
- [Characters](#characters): [Choosing a character](#choosing-a-character) · [The character window](#the-character-window) · [Greetings and card save](#greetings-and-card-save) · [Importing characters](#importing-characters) · [Deleting characters](#deleting-characters) · [Copying from SillyTavern](#copying-from-sillytavern)
- [Chatting](#chatting): [Chat commands](#chat-commands) · [Command menu](#command-menu) · [Path menu](#path-menu) · [Command history](#command-history) · [The status row](#the-status-row)
- [Keys](#keys): [Everyday keys](#everyday-keys) · [Vim modes](#vim-modes) · [Selecting text with the mouse](#selecting-text-with-the-mouse) · [Find and replace](#find-and-replace)
- [Model connections](#model-connections): [The /api window](#the-api-window) · [Presets and samplers](#presets-and-samplers) · [Leak guard](#leak-guard) · [Generic text completion](#generic-text-completion) · [Generic chat completion](#generic-chat-completion) · [Provider catalog](#provider-catalog) · [Reasoning effort](#reasoning-effort) · [OpenRouter](#openrouter) · [Ollama](#ollama) · [Token counts](#token-counts)
- [Prompt building](#prompt-building): [Formatting](#formatting) · [Personas](#personas) · [Author's Note](#authors-note) · [System prompts](#system-prompts) · [Prompt window](#prompt-window) · [RP presets](#rp-presets)
- [Lorebooks and memory](#lorebooks-and-memory): [Lorebooks](#lorebooks) · [The /lore manager](#the-lore-manager) · [Embedding setup](#embedding-setup) · [Local embeddings](#local-embeddings) · [Vector memory](#vector-memory)
- [Chats](#chats): [Files and saving](#files-and-saving) · [Regeneration and nudges](#regeneration-and-nudges) · [Summaries and branches](#summaries-and-branches)
- [Model tools](#model-tools)
- [Sync](#sync): [Choosing a provider](#choosing-a-provider) · [Server provider](#server-provider) · [Git provider](#git-provider) · [Security](#security)
- [Placeholders and macros](#placeholders-and-macros)
- [Appearance](#appearance): [Prose colours](#prose-colours) · [Small screens and phones](#small-screens-and-phones)
- [Configuration](#configuration): [config.yaml](#configyaml) · [Keybinds](#keybinds) · [Data files](#data-files)
- [Limitations](#limitations)
- [Building and how it works](#building-and-how-it-works)
- [Development](#development)

## Glossary

| Word | Meaning |
| --- | --- |
| **Character / card** | The file that describes who you talk to: name, personality, first message. Usually a `.png` or `.json` from a site such as chub.ai. |
| **Backend** | The program that runs the model (llama.cpp, Ollama, and so on). tarpi talks to it. |
| **Persona** | Who *you* are in the chat: a name and a short description. |
| **Swipe** | An alternative version of the same reply. Switch between them with Left and Right. |
| **Prompt** | All the text tarpi sends to the model for one reply. |
| **Lorebook** | Notes added to the prompt only when certain words come up in the chat. |
| **Token** | A piece of text, roughly 3 to 4 characters. Models measure length in tokens. |
| **Context size** | How many tokens the model can read at once. |
| **Window** | A box that opens over the chat, such as `/chars` or `/api`. Esc closes it. |

---

## Starting tarpi

```
tarpi                    # open the character window, pick one, then chat
tarpi tarpi              # continue the latest chat with Tarpi
tarpi tarpi 3            # open Tarpi's chat number 3 (or by name: Tarpi03)
tarpi tarpi -n           # start a new chat (Tarpi01, Tarpi02, ...)
tarpi -l                 # list characters
tarpi tarpi -l           # list Tarpi's chats
tarpi import-st <url>    # copy characters, chats, personas, prompts and presets from SillyTavern
tarpi serve              # share your data with other devices (short: s)
tarpi connect [token]    # sync with the provider chosen by `sync: use:` (short: c)
tarpi git-sync           # sync local data with the Git repository set under `sync.git:`
tarpi m2v convert <dir> <out.m2v>   # pack a Model2Vec model for LocalM2v embeddings
```

Character names match the card name or file name, ignoring case. A unique part of the name is enough. Chats are numbered per character (`Tarpi01`, `Tarpi02`, ...), and you can give a number, an exact name, or part of a name.

Characters are added and deleted inside tarpi, using `/import` and `d` in `/chars`. The command line only chooses what to open.

`s` and `c` are short forms of `serve` and `connect`, so a character named `s` or `c` cannot be opened by name from the command line.

## Characters

### Choosing a character

Running `tarpi` with no character name opens a `choose a character` window over an empty screen. Use ↑ and ↓, then Enter (or click or tap), to pick a character and open its latest chat. Press `d` to delete one; tarpi asks for `y`. Esc, or a click outside the window, quits without opening anything.

If the characters folder is empty, tarpi writes a default card called `Tarpi`. It is an unhinged, funny, blunt assistant who is secretly helpful. The card is written only when that folder is empty, so `tarpi -l` never creates it. While `Tarpi` is the only character, a yellow guide at the bottom of the screen tells you to press Enter on it and type `/import` in the chat.

### The character window

`/char` opens the whole card: file, name, description, personality, scenario, first message, example dialogue, system prompt, post-history instructions, every alternate greeting, and the Character's note. Text appears exactly as stored, so `{{char}}` and `{{user}}` stay as they are.

Every field except the card file is editable, including the name. Renaming writes the new name to the card, but the card file name and the chat folder name stay the same. The name must be one line and cannot be empty.

The **Character's note** (SillyTavern's depth prompt) has its own screen. It holds the text, a **Depth** (`0` means after the last message), and a **Role** (`system`, `user` or `assistant`). The note is sent with every reply, separately from the chat's Author's Note. Empty text sends nothing.

**Comments.** Card fields accept `//` line comments and `/* ... */` block comments. Use them for notes the character should never say. A `//` only starts a comment at the start of a line or after a space, so `https://` stays as text. Comments are kept in the card file, shown in grey, and removed before the prompt is built. A field holding only a comment counts as empty.

Saving writes only the fields you changed. The window stays open after Ctrl+S (or `:w`). `:wq` or `:x` saves and closes. `:q` refuses to close with unsaved changes, and `:q!` discards them. Esc closes without saving; if there are unsaved changes, press Esc again to confirm. A failed save keeps the window open and shows the error on the status line.

The window accepts the same keys as the chat box, including vim modes and the spell checker. Find and replace affects only the field you are editing. In NORMAL mode, `j` and `k` on the last or first row move to the next or previous field, and `gg` and `G` jump to the very first or last line of the window.

### Greetings and card save

While you edit the chat's first message, **Ctrl+S** (or the **Card save** button) writes the edit into the card. tarpi works out which greeting you are viewing by matching its text against the card's first message and alternate greetings, so the correct one is updated even if you have swiped to a different one. The status line says which greeting was saved. `{{char}}` and `{{user}}` are restored if the original greeting used them.

Enter or **Save** changes only this chat. **Card save** changes the card for every future chat.

`/new-greeting` (`/ng`) opens a window for a new alternate greeting. Enter or **Save card** adds it to the card and makes it the current swipe in this chat. Esc or **Cancel** discards it. Shift+Enter adds a line. `/del-greeting` (`/dg`) deletes the greeting that is showing, after asking first.

### Importing characters

```
/import tarpi.png                                     # V2 or V3 card PNG
/import ~/Downloads/tarpi.json                        # card JSON (V1, V2, V3 or Pygmalion)
/import /path with spaces/tarpi.png                   # quotes or \ before spaces also work
/import https://chub.ai/characters/<creator>/<name>   # chub.ai (also characterhub.org)
/import https://pygmalion.chat/character/<id>         # pygmalion.chat
/import https://example.com/cards/tarpi.png           # a direct link to a card file
/import {"name": "Tarpi", ...}                        # JSON given directly
```

Paths work like a shell's: `~` is your home folder, and a relative path starts from the folder tarpi was started in. `/import` with nothing after it shows the options. Press Tab after `/import ` to browse folders (see [Path menu](#path-menu)).

tarpi saves the card as it came, so a PNG stays a PNG and a JSON file stays JSON. The file is named after the character, such as `Tarpi.png`, or `Tarpi-1.png` if that name is taken. Before saving, tarpi checks that the input really is a card. It must be a PNG containing a `chara` or `ccv3` chunk, or JSON containing `spec`, `name` or `char_name`.

**Name clashes.** If another character already has the card's name, tarpi asks what to do. **Import** (Enter or `i`) saves the card under the next free number, such as `Tarpi-1`, and writes that number into the card's name as well. If the card includes a lorebook, that book is copied and linked to the new character. **Cancel** (Esc, `c`, `q` or a click) imports nothing. Arrow keys, Tab, or `h` and `l` move between the buttons. If another window is open when the import finishes, the question waits until that window closes.

**Links.** tarpi fetches chub.ai, characterhub.org and pygmalion.chat links itself. Any other http or https link is treated as a direct link to a card file, up to 50 MB. If every attempt fails, tarpi lists the reason for each one. Downloading the card PNG in a browser and importing the file always works. Lorebook links are refused.

**While it runs.** The import runs in the background, and you can keep chatting. The status row shows `importing… 5s`. When it finishes, tarpi shows `imported "Tarpi" (Tarpi.png)`. Only one import runs at a time. Leaving the chat cancels a download that is still in progress. Before any chat is open, `/import` is unavailable, which is why the default `Tarpi` card exists.

With `tarpi connect`, the characters folder is the local copy of the server's data. An import changes that copy, and the next sync passes it on. If two devices import the same new name at once, the newer one wins and the older is kept beside it.

### Deleting characters

In `/chars`, press `d` on a character. tarpi asks `Delete 'Tarpi' and its chats? y = yes, other = no`. **Only `y` confirms**; Enter does not. The card file and the character's chat folder, including any `_before-summary` copies, are deleted. The list stays open with a note such as `deleted Tarpi and its 3 chats`.

Deleting the character you are chatting with stops any reply in progress, deletes everything, and returns you to the `choose a character` window. If it was the only character, the default card is written and offered again. In a `/one-shot` chat, a reply that is still being written cannot be stopped, so that character cannot be deleted until the reply finishes. **Deletion cannot be undone.** With `tarpi connect`, the deletion is passed on to the server. A file that was changed on the other side in the meantime is never deleted.

### Copying from SillyTavern

`tarpi import-st <url>` copies data from a SillyTavern server that does not require a login. Accounts and basic auth are not supported. The command only reads from the server.

```
tarpi import-st http://127.0.0.1:8000
tarpi import-st http://127.0.0.1:8000 --overwrite
```

- **Personas** (name, title, description, position, depth, role and lorebook; pictures are not included) are copied into `persona/`. A name clash saves the new one as `name-2.yaml`. An identical persona is skipped, so running the command again is safe. `--overwrite` (or `-o`) replaces the persona with the same name and title. If you have not chosen a persona yet, the server's active persona becomes yours.
- **System prompts** are copied into `system-prompt.jsonl` the same way. The server's active prompt becomes yours if you have not chosen one.
- **Characters** are copied into `characters/` as card PNGs with the same file names. An existing character is skipped unless you pass `--overwrite`.
- **Chats** are copied into `chats/`. An existing chat is kept unless you pass `--overwrite`.
- **RP presets** are copied into `presets/` in the same way.

---

## Chatting

### Chat commands

Type these in the message box, or type `/` to open the command menu. Arguments in square brackets are optional.

**Characters and chats**

| Command | What it does |
| --- | --- |
| `/chats` | Open a window of all chats, newest first, labelled `Character/chat`. Choose one to switch to its character and open it, choose `+ new chat` to start a new chat with the current character, or press `d` to delete one (asks `y`). The open chat can't be deleted here (use `/newchat` instead). The exception is when it is the last chat of the current character: then tarpi returns to the character window. Backup copies (`_before-summary`) are not listed. |
| `/chars` | List every character (★ marks favourites). Choose one to switch to it. Press `d` to delete a character and all its chats (asks `y`). |
| `/char` | Open this character's card to read and edit it. See [The character window](#the-character-window). |
| `/char-img` | Show the card's picture. It is shown at full resolution where the terminal supports it, and as half-block characters elsewhere, including Termux and tmux. Force a mode with `TARPI_IMAGE=blocks\|kitty\|iterm\|sixel`. Any key or click closes it. |
| `/import <thing>` | Add a card (file, chub.ai or pygmalion.chat link, direct link or JSON text), a standalone lorebook, or an RP preset. tarpi works out which it is from the content. |
| `/persona` | Choose who you are. `+ new persona` creates one, `e` edits, `p` sets where its description goes, `d` deletes. See [Personas](#personas). |
| `/new` | Start a new chat with this character and keep the current one. |
| `/newchat`, `/nc` | Delete this chat and start a new one. |
| `/one-shot` | **Lock this chat permanently.** See the note below. |
| `/quit`, `/q` | Exit. |

**Writing and replies**

| Command | What it does |
| --- | --- |
| `/regen [nudge]` | Rewrite the last reply, optionally steered. See [Regeneration and nudges](#regeneration-and-nudges). |
| `/swipe [nudge]` | Write a new swipe of the last reply and keep the existing ones. |
| `/next [nudge]`, `/n` | Ask the character to reply without sending a message, like an empty send. |
| `/continue`, `/c` | Keep writing the last reply. |
| `/undo [n]`, `/u [n]` | Delete the last message, or the last `n`. Stops at the first message of a branched chat. |
| `/impersonate`, `/imp` | Have the model write your next message. It streams into the input box, and Esc stops it and keeps what has arrived. Nothing is saved to the chat. |
| `/image <path-or-url> [description]`, `/attach` | Attach a picture to your next message. Pasting a single image path, image URL or `data:image` URI does the same. The picture is sent only when the active preset allows media and the connection's vision switch is on. |
| `/search [text]`, `/find` | Search this chat's messages. Enter jumps to a message. |
| `/prompt` | Show the exact prompt the next reply will use. See [Prompt window](#prompt-window). |
| `/note`, `/an` | Edit this chat's Author's Note. See [Author's Note](#authors-note). |

**Settings and knowledge**

| Command | What it does |
| --- | --- |
| `/api` | Model server settings: address, model and samplers. Quit with `q` or Esc to return to the chat. |
| `/models` | Switch the active connection's model in the same full-screen picker. The choice is saved at once. |
| `/system` | Choose the system prompt. Off while an RP preset is active. See [System prompts](#system-prompts). |
| `/presets` | Choose or edit an RP preset. See [RP presets](#rp-presets). |
| `/formatting` | Context template, instruct template and reply cleanup. See [Formatting](#formatting). |
| `/lore` | Manage lorebooks. See [The /lore manager](#the-lore-manager). |
| `/embedding`, `/embed` | Embedding connections for lorebooks and vector memory. See [Embedding setup](#embedding-setup). |
| `/memory` | Vector memory settings. See [Vector memory](#vector-memory). |
| `/tools [on\|off\|default]` | Turn model tools on or off for this chat. With no argument it toggles. `default` removes the override. See [Model tools](#model-tools). |
| `/config` | Edit `config.yaml` in a window. Ctrl+S (or `:w`) checks, saves and applies it. `:wq` saves and closes. |
| `/summarize`, `/summ` | Write a summary of the chat as a new branch. See [Summaries and branches](#summaries-and-branches). |
| `/summarize-prompt`, `/summ-prompt` | Edit the instructions `/summarize` sends. |
| `/deletebranch`, `/db` | Delete the branch that is showing. |
| `/new-greeting`, `/ng` and `/del-greeting`, `/dg` | Add or delete an alternate greeting. See [Greetings and card save](#greetings-and-card-save). |
| `/help`, `/h` | Show every key and command. F1 does the same. |

Commands that take a required argument are `/import`, `/image`, `/regen`, `/swipe`, `/next` and `/undo`; `/search` and `/tools` accept an optional one. Longer spellings such as `/characters` or `/summarise` still run when typed in full.

**One-shot mode** locks a chat for good. You cannot edit it, undo, regenerate, continue, swipe, switch greetings or make summary branches. You can still send new messages. Typing `/one-shot` asks you to type it a second time to confirm; anything else cancels. A muted `one-shot · read-only` tag appears at the start of the status row. The lock is stored in the chat file as `tarpi_one_shot`, and **no command undoes it**.

### Command menu

Typing `/` opens a menu of commands above the message box. The menu narrows as you type, so `/ch` lists `/chats`, `/char`, `/chars` and `/char-img`. It appears only while the box holds a single `/word` in INSERT mode, and it closes once you type a space.

| Key or action | What it does |
| --- | --- |
| Tab or Down | Move to the next command and fill it in. A space is added only for commands that take an argument. |
| Shift+Tab | Move to the previous command, wrapping around. |
| Up | On a bare `/` after running a command, brings back command history. Otherwise, the same as Shift+Tab. |
| Enter | Choose the highlighted command. Commands without an argument run at once. Commands that take an argument are filled in with a space, so `/imp` becomes `/import `. A full name or short form such as `/c` or `/nc` runs as typed. |
| Click or tap | Fill in the command. Commands without an argument run at once. |
| Esc or Ctrl+C | Hide the menu. The box keeps its text. |

The menu lists short forms such as `/summ`, `/nc`, `/db`, `/n`, `/c`, `/u`, `/q` and `/h`.

Esc or Ctrl+C with a menu open only hides that menu. It does not quit, stop a reply, cancel an edit or leave a mode. With no menu open, Esc does what it normally does.

### Path menu

After `/import `, press Tab to browse folders and card files (`.png` and `.json`).

The path menu never opens on its own. With just `/import `, it lists the folder tarpi was started in, and `~` means your home folder. Typing after the last `/` narrows the list, ignoring case. Hidden files appear only when you type a name starting with `.`. A path in quotes, such as `/import "~/My Cards/so`, or one with `\ ` before its spaces, is understood. The menu does not open for a link or for JSON text, or when nothing matches. It works even with `command_menu: false`.

| Key or action | What it does |
| --- | --- |
| Tab | With the menu closed, opens it and fills in the first entry. With it open, fills in the next entry, wrapping around. |
| Down, Up, Shift+Tab | Next or previous entry. |
| Enter | Choose the entry. A folder is filled in and opened. A file is filled in and imported at once. |
| Esc or Ctrl+C | Hide the menu. |
| Click or tap | A folder opens. A file closes the menu. |

A folder is filled in as `folder/`, and spaces as `\ `, so the box always holds a path `/import` can read back.

### Command history

tarpi remembers every command it understood, with its arguments, and every message you sent. These are stored newest last in `~/.config/tarpi/command_history`, the last 200 entries, one per line. The history survives quitting, switching chats or characters, and is shared between terminals. Delete the file to clear it. Unknown commands are not stored. With `command_hist` in `sync: items:`, the file is also shared between synced devices (`tarpi connect` uses the shared copy).

- **Up** in INSERT mode puts the newest entry in the box, whether the box is empty, holds a one-line draft, or holds only `/`. Press Up again to go further back. **Down** moves forward, and past the newest entry it brings back your draft.
- A half-typed `/word` belongs to the command menu, so Up and Down cycle through matching commands while the menu is open.
- Enter sends the message or runs the command shown. Typing or editing ends the walk through history.
- History only starts from a single-line draft, not while you are editing a message. A recalled entry can itself be several lines.
- Up and Down no longer scroll the chat from the input box. Use PgUp and PgDn, or the mouse wheel. In NORMAL and VISUAL modes, and while editing a message, Up and Down move the cursor.
- History works even with `command_menu: false`.

### The status row

The row under the input box shows the number of messages and the token count of the whole prompt. That count covers the system prompt, card, persona, examples, instruct formatting and every message. It is **not** trimmed to fit the context window.

The count is exact once the backend's count route, or a reply's `usage`, has answered. Local servers with a documented tokenizer count by default. Hosted providers can count too, but only when you turn on *Count tokens before reply* for that connection. Until an exact count arrives, the row shows an estimate such as `~1.2k`, based on `chars_per_token`. The row stays unchanged while a reply is being written.

---

## Keys

### Everyday keys

These are the default keys. Each one can be changed under `keybinds:`, and `?` or F1 shows the keys in use.

| Key | What it does |
| --- | --- |
| Shift+Enter | New line. Needs a terminal with the kitty keyboard protocol (kitty, WezTerm, foot, Ghostty, Alacritty, recent iTerm2). |
| Enter, or **Send** | Send. An empty box asks the character to reply. |
| Esc | Hide an open menu. Otherwise stop generating (the partial reply is kept) or cancel an edit. |
| Ctrl+K, `/continue` | Continue the last reply. |
| Ctrl+R | Regenerate the last reply. The new reply replaces it and removes its swipes. |
| Ctrl+T | Cycle the input box between `/regen`, `/swipe` and `/next`, keeping any nudge and the cursor position. |
| Ctrl+P | Edit the character's last reply. |
| Ctrl+O | Edit your last message. |
| Ctrl+E (while editing) | Jump to the end of the line. |
| Ctrl+S | While editing the chat's first message: also save the change to the card. See [Greetings and card save](#greetings-and-card-save). |
| Click in the input box | Move the cursor there, including while editing a message. |
| Click a message | Edit that message in the input box. Enter saves, Esc cancels, and your draft comes back. |
| Left, Right | Previous or next swipe of the last reply. Works only when the box is empty and nothing is being edited. In a new chat, before any message is sent, they switch between the card's alternate greetings. Right past the last swipe generates a new one. |
| Ctrl+Left, Ctrl+Right | Previous or next summary branch, with an empty box. |
| PgUp, PgDn, mouse wheel | Scroll the chat. Over the input box, the wheel scrolls only the box. Click the ↓ in the status row (or type) to jump to the newest message. |
| Tab | Spelling suggestions for the marked word at the cursor, when `editor.spellcheck: true`. |
| F1 | Open help. Scroll with ↑ and ↓, PgUp and PgDn, Home and End, or the wheel. Any other key closes it. |
| Ctrl+C | Clears a non-empty box or command line first. Quits when the box is empty. Hides an open menu instead, if one is showing. |
| Ctrl+D | Quits when the box is empty. Otherwise deletes the character at the cursor. |
| Ctrl+A, Ctrl+W, Ctrl+U | Line start, delete word, clear the line. |

### Vim modes

The message box can work like vim. It starts in INSERT mode, which is normal typing, including when you open a message to edit. Type `qq` quickly (you can change the keys) to reach NORMAL mode. The current mode appears under the box. Enter sends in INSERT and NORMAL mode, and Shift+Enter adds a new line in every mode.

To turn vim modes off, set `editor: {vim: {enabled: false}}` in `/config`. The box then becomes plain text editing.

| Keys | What they do |
| --- | --- |
| `i a I A o O` | Return to INSERT mode, at the cursor, after it, at the line start or end, or on a new line below or above. |
| `h j k l w W b B e E 0 ^ $ gg G` | Movement. Counts work (`3w`). Capital letters move by WORD. A count on `j` or `k` (`11j`) moves that many *lines* in the file, while a bare `j` or `k` moves by display rows. |
| `x X r<c>` | Delete the character, delete the character before the cursor, replace a character. |
| `gcc` | Toggle comments on the current line. A count comments that many lines. Uses `//` in card fields and `#` in `/config`. |
| `dd cc yy D C S s` | Line and end-of-line operations. |
| `d c y` plus a motion | For example `dw`, `cW` or `y$`. |
| `d c y` plus `i` or `a` plus an object | Text objects: `iw aw iW aW` (word), `i" a"` and `i' a'` (quotes), backtick quotes, `i* a*` (a `*narration*` around the cursor), `i( a( ib ab`, `i[ a[`, `i{ a{ iB aB` (brackets), and `i< a<`. When the cursor sits before a quote pair on the same line, the next pair is used. |
| `Y` | Yank the line, same as `yy`. |
| `gg` and `G` in `/char`, persona, system prompt and note windows | Go to the first line of the first field, or the last line of the last field. |
| `<leader>y` plus a motion, `<leader>yy`, `<leader>Y` | Yank as above, and also copy to the system clipboard. A count goes before the leader, as in `3<leader>yy`. |
| `v` `V` | VISUAL mode, by character or by line. |
| `p` `P` | Paste after or before the cursor. |
| `u` | Undo. A count goes back that many steps (`3u`). |

`y` fills vim's own register, which `p` and `P` use. `<leader>y` also sends the text to the system clipboard using `wl-copy`, `xclip`, `xsel`, `pbcopy`, `termux-clipboard-set` or `clip.exe`. If none of those is available it falls back to OSC 52, which works over SSH. In tmux, enable it with `set -g set-clipboard on`. The status line reports what was copied and how. `<leader>` defaults to `space` and can be changed with `editor.vim.leader`.

**Undo steps.** One INSERT session is one undo step. Each NORMAL-mode change, such as `x`, `dd`, `p` or `:s`, is one step on its own. Picking a spelling suggestion, pasting, Ctrl+U clearing the box, and Backspace, Delete or Ctrl+W in NORMAL mode each count as separate steps. The undo history is cleared when you send the message or open a different message for editing.

### Selecting text with the mouse

Dragging with the button held down in any text editor selects the text under the pointer, shown in reverse video. This works in the chat box, the `/char` fields, `/config`, lorebook and embedding text windows, and the `/api` value editor. A plain click still just moves the cursor. Once you release the button, a non-empty selection is copied to the system clipboard, the same as `<leader>y`. The highlight stays until your next press, which also clears it.

With vim modes on, the drag enters VISUAL mode anchored at the press point, so `d`, `y`, `c`, `<leader>y` and the other VISUAL commands act on it. With vim modes off, the text is highlighted but no vim commands apply. Transcript text can't be selected this way. Hold Shift to use the terminal's own selection instead.

| Keys | What they do |
| --- | --- |
| `d` `x` | Delete the selection. `D` `X` deletes whole lines. |
| `y` `Y` | Yank the selection. `Y` yanks whole lines. |
| `<leader>y` `<leader>Y` | The same, and also copy to the system clipboard. |
| `c` `s` | Change the selection. `C`, `S` and `R` work on whole lines. |
| `gc` | Comment the selection. In card fields, `v` wraps it in `/* */`, and `V` toggles `//` on its lines. In `/config`, both toggle `#` on the lines touched. Running it again removes the marks. |
| `p` `P` | Replace the selection with the register. `p` keeps the replaced text. |
| `i` or `a` plus an object | Select a text object, such as `viw`, `vi"` or `va(`. |
| `o` | Move to the other end of the selection. |
| `j` `k` (after `V`) | Move by whole lines, even when a long line wraps across several rows. |
| `v` `V` | Switch between character and line selection. Pressing the active one leaves VISUAL mode. |
| Esc | Leave VISUAL mode. Press Esc again to cancel an edit. |

### Find and replace

In NORMAL mode, `:` opens a Vim-style command line on the bottom row. In VISUAL mode it starts with `'<,'>`, which covers the selected lines. Enter runs the command. Esc leaves it, and so does Backspace on an empty line. Ctrl+U clears it, and Ctrl+W deletes a word.

| Command | What it does |
| --- | --- |
| `:%s/find/new/` | Replace the first `find` on every line. |
| `:%s/find/new/g` | Replace every `find`. |
| `:s/find/new/` | Replace on the current line only. |
| `:3,5s/...`, `:.,$s/...`, `:'<,'>s/...` | Limit to a range of lines. `.` is the current line, `$` the last, `%` everything. |
| `:5` | Go to line 5. |
| `:q`, `:q!` | Close the window. `:q` refuses if there are unsaved changes. `:q!` discards them. |

- **Flags:** `g` replaces every match on a line. `i` ignores case, and `I` matches case (the default).
- **Delimiter:** any character can be the delimiter, as in `:%s#a/b#c#`. `\/` is a literal `/`.
- **Replacement:** `&` stands for the matched text (`\&` is a literal `&`), and `\n` is a line break. Leaving out the replacement deletes the match, as in `:%s/foo`.
- **Preview:** while you type the pattern, every match is highlighted in black on yellow, and the bottom row shows the count (`no match` in red). After the second delimiter, the result is previewed with the new text in green. Nothing changes until you press Enter, and Esc restores the text.
- **After:** the status line reports `N substitutions on M lines` or `E486: Pattern not found`. `u` undoes an entire `:s`.
- Matching is plain text, not regular expressions, so `.` and `*` match themselves.

---

## Model connections

### The /api window

`/api` is where you tell tarpi which model to use and how it should behave. It opens full-screen over the chat. Quit with `q` or Esc, and you return to the same chat, scroll position, draft and swipes. Saved changes apply at once, to the next reply.

Connections are stored in `~/.config/tarpi/api.yaml`. Replies go straight to the backend, with no other API in between. The first time you open `/api`, a connection called `local` is created, pointing at llama.cpp's server at `http://127.0.0.1:8080`. Press `n` to add another. With no active connection, sending a message shows `no API connection` and nothing is generated.

The window has two panes. On the left are your connections, with ★ marking the one chats use. On the right are the address, the optional API key (for servers started with `--api-key`), and every setting, grouped as Generation, Sampling, Repetition and Advanced, with extra rows for reasoning effort and image input where the connection kind supports them. Settings that differ from their defaults appear in yellow.

| Key or action | What it does |
| --- | --- |
| Up, Down (`j`, `k`) | Select a setting, or a connection when the list has focus. |
| Left, Right (`h`, `l`) | Step a slider by one, or flip a switch. Shift with the arrows, or `H` and `L`, steps by ten. |
| Home, End | Set a slider to its minimum or maximum. |
| Enter | Type an exact value for a slider, number, text, address or key. Flips a switch. |
| Click, drag, or wheel | Set a slider with the mouse. The wheel scrolls. |
| `r` or Backspace | Reset the selected setting. `R` resets every setting of the connection. |
| `t` | Test the connection. Shows the loaded model and the server's context size. |
| `c` | Set *Context size* to the value the server reported. |
| `p` | Open presets: Normal, Creative or Crazy. Enter applies, `*` marks the one in use, and `1` to `3` jump to one. |
| `a` | Use this connection for chats (★). |
| `n`, `d` | Add a connection, or delete the selected one. |
| `[`, `]`, Tab | Previous or next connection. Tab moves between the list and the settings. |
| `s` | Save to `api.yaml`. Quitting with unsaved changes asks first. |
| `q`, Esc | Quit. |

Text settings open in the shared text editor when you press Enter. Single-line fields open in a small window. *Extra request fields* opens full-screen, where Ctrl+S accepts and Esc cancels. Vim modes, mouse selection and `:` commands all work inside these editors.

**Good to know**

- Chats re-read `api.yaml` before every reply. Saving in `/api` takes effect on the next message, even if you saved from another terminal.
- *Context size* is how much history tarpi sends. Keep it at or below the server's own limit (for llama.cpp, the `-c` value).
- *Extra stop strings* takes a JSON list of strings, and *Extra request fields* takes a JSON object. Invalid values are refused when you press Enter.

**Connection setup and migration.** `api.yaml` records a `schema: 3` marker. Older files are migrated once, on load, and saved back. Connections with kind `chat` whose address matches a catalog profile become that profile. Kinds `openrouter`, `llamacpp` and `ollama` become `openrouter_chat`, `llamacpp_server` and `ollama_chat`. Names, keys, addresses and settings are kept (legacy `n_predict`/`num_predict` become `max_tokens`, and `repeat_penalty` becomes `repetition_penalty`). Files marked `schema: 3` are not migrated again.

### Presets and samplers

A preset sets all the sampler values in one step: the Sampling and Repetition settings (Temperature, Top P, Top K, Min P, Typical P, Top A, and the repetition, frequency and presence penalties). Anything the preset does not name goes back to its default. Generation settings (such as max reply tokens, context size, stream reply, seed and extra stop strings), Advanced settings, the address and the key are left alone. Applying a preset changes the window only, so press `s` to save it.

- **Normal** is balanced: temperature 0.8, top-p 0.95, top-k 40, min-p 0.05, repetition penalty 1.05.
- **Creative** is more varied: temperature 1.15, top-p 0.98, top-k 80, min-p 0.04, repetition penalty 1.05.
- **Crazy** is wild: temperature 1.8, top-p 1.0, top-k off (`0`), min-p 0.02, repetition penalty 1.1.

### Leak guard

tarpi watches the reply as it streams. If the model starts writing a turn marker, such as `<|im_start|>`, `<|eot_id|>`, `[INST]` or `### Instruction:`, the reply is cut off just before it and the request is dropped. The same happens for a line that starts with your name (`You:`, including indented or markdown forms like `**You:**`), for the instruct template's prefixes, and for any stop string. Control tokens are caught even when garbled, with stray spaces, zero-width characters, look-alike brackets, or missing bars. The guard recognises the token names of Llama 3 and 4, ChatML, Gemma, DeepSeek, Granite and fill-in-the-middle models. A possible marker at the end of the text is held back briefly, so nothing appears and then disappears. The guard is always on and needs no setup.

### Generic text completion

This kind talks to `POST /v1/completions`. It suits vLLM, LM Studio, KoboldCpp, TabbyAPI, text-generation-webui, llama.cpp's `/v1` routes, and similar servers.

- **Address:** for example `http://127.0.0.1:8000`. A trailing `/v1` is fine, and tarpi adds it if it is missing.
- **API key:** only if the server requires one. It is sent as `Authorization: Bearer`.
- **Model name:** sent as `model` with every request. OpenAI, vLLM, LM Studio and most hosted servers need it, while many local servers ignore it.
- **`t` (test)** calls `GET /v1/models`, shows the first model listed, and reports the context length if the server gives one (vLLM does), which `c` can copy.

tarpi builds the whole prompt itself, using the context and instruct templates, and sends it as a single text `prompt`. The chat endpoint is not used. A model that is served only through chat needs the [generic chat completion](#generic-chat-completion) kind instead.

**Which settings are sent.** Temperature, Top P, *Max reply tokens*, stop strings and *Stream reply* are always sent. Settings that only some servers understand (Top K, Min P, Typical P, repetition penalty, frequency and presence penalties, seed, and *Ban EOS token*) are left out while they are at their "off" value. Strict servers therefore never receive a field they would reject.

**Extra request fields** takes a JSON object, such as `{"xtc_probability": 0.5, "xtc_threshold": 0.1}`. It is merged into every request and overrides the settings above, except `prompt` and `stream`. `{"max_completion_tokens": N}` replaces `max_tokens`, which some newer hosted models require. Presets set Sampling and Repetition only, and they turn on Top K, Min P and the repetition penalty, so use them only with servers that understand those fields.

**Token count.** If the server has `POST /tokenize` (vLLM and llama.cpp do) and *Count tokens on the server* is on, the count is exact. Otherwise the count comes from the `usage` the server reports, which requires `stream_options: {"include_usage": true}`. A server that rejects `stream_options` can be told to omit it with `{"stream_options": null}` in *Extra request fields*.

### Generic chat completion

This kind talks to `POST /v1/chat/completions`. It is offered by llama.cpp's `/v1`, LM Studio, vLLM, KoboldCpp and hosted APIs. Use it for models that are served only as chat models.

- **Address, API key, `t`, samplers and presets** all work as they do for text completion.
- **Model:** select **Model** and press Enter, or run `/models`. tarpi fetches `GET /v1/models` into a full-screen picker. If the list fails or is empty, Enter uses whatever you typed.
- **Reasoning effort** is the `‹ effort ›` selector below **Model**. Its choices come only from the model's metadata, as described in [Reasoning effort](#reasoning-effort).

**No instruct template.** tarpi sends the chat as `messages`, and the server applies the model's chat template. *Instruct mode* in `/formatting` is therefore ignored. The context template is still used in full.

**What each part becomes.** The story string (system prompt, description, personality, scenario, persona, lore before and after the character, and the Author's Note anchors) becomes the first **system** message. Example dialogue becomes alternating **user** and **assistant** turns. The chat history keeps its roles. The Author's Note, character depth prompts, lore inserted at a depth, and vector memory are added as **system** messages, or as user or assistant messages, at their depth. `/regen <nudge>` adds a system message just before the reply, and `/continue` ends with the character's half-written reply as an **assistant** message. `/prompt` shows every message with its role.

**Extra request fields** override the sampler settings. They never override `messages` or `stream`. `{"max_completion_tokens": N}` replaces `max_tokens`, and `{"stream_options": null}` removes the usage request.

### Provider catalog

The catalog holds 54 ready-made profiles. Each profile is data that describes one provider: its request format (OpenAI Chat, Anthropic, Gemini or Cohere), its auth header, how it expresses reasoning, its streaming usage policy, and where to count tokens.

**Hosted (44):** `openai_cloud`, `anthropic`, `gemini`, `xai`, `mistral`, `cohere`, `deepseek`, `alibaba`, `moonshot`, `zai`, `minimax`, `baidu`, `tencent`, `volcengine`, `azure`, `bedrock`, `vertex`, `databricks`, `together`, `fireworks`, `groq`, `cerebras`, `sambanova`, `deepinfra`, `nebius`, `novita`, `siliconflow`, `nvidia_nim`, `hyperbolic`, `featherless`, `perplexity`, `openrouter_chat`, `nanogpt`, `requesty`, `huggingface`, `vercel`, `venice`, `chutes`, `aimlapi`, `cometapi`, `cloudflare`, `beavernet`, `sandbase`, `refuseless`.

**Local (10):** `ollama_chat`, `llamacpp_server`, `vllm`, `sglang`, `lmstudio`, `koboldcpp`, `tabbyapi`, `localai`, `mlxlm`, `dockermodelrunner`.

In the picker, press `n` in `/api`. The picker lists the two generic kinds under **Generic endpoints**, then the catalog under **Frontier cloud APIs**, **Cloud inference**, **Gateways and routers**, and **Local / self-hosted**. Type to filter by name, kind or group. Ctrl+U clears the filter, Enter picks, and Esc cancels. Picking a profile creates a connection with its default address, model settings and auth style, and selects it so you can enter a key and model.

Hosted profiles have a fixed address, shown grayed out and locked. Only the generic kinds, the local profiles, and profiles whose default address contains a placeholder (Azure resource, Vertex project and location, Databricks workspace, Cloudflare account) have an editable address. For local profiles the catalog address is only a default, so you can point it at any host and port.

If a generic chat connection's address is set to a URL that matches a catalog profile, it switches to that profile automatically and keeps its model and settings. Custom URLs stay as generic chat.

**Usage and counts.** Responses and streams are normalised into prompt tokens, completion tokens, `total_tokens`, reasoning tokens, cached tokens and cache-write tokens. When the provider sends `total_tokens`, that figure is used. Otherwise the total is prompt plus completion, with reasoning added only where a provider reports it outside the completion count. Counts are preflight-checked where the provider offers a documented count route, such as OpenAI or Mistral's input-token endpoint, Anthropic's `count_tokens`, or Gemini's `countTokens`. Hosted counts are off by default and can be turned on per connection with *Count tokens before reply*.

Reasoning traces are read from `reasoning_content`, `reasoning`, content parts, provider-specific thinking blocks, and Ollama's `thinking` field. Provider-reported reasoning is kept on the message regardless of `<think>` splitting. Signatures and base64 data are never shown.

### Reasoning effort

The **Reasoning effort** setting stores one canonical value, such as `low`, `high`, or `none`. Each profile converts that value into the request fields its provider expects, for example `reasoning_effort`, `thinking`, `reasoning: {effort}`, `enable_thinking`, `thinkingConfig`, or `chat_template_kwargs`. An empty value or `auto` sends nothing.

Allowed levels come **only from the provider's model list**, where the provider advertises them. If it does not, you can type a level yourself, or leave the setting unset. tarpi never guesses levels from a model's name. Picking a model in `/models` for a model that declares levels opens a short dialog first. Its rows are *default (model's own)* followed by each declared level, and Enter picks one. Esc keeps the default.

### OpenRouter

Use the catalog's `openrouter_chat` profile (labelled **OpenRouter (Chat Completions)**), which is preconfigured for [openrouter.ai](https://openrouter.ai) with the address `https://openrouter.ai/api/v1` and an API key from openrouter.ai/keys. Replies go to `POST /v1/chat/completions`, so any model OpenRouter serves through chat completions can be used. Reasoning effort maps to OpenRouter's `reasoning: {effort}` field, with `off` sent as `none`.

To pick a model, select **Model** and press Enter, or run `/models`. Type to filter: every word you type must match the model's ID or name, ignoring case. Up, Down, PgUp, PgDn, Home, End, the wheel and clicks choose a model, and Esc cancels. Ctrl+U clears the filter, and Ctrl+R reloads the list. Each line shows the model ID and its context length when the provider reports one. If nothing matches, Enter uses what you typed as the model name.

Press `c` to copy a known context length into *Context size*, then `s` to save. `t` tests against the profile's routes (`/v1/models`, then `/health`). OpenRouter has no tokenizer count route, so token counts come from the `usage` reported with each reply.

### Ollama

The `ollama_chat` profile (labelled **Ollama (chat compat)**) talks to Ollama's OpenAI-compatible `/v1/chat/completions`, at `http://127.0.0.1:11434` by default. Old native Ollama connections migrate to this profile on load. An API key is needed only for a proxy or hosted Ollama. Model lists come from `/v1/models` and are enriched by calling `POST /api/show` for each model; the thinking values it reports fill the **Reasoning effort** selector. Reasoning effort is sent as `reasoning_effort` (with `off` sent as `none`), and an empty value sends nothing. Ollama has no tokenizer count route, so counts come from the reply's `usage`.

### Token counts

The status row shows a count from one of three places. The first is a count route, if the connection has one and it is on. The second is the `usage` the backend reports with each reply, which is exact until the chat changes. The third is the `chars_per_token` estimate, shown with a `~`. A missing or partial usage report never marks a count as exact.

---

## Prompt building

The prompt is what tarpi sends the model for each reply. Several settings control how it is built.

tarpi re-reads its files before every reply, so a change to a template, persona, system prompt or sampler applies to the next message.

### Formatting

`/formatting` opens a full-screen editor for how tarpi lays out the text it sends. The defaults suit most models. Change them only if your model needs a particular template, such as ChatML or Llama 3. Settings are stored in `~/.config/tarpi/formatting.yaml`. It is local to each device unless the `formatting` sync item is enabled on the server or in the Git repository's `.item-settings` (see [Sync](#sync)). Until you save, the built-in defaults apply.

The editor has four parts.

**Context template.** This is the story string, which is built from placeholders such as `{{description}}`, `{{personality}}`, `{{scenario}}`, `{{persona}}`, `{{system}}`, `{{char}}` and `{{user}}`. The `{{#if description}}...{{/if}}` form includes text only when the value exists. The section also sets where the story string goes. It can go at the top of the prompt, or into the chat history at a given depth. Other settings cover *Always add the name*, example messages (`gradual push-out`, `always include`, `never include`), the example separator, the chat start, and the stop-on-separators and stop-on-names switches.

**Instruct template.** This controls whether instruct mode is on, the name behaviour (`none`, `force` or `always`), the wrap and macros, the prefix and suffix for the user, assistant and system roles, the first and last assistant and user prefixes, the last system prefix, the skipping of examples, and the stop sequence and stop strings. It also holds the prefix and suffix of the story string.

**Reply cleanup.** This trims unfinished sentences, collapses blank lines, can force a single line, and takes custom stop strings, one per line. Macros work in those strings.

**Display.** *Streaming speed* sets how many tokens appear per second while a reply streams. `0` means as fast as they arrive, which is the default. This affects only the display, not the generation. When the stream ends, the rest of the reply types out at this speed before it is saved. Esc skips the wait and keeps what has arrived. *HTML/Markdown rendering* has three modes. `render` (the default) turns Markdown and HTML into terminal styling and shows pictures inline. `strip` removes the markup and keeps the words. `raw` shows the text exactly as stored. *Image rendering* controls images while HTML/Markdown rendering is `render`: `render` (the default) loads and draws them, `text` shows `[Image]` instead and never loads them, and `hide` shows nothing and never loads them. Display settings change only what you see. The stored message does not change, and editing still shows the raw markup.

**Presets.** Press `p` on a setting to choose a preset for the section the cursor is in. Instruct presets include Off, ChatML, Llama 2 and 3, Mistral, Phi, Gemma, Zephyr, Command R, DeepSeek V3, Vicuna, Alpaca and more from SillyTavern. Context presets include Default, Short, Labeled, Pygmalion, Story, Roleplay and No separators. A preset replaces only its own section. Reply cleanup and Display have no presets.

| Key | What it does |
| --- | --- |
| ↑ ↓ (`k` `j`), PgUp, PgDn, Home, End | Select a setting. Clicking also works. |
| Enter | Edit a text setting, or flip or step the selected setting. |
| ← → (`h` `l`), Space | Flip a switch, step through choices, or change the streaming speed. Shift with the arrows changes it by ten. |
| Tab, Shift+Tab | Next or previous section. |
| `r`, `R` | Reset the setting, or every setting, to its default. |
| `u` | Undo the last change. Can be repeated. |
| `p` | Open presets for the current section. |
| `s` | Save. |
| `q`, Esc | Quit. Asks before discarding unsaved changes. |

**Text windows.** Enter on a text setting opens it in the same editor as the chat box. A one-line value opens in a small window that grows if the text wraps. Type `\n` for a line break and `\\` for a backslash. Enter accepts the value. The story string has real lines, so Enter adds a new line and Ctrl+S accepts. With vim modes on, the window opens in NORMAL mode. `:w` or Ctrl+S accepts, `:q` closes an unchanged window, and `:q!` discards changes.

**Editing `formatting.yaml` by hand.** Write `story_string_depth: 3` for numbers, an empty value (`chat_start:`) for no text, and `wrap: no` or `on` for switches. A choice is matched in any case, so `names_behavior: Force` works. If the file is not valid YAML, `/formatting` opens on the defaults and explains why. Saving then keeps the broken file as `formatting.yaml.bad`. *Story string depth* and *Streaming speed* must be whole numbers from 0 to 9999. A story string with an unclosed `{{#if}}`, a stray `{{/if}}` or `{{else}}`, or a condition on a placeholder that was never filled in is kept as you typed it, with a warning.

### Personas

A persona is you in the story: a name and a short description the character sees. Each persona is a YAML file in `~/.config/tarpi/persona/`, named `<id>.yaml`, with the fields `name`, `title`, `description`, `position`, `depth`, `role` and `lorebook`. You can edit these files by hand. The file `persona/active` stores the ID of the persona in use. If no persona exists yet, the list shows a plain `User`, which is written to disk once you edit it.

`/persona` opens a window listing each persona as `Name (Title)`, with a preview of its description. The one in use is marked `(current)`. Choose one with ↑ and ↓, then Enter (or click or tap). Esc closes the window. The change applies from your next message, including in chats open in other terminals.

- `+ new persona` opens a form for the name, title and description. Ctrl+S saves and Esc cancels.
- `e` edits the selected persona.
- `d` deletes it after asking. You cannot delete the persona in use.
- `p` chooses where its description goes in the prompt. The rows are described below.

**Where the description goes**

| Position | Meaning |
| --- | --- |
| In the prompt (`0`, the default) | Included with the card, in the story string. |
| After the character (`1`) | Right after the character description, before the rest of the story string. |
| Top of the Author's Note (`2`) or Bottom of the Author's Note (`3`) | Added above or below the note text, and sent wherever the note goes. |
| In the chat, at a depth (`4`) | Added to the chat history. The Depth row sets how many messages from the end (`0` is after the last message, and the default is `2`). The Role row sets whether it is a `system`, `user` or `assistant` message. |
| Not sent (`9`) | Left out of the prompt. |

### Author's Note

An Author's Note is a short note attached to one chat, such as "Keep the pace slow." or "[Style: terse, present tense]". It is stored in the chat file, and each chat has its own note. A new chat starts with none, and `/newchat` does not carry it over.

`/note` (or `/an`) opens a window with the text and four rows. Ctrl+S saves and Esc cancels. The text works like the card fields, including vim modes and the spell checker. Rows are changed with ← and →, or moved between with ↑ and ↓. Clicking the left or right half of a row steps it back or forward.

| Row | Choices |
| --- | --- |
| Author's note | The text. Macros such as `{{char}}` and `{{user}}` work. Empty means nothing is sent. |
| Position | *In the chat* (the default), *After the card*, or *Before the card*. |
| Depth | Only for *In the chat*. `4` puts the note before the last four messages, `0` puts it after the last message, and the default is `4`. |
| Role | Only for *In the chat*: `system` (the default), `user` or `assistant`. |
| Interval | Sent with every N-th message of yours: `1` (the default) is every reply, `3` is every third, and `0` is never. |

The note's text fills `{{anchorBefore}}` or `{{anchorAfter}}` in the story string. A persona placed at the top or bottom of the note is added on its own line and moves with the note. It is sent even when the note is empty, and even when the Interval skips the note text for a reply.

### System prompts

System prompts are stored in `~/.config/tarpi/system-prompt.jsonl`, one JSON object per line. You can edit this file by hand:

```
{"id":"roleplay-simple","name":"Roleplay - Simple","content":"You are {{char}}. ...","post_history":"","active":true}
```

`id` is a short, file-name-like identifier. `name` is the label in the window, `content` is the prompt, and `post_history` holds the post-history instructions. Only one line can have `"active": true`. The active prompt fills `{{system}}` in the context template. If none is saved or chosen, the system prompt is empty, but the card's own system prompt and post-history instructions still apply. A card's own system prompt replaces the active one. Inside it, `{{original}}` stands for the active prompt.

`/system` opens a list of every system prompt, with the active one marked `(current)`. Choose one with Enter or a click, and Esc closes the window. `+ new system prompt` opens a form for the name, prompt and post-history instructions, and Ctrl+S saves it. A new prompt does not become active until you choose it. `e` edits a prompt, and `d` deletes it after asking. You cannot delete the one in use.

While an RP preset is active, `/system` is turned off, because the preset controls the system prompt. The built-in `none` preset does not turn it off.

### Prompt window

`/prompt` shows what the model will receive for the next reply, built from your current settings, persona, system prompt, card and chat. It shows what fits within *Context size*. Nothing is sent or saved.

The window opens at once with a local preview, which uses keyword lorebook matching and offline word memory. If embeddings are on for lorebooks or vector memory, the semantic matches are added in the background and cached for the current state. Reopening the window without changes is therefore instant, and it includes semantic lore matches. On a summary branch, it shows that branch's prompt.

The window has two pages, shown as tabs. The **pre-prompt** page holds everything before the chat: the system prompt, card, persona and examples. The **post-prompt** page holds the most recent 20 messages and the character cue. Notes, post-history instructions and `/regen` nudges count among the messages. If more than 20 messages fit, the post-prompt begins with a line saying how many earlier messages were sent but are not shown. The title shows the total size in characters, and an estimated token count with a `~`.

| Key or action | What it does |
| --- | --- |
| Up, Down (`k`, `j`), wheel | Scroll one row (the wheel scrolls three). |
| PgUp, PgDn, or Space | Scroll one page. |
| Ctrl+U, Ctrl+D | Half a page up or down. |
| Home, End (`g`, `G`) | Top or bottom. |
| Tab, Right (`l`), Shift+Tab, Left (`h`), `1`, `2` | Switch between the post-prompt and pre-prompt pages. |
| Esc, `q`, Enter, Ctrl+C, click | Close. |

The window is read-only. Long lines wrap, and tabs appear as four spaces. Text in your draft is not part of the prompt.

### RP presets

An RP preset is a SillyTavern Chat Completion preset. It holds ordered prompt blocks and sampler settings. Once you import a preset and activate it, each reply is built from its blocks instead of the story string.

Presets are JSON files in `~/.config/tarpi/presets/`, named `<name>.json`, in SillyTavern's own format. The file `presets/active` records which one is in use. Importing is local only. Files over 4 MiB, or with more than 512 prompt blocks, are refused. Oddities such as unknown fields or mistyped values are kept with defaults and listed on the lint page of the preset's editor.

**Importing and activating.** Use `/import <file>`. The preset takes its name from its JSON `name` field when it has one, else from the file name, and importing the same file again is safe, since identical presets are skipped. `tarpi import-st --overwrite` replaces a server preset with the same name. In `/presets`, choose a preset and press Enter to activate it. With no preset chosen, the classic prompt is used. The first entry, `none`, is tarpi's built-in default. It is built from the classic prompt's pieces as marker blocks, can be edited like any preset, and cannot be deleted. Changes take effect on the next reply. You cannot delete the active preset.

**Editing.** In `/presets`, press `e` on a preset to open its editor, which has four pages.

| Page | Contents |
| --- | --- |
| **preset** | Name, whether samplers apply on activation, and the format strings for the world-info, scenario, personality, new-chat and example prompts, continue prompt, and impersonation prompt. |
| **blocks** | Toggle blocks with Space. Edit a block's text, role, position, depth, injection order and triggers with Enter. Move blocks with Ctrl+↑ and Ctrl+↓. Add with `a`, delete with `d` (asks first; marker blocks cannot be deleted). Filter with `/`. Switch the `prompt_order` group with `[` and `]`. Press `c` to make a per-character copy of the order for the active character. |
| **variables** | Current values. Space flips one. |
| **lint** | Notes about anything tarpi could not fully apply. |

Tab, Shift+Tab, `←` and `→` move between pages. Digits `1` to `4` also switch pages, except where they would type into a field. Esc returns to the form. Esc again leaves the editor, and tarpi asks before discarding changes.

**How a preset builds the prompt.** Blocks run in the preset's `prompt_order`. A per-character order is used for the active character, if one exists. Standard markers are filled from your data. `main` and `jailbreak` come from the preset's own text; the card's system prompt and post-history instructions still override them when `prefer_character_prompt` / `prefer_character_jailbreak` is on and the block does not set `forbid_overrides`. With the built-in `none` preset, empty `main` and `jailbreak` blocks also fall back to your `/system` prompt. `charDescription`, `charPersonality`, `scenario` and `personaDescription` come from the card and persona. `worldInfoBefore` and `worldInfoAfter` come from the lorebooks, wrapped in `wi_format`. `dialogueExamples` comes from the card's example dialogue, and `chatHistory` is the chat itself.

Blocks marked for injection at a depth land in the history at that depth and role. Blocks placed after the history stay after it, before the cue. The `{{macro}}` syntax works as usual, along with preset variables. `{{ .setting_x = 1 }}` sets a variable, `{{if .setting_x}}...{{else}}...{{/if}}` tests it, and `{{setvar::x::v}}`, `{{getvar::x}}` and `{{incvar::x}}` are also available. Variable assignments inside chat history are evaluated too and kept in the chat's variables.

While a preset is active, the story string and `/formatting`'s context template are not used. The instruct template still is, on text backends. With the built-in `none` preset, an empty `main` or `jailbreak` still falls back to `/system`.

**Injection triggers.** A block with no `injection_trigger` is included in every generation. Otherwise it is included only when its list contains the current mode. The modes are `normal`, `continue`, `impersonate`, `swipe`, `regenerate` and `quiet`. `/regen` and `/swipe` are treated as different modes. Unknown names are skipped and noted on the lint page. `/summarize` uses the `quiet` mode, so only blocks with that trigger join a summary request.

**Media.** When `media_inlining` is on (the default in SillyTavern presets), `![alt](src)` and `<img src=...>` references in chat, card and prompt text become picture parts for chat-completion connections. Each connection has an **Image input (vision)** switch under `/api`, which is off by default. Turn it on for a vision-capable model. Text-completion connections and Cohere never inline pictures. Pictures from `data:` URIs need no network. Local file paths are read only from your own chat messages, never from card, lorebook or preset text. Remote http and https pictures are fetched only when the preset's `request_images` is `true`, which is off by default. Private, loopback and link-local addresses are refused. Up to 8 pictures can be sent per request, each up to 5 MB and 16 MB in total. The newest pictures get priority. Other references stay as text with a warning.

**Samplers.** Activating a preset can copy its sampler fields — `temperature`, `top_p`, `top_k`, `min_p`, `typical_p`, `top_a`, `repetition_penalty`, `frequency_penalty`, `presence_penalty`, `seed`, plus its max context/token, stream, reasoning effort, verbosity and logit bias fields where the connection supports them — into the active connection, adjusted to that kind's allowed ranges. The status line reports how many were set, clamped or dropped. Turn this off with **Apply samplers on activation** on the preset's form. Settings with no equivalent on a connection are reported as dropped, never sent silently. Activating a different preset first clears the previous preset's applied sampler values, which fall back to provider defaults rather than restoring earlier values. Changing a sampler by hand in `/api` also ends the preset's ownership of the connection's samplers.

**Continue, empty sends and impersonation.** With a preset, `/continue` uses its `continue_prefill`, `continue_nudge_prompt` and `continue_postfix` settings. An empty send, or `/next` when the last message came from the character, uses `send_if_empty` when it is set. A non-empty `new_chat_prompt` is inserted at the start of the chat history on every request. `/impersonate` uses the preset's impersonation prompt, or a built-in default if there is none.

**Reasoning.** With a preset active, reasoning text is kept apart from the reply. Chat backends' reasoning deltas, and text inside `<think>` tags on text backends, are stored with the message. The **thinking blocks** setting in `/formatting` controls how they show: `hidden`, `collapsed` (the default, shown as a `▸ thinking…` header that you can click to fold), or `expanded` (dimmed above the reply). Reasoning is never sent back as part of the history. Without a preset, `<think>` text remains ordinary reply text.

**Regex scripts.** A preset's `regex_scripts` run locally. Display scripts change only what you see, never the stored chat. For example, `<details>` cards render as dimmed blocks and `<font color>` text is coloured. `promptOnly` scripts change history and lore before they are sent. Every script has limits on pattern size, input size, replacement size and running time, and a script that takes too long is switched off for the session. **Preset display** in `/formatting` switches between `native` (rendered) and `raw` (exactly as written).

**Limits.** Per-character `prompt_order` groups are keyed by the character's numeric ID (SillyTavern's imported ID, or a stable numeric ID tarpi derives from the card file). Groups with a non-numeric `character_id` are kept in the file and noted as ignored on the lint page. Media inlining does not apply to text completion or Cohere. A preset's `function_calling` flag is noted, but tarpi uses its own built-in tools for chat-completion connections (see [Model tools](#model-tools)). Web search stays off.

---

## Lorebooks and memory

Lorebooks and vector memory both put older or related text into the prompt, but they work differently. A lorebook adds notes when certain words appear. Vector memory recalls old messages that resemble what you just wrote.

### Lorebooks

A lorebook is a set of notes added to the prompt when certain words come up in the chat. A card's own lorebook (the `character_book` field in V2 and V3 cards) works the same way as in SillyTavern. Importing the card is all it takes.

Before each reply, tarpi searches the latest messages (the book's scan depth, which is 4 when not set) for each entry's keys, and adds the entries that match to the prompt. The table below covers each feature.

| Feature | How it works |
| --- | --- |
| Keys | An entry activates when one of its keys appears in the scanned messages, ignoring case unless *case sensitive* is on. A `constant` entry is always active. Keys are plain text, or SillyTavern regular expressions written as `/pattern/flags` (flags `i`, `m` and `s`). An invalid pattern is treated as plain text. *Whole words* limits one-word keys to whole-word matches. A comma inside a key, including inside a regex, does not split it. |
| Secondary keys | An entry with secondary keys also looks at them. *Secondary logic* decides how: needs any one (the default), needs all, blocked if any appears, or blocked if all appear. Off ignores secondary keys. |
| Scan depth | The book scans its `scan_depth` most recent messages. An entry can have its own `scanDepth` instead. |
| Probability | With *Use probability* on, the entry activates only if a roll of `probability` percent succeeds, where `0` never and `100` always. The roll happens before inclusion groups are resolved. |
| Timing | `delay` keeps the entry off until the chat has at least that many messages. `sticky` keeps a triggered entry active for that many more messages without its key, and skips the probability roll. `cooldown` blocks it for that many messages after the sticky period ends. The timing is saved per chat, and `/prompt` previews never change it. |
| Inclusion groups | Entries that share a `group` name compete, and only one activates. With *Group override*, the highest insertion order wins. Otherwise *Group weight* gives weighted random choice. *Group scoring* first keeps the members with the most matched keys. |
| Recursion | An activated entry's text is also scanned, so it can trigger other entries. The chain is limited so cycles stop. *Exclude recursion* stops an entry from being triggered by another entry's text. *Prevent recursion* stops its own text from triggering others. *Delay until recursion* activates it only during a recursive pass. |
| Triggers | `triggers` limits an entry to certain generation types: `normal`, `continue`, `impersonate`, `regenerate`, `swipe` or `quiet`. An empty list means any type. |
| Filters | `characterFilter` limits an entry by character name, card tag or persona name, using SillyTavern's One of, Required and Excluded modes. |
| Placement | `before_char` fills `{{wiBefore}}` in the story string, and `after_char` fills `{{wiAfter}}`. A template with neither leaves out lore. An entry set to *at depth* goes into the chat, like the Author's Note, with its depth and role. |
| Matching | Curly quotes count as straight ones, and any run of spaces or line breaks counts as a single space. |
| Order and budget | Entries are added by `insertion_order`, lowest first. With a `token_budget`, the highest orders are tried first and kept while they fit. An entry that does not fit is skipped, and smaller entries after it still get a chance. An entry larger than the whole budget is never used. Books with no budget (0) together share one quarter of the room the prompt has, which keeps lore from pushing the chat out of context. Identical text in the same position is sent only once, even when it comes from two books. |
| Text | Macros such as `{{char}}` and `{{user}}` work inside entries. |

**Editing a card's book.** `/lore` does not change the card. To edit a card's lorebook, change it in SillyTavern or in the card's file. The card is read when the chat opens. To work on it in tarpi, copy it into your own lorebook with `c` in `/lore`.

**Asked on import.** When `/import` adds a card that has a lorebook, a window asks whether to import the book and link it to the character. **Yes** (Enter or `y`) copies the book into your lorebooks and turns it on for that character straight away. **No** (Esc, `n` or `q`) leaves it, and you can copy it later with `c` in `/lore`. The question is not asked if you already have a copy of this card's lorebook. A copy remembers its character, so a book with the same name from another character does not count. A copy or imported book whose name is taken gets the next free number, such as `Lorebook-1`.

While a copy of a character's book is on for that character, the card's own book is left out of the prompt, so entries are not sent twice. A copy does not change when the card's book changes later. `/lore` marks such a copy `(card changed)`. To take the card's latest version, delete the copy with `d` and copy the book again with `c`.

### The /lore manager

`/lore` manages tarpi's own lorebooks. Each book is one file in `~/.config/tarpi/lorebooks/`, in the format of a V2 `character_book` with a small `extensions.tarpi` block that other tools can also read. These books work like a card's book and are used together with the card's book. Changes apply from the next reply. When embeddings are enabled in `/embedding`, the `/lore` header shows `embeddings on`. Keyword keys remain active alongside embeddings.

The manager has three screens: the list of books, a book's settings and entries, and a single entry.

**Book list.** `n` creates a new book. `c` copies a book from one of your characters. Space switches a book on or off, and off means it is never used. `D` duplicates a book, and the copy starts off for every character. `x` exports in V2 format, and `X` exports in SillyTavern format. For a folder, the export creates `<book>.json`, and existing files are never overwritten. `d` deletes a book.

**Book settings.** *On for every chat* turns the book on for all chats. *On for* opens a list of characters with a switch for each. Enter or Space toggles a character, and Esc closes the list. ← and → add or remove the character of the current chat. A character whose card no longer exists stays in the list, labelled "no such card", so you can remove it. *Scan depth* and *Token budget* are also set here.

**Entries.** `n` adds an entry, and Space toggles it on or off. `D` duplicates an entry and `d` deletes it. The basic rows are Title, Keys, Secondary keys, Secondary logic, Always on, Case sensitive, Whole words, Position, Depth and Role (the last two only for entries placed in the chat), Order, and Text. Advanced rows cover per-entry Scan depth, Probability, Sticky, Cooldown, Delay, Inclusion groups, Group override, Group weight, Group scoring, the three recursion options, Triggers, Character filter (as JSON), Ignore budget and Vectorized.

**Keys** are separated by commas. A key that contains a comma is shown and typed in quotes, such as `"Smith, John", dragon`, and a double quote inside a key is written twice. Spaces inside a key are kept.

**Files.** Any `*.json` file in the lorebooks folder is listed, whatever its name. A name that cannot be used, such as one starting with `.` or containing `/`, `\` or `:`, is listed as a problem at the top of the list.

**Changes from another device.** `/lore` works on the file as it is on disk. If another device deleted a book, that book can't be opened or switched on, and saving is refused rather than bringing the book back. If another device changed the book, saving is refused with a message, and you should leave without saving and reopen the book.

**Values.** Rows that show `‹ value ›`, such as Scan depth, Token budget, Position, Depth, Role and Order, change with ← and →. Scan depth and Depth change by 1, Token budget by 100, and Order by 10. Enter on a number lets you type one in. Number fields accept only digits, and Order also accepts a leading `-`.

**Saving.** `s` saves, `u` undoes the last change, and `q` goes back and asks about unsaved changes.

**Spelling.** With `editor.spellcheck: true`, the book's description and each entry's text are checked. Titles and keys are not. Words from the book name, entry titles and keys, character names and persona names count as correct.

Every World Info option that tarpi supports, including `ignoreBudget` and `vectorized`, can be edited in the entry form. They are preserved through saving, import and export. `vectorized` decides whether an entry can be matched by tarpi's embedding connection. tarpi does not read SillyTavern's external vector store. Triggers are checked against the SillyTavern mode names. `characterFilter` takes a JSON object, and an empty value or `off` clears it.

### Embedding setup

`/embedding` (or `/embed`) manages embedding connections. Embeddings let tarpi match by meaning as well as by keywords. The window has two areas. The **Connections** list holds your saved connections, followed by `+ new connection`. Below it, the **Lorebooks** and **Vector memory** groups each choose one connection with a `< >` selector. Wide terminals show the connection list in a column beside the groups. Narrow ones show the connections as a bar above the form.

Changes save immediately to `~/.config/tarpi/embeddings.yaml`, which `serve` and `connect` can share.

| Kind | Setting | Meaning |
| --- | --- | --- |
| **Api** | URL | An OpenAI-compatible base URL, such as `http://127.0.0.1:8081/v1`, which resolves to `/v1/embeddings`. A full `/embeddings` endpoint also works. |
| | API key | Optional. Sent as a bearer token. |
| | Model | The model name sent with each request. |
| **LocalM2v** | Model file | The path to a Model2Vec `.m2v` file that you supply. `~` expands to your home folder. tarpi never downloads models. |
| | Status | Shows `ready · <dims> dims · <size> MiB`, or a clear error about the path or header. |
| **LocalOnnx** | Model file | The path to an ONNX model file or directory containing `onnx/model.onnx` (or another `*.onnx`), plus `tokenizer.json` and optional `config.json` / `1_Pooling/config.json`. `~` expands to your home folder. tarpi never downloads models. |
| | Runtime | `Tract` and/or `ONNX Runtime`, depending on the Cargo features compiled in (`tract`, `onnx`, or both). Default is `Tract` when `tract` is compiled (or when neither feature is set), otherwise `ONNX Runtime`; a feature-gated `onnx` build defaults to `ONNX Runtime`. Tract is pure Rust (CPU and experimental tract-wgpu GPU; Android uses the temporary `tarpi-tract-wgpu` fork). ONNX Runtime uses the official ONNX Runtime library with a mature CPU path and a WebGPU GPU provider on supported desktop targets, and a system-installed ONNX Runtime library on Android/Termux and other dynamic targets. With no runtime feature compiled, LocalOnnx is not offered for new connections and saved LocalOnnx connections report unavailable. |
| | Device | `CPU` (default) or `GPU`. GPU uses WebGPU (Vulkan, Metal or Direct3D 12) through the selected Runtime. A GPU choice requires a compatible device and driver; CPU always works. On Android/Termux, Tract GPU automatically uses Vulkan and needs no extra Termux package when the device's vendor Vulkan driver works; Turnip is optional on Adreno. |
| | Status | Shows `ready · <dims> dims · <size> MiB` from metadata, or a clear error about missing model/tokenizer/config files. |

A LocalM2v or LocalOnnx connection needs no URL, key or model name. Press `e` on a connection to edit it in the **Edit connection** modal. Press `d` to delete one after confirming. The scopes that used a deleted connection move to the first remaining one.

**The `< >` selectors.** Lorebooks and Vector memory each have a selector that cycles through the added connections. When at least one connection exists, the selector also offers `off`. Each cache entry is tied to its connection and model, so changing a selector never mixes up vectors.

**Lorebook settings** (the Lorebooks group)

| Row | Meaning |
| --- | --- |
| *Enabled* | Turns semantic matching on. |
| *Connection* | The connection to use. |
| *Query* | **Latest message** (the default) embeds the latest chat message. **Recent window** embeds the previous scan-depth window. |
| *Prefixes* | Auto-detects the prefixes that known model families expect. You can turn them *Off*, or choose *Custom* and enter the *Query prefix* and *Entry prefix* yourself. |
| *Input type* | Sends the provider's query or document type on OpenRouter, Cohere, Gemini, Voyage and Perplexity. *On* and *Off* force it. Not used for LocalM2v/LocalOnnx. |
| *Min score (%)* | The minimum cosine similarity. `0` disables absolute matching. |
| *Relative margin (%)* | When above 0, accepts entries within this many points of each book's best entry, and ignores *Min score*. |
| *Max extra entries* | The maximum number of entries per book that can be added by meaning alone. |
| *Timeout (ms)* | Caps one request. Not used for LocalM2v/LocalOnnx. |

**Vector memory settings** (the Vector memory group) are *Use embeddings*, which is on by default and selects embedding recall over word matching. Its own *Connection* selector can be the same as Lorebooks or a different one. *Timeout (ms)* is separate from the Lorebooks timeout. The settings for *Results*, *Skip*, *Match*, *Depth*, *Role* and *Template* stay in `/memory`.

**Testing.** Press `t` to test the connection selected in the focused row, using the current chat's latest message and active lorebooks. The report shows vector dimensions, timing, the query, the current threshold, and the top entry scores, with would-be matches marked `*`. A bad key, URL, missing file or unsupported dimension is reported as an error, not silently ignored.

**Keys.** Tab moves focus between the connection list and the rest of the form. Arrows, Home, End and paging stay inside the focused area. Enter toggles switches and cycles choices, and opens an editor for text and numbers. An invalid value stays in its editor with an error note.

**How embedding is used.** When enabled, the non-constant entries of active lorebooks are embedded in batches and cached in memory. Cache keys include the connection, model or file identity, role, prefix and input type, so a replaced `.m2v` file never reuses stale vectors. Query vectors are cached in the same way, so regenerating or swiping the same message avoids another request. Before embedding, an entry has its `{{user}}`, `{{char}}` and `{{persona}}` macros resolved, and its title and keys are placed in front of its text. Entries over 2,000 characters are split into chunks of about 800 characters with about 15% overlap. An entry's score is its best chunk, but the whole entry is added when it fires. Matching entries are added up to *Max extra entries* per book, alongside entries that matched by keyword. The token budget and insertion order still apply.

If the endpoint is offline, times out, is missing a model, or returns bad data, the prompt uses keyword and constant entries only. The status row then shows `embedding failed, using keywords only: ...`. Keyword matching keeps working whether embeddings are on, off, or failing.

### Local embeddings

tarpi has two local embedding backends with no separate service. LocalM2v and the Tract runtime of LocalOnnx are pure Rust and run on x86_64, aarch64, and 32-bit ARMv7 Linux and Termux; Tract GPU also works on Termux through Vulkan (the system driver or Turnip). LocalOnnx can also select ONNX Runtime: desktop builds bundle it, while Android/Termux and other dynamic targets load a system-installed `libonnxruntime.so`. Each model is loaded once and reloaded only when its metadata changes.

#### LocalM2v (Model2Vec `.m2v`)

A LocalM2v connection runs a Model2Vec `.m2v` file. The dimensions supported are 256, 384 and 512. The runtime uses AVX2 and FMA on x86_64, NEON on aarch64, and a portable scalar path on 32-bit ARMv7.

**Converting a model.** You download a Model2Vec model directory yourself. It must contain `model.safetensors` (or `0_StaticEmbedding/model.safetensors`), `tokenizer.json` and, optionally, `config.json`. tarpi never touches the network to convert it.

```
tarpi m2v convert <model-dir> <output.m2v> [--verify] [--split-camel] [--force]
```

- `--verify` reopens the output, checks that the tokenizer produces the expected token IDs, and checks cosine parity against the source vectors.
- `--split-camel` splits camelCase and PascalCase words, which helps code-oriented tokenizers.
- `--force` overwrites an existing output file. Without it, an existing file is never replaced.

Only plain Model2Vec F32 or F16 embedding tensors with a WordPiece tokenizer are supported. The converter rejects other dtypes, extra tensors, other tokenizer types, and a `config.json` that does not match. The source file is memory-mapped and converted row by row, so a 512-dimension model converts with modest RAM. `.m2v` v1 files support a vocabulary of up to 65,535 rows, and each input uses up to 512 tokens.

If you cloned a Hugging Face repository with plain `git clone`, `model.safetensors` may be a tiny Git LFS pointer of about 130 bytes instead of the real weights. The converter detects this and explains how to fix it. Fetch the real file with `git lfs pull`, or with curl. On Termux, for example:

```
curl -L -o blink-8M/model.safetensors https://huggingface.co/minishlab/blink-8M/resolve/main/model.safetensors
```

Then, in `/embedding`, press `n` and choose **LocalM2v**, set **Model file** to the `.m2v` path, and select the connection for Lorebooks and Vector memory. Model files are local to each device and are not synced.

**Recommended models.** Check each model card's licence on the linked page. tarpi does not fetch these models.

| Device | Model | Notes |
| --- | --- | --- |
| Laptop or desktop | [potion-retrieval-32M](https://huggingface.co/minishlab/potion-retrieval-32M) | 512-dimension, high-recall retrieval. About 32 MB as `.m2v`. |
| | [potion-base-32M](https://huggingface.co/minishlab/potion-base-32M) | 512-dimension, general purpose. About 32 MB as `.m2v`. |
| | [blink-code-16M](https://huggingface.co/minishlab/blink-code-16M) | 256-dimension, code and technical text. Pre-packed as `blink-code-16m-256.m2v` (17.9 MB) in [dataDaemon/m2v-models](https://huggingface.co/dataDaemon/m2v-models). |
| | [potion-base-8M](https://huggingface.co/minishlab/potion-base-8M) | 256-dimension, balanced. About 9 MB as `.m2v`. |
| ARM and Termux phones | `blink-8m-256.m2v` from [dataDaemon/m2v-models](https://huggingface.co/dataDaemon/m2v-models) | Pre-packed, 8.6 MB, 256-dimension, about 12 MB of memory. Source model: [minishlab/blink-8M](https://huggingface.co/minishlab/blink-8M). |
| | `blink-code-16m-256.m2v` | Next smallest pre-packed option at 17.9 MB. |

For 512-dimension models, which are about 124 MB as f32 source, convert on a computer and copy the `.m2v` file to the phone.

#### LocalOnnx (ONNX transformer models)

A LocalOnnx connection runs a user-supplied ONNX embedding model through a selectable Runtime. The default **Tract** runtime is pure Rust and cross-compiles to x86_64, aarch64, and ARMv7 like the rest of tarpi. **ONNX Runtime** is also available for a mature CPU path and reliable WebGPU GPU acceleration on supported desktop targets, and loads a system-installed ONNX Runtime library on Android/Termux and other dynamic targets. LocalOnnx is heavier and slower than LocalM2v, but supports full transformer embedding models such as GTE, E5, BGE and MiniLM.

**Model layout.** Point **Model file** at either a model directory or an `.onnx` file. For a directory, tarpi picks the fastest available variant for the selected Runtime/Device: Tract CPU prefers `model.onnx` (f32), then `model_fp16.onnx`, then the quantized variants; Tract GPU prefers `model_fp16.onnx`, then `model.onnx`; ONNX Runtime CPU prefers `model_int8.onnx`, then the other quantized variants, then f32/f16; ONNX Runtime GPU prefers `model_fp16.onnx`, then `model.onnx`, then quantized variants. It searches `onnx/` and the directory itself. An explicit file path is always used as-is, so a memory-constrained device can point directly at a smaller quantized file. It looks for `tokenizer.json`, `config.json`, and `1_Pooling/config.json` beside the model or one directory up (the Hugging Face layout: `model/onnx/model.onnx` with `model/tokenizer.json`).

For example, download the ONNX files from a Hugging Face repository such as `Alibaba-NLP/gte-base-en-v1.5` into `~/models/gte-base-en-v1.5/`, then choose **LocalOnnx** in `/embedding` and set **Model file** to that directory. tarpi reads `tokenizer.json`, pools `last_hidden_state` with the configured pooling mode (CLS, mean, max, mean-sqrt-len, or last token), L2-normalizes the result, and accepts any output dimension; only tokenizer configs accepted by the Hugging Face tokenizer library and ONNX operators supported by the selected runtime can be loaded. A model that outputs a pooled rank-2 embedding directly is also supported.

**Runtime and Device selectors.** LocalOnnx connections have **Runtime** and **Device** rows in the edit modal.

- **Runtime = Tract**: pure Rust. CPU uses tract's multi-threaded CPU matrix kernels (up to 8 threads); GPU uses tract-wgpu (experimental, WebGPU/Vulkan/Metal/Direct3D 12) and may fail or produce non-finite outputs for unsupported model operators; tarpi detects unsafe output and reports it. On Android/Termux, tarpi uses its temporary `tarpi-tract-wgpu` fork (published on crates.io) which builds wgpu Vulkan-only, and automatically puts `$PREFIX/lib` on the loader path once at startup when Termux's own Vulkan loader is installed. Android's system vendor loader needs no extra package. If a Termux loader and the Freedreno/Turnip ICD are installed, tarpi selects that ICD too. A device with a working vendor Vulkan 1.1+ driver needs no extra Termux package; on Adreno, `pkg install vulkan-loader-generic mesa-vulkan-icd-freedreno` provides Turnip. If Vulkan initialization fails, tarpi reports the error and suggests installing the driver; CPU remains available.
- **Runtime = ONNX Runtime**: uses the official ONNX Runtime library. CPU is mature and fast (especially with quantized `int8` models). GPU uses the ONNX Runtime WebGPU provider on supported desktop targets (x86_64 Linux, x86_64 Windows MSVC, Apple Silicon macOS) and is the recommended GPU path there; it is not available on Android/Termux because the packaged ONNX Runtime has no WebGPU provider. On targets that load ONNX Runtime dynamically (Android/Termux, ARMv7), tarpi looks for `libonnxruntime.so` in `$PREFIX/lib`, the `lib` directory beside the executable, the executable's own directory, and then the system loader path, or at `ORT_DYLIB_PATH` when that is set. On Termux, install it with `pkg install onnxruntime`; if loading reports a missing `libpython3.14.so` (the Termux 1.32.0 package links it without declaring `python` as a dependency), run `pkg install python` as well. The GPU choice needs a compatible driver/device and reports a clear error when unavailable.

Inputs are truncated to 512 tokens. The first use or `t` test loads and validates the full ONNX model; the connection status itself only reads the JSON metadata. The reason for the runtime-specific model preference is measured speed: tract's CPU kernels are much faster on f32 than on int8/f16, while ONNX Runtime CPU runs int8 fastest and its WebGPU provider runs f16 fastest. Model files are local to each device and are not synced.

```
gte-base-en-v1.5/
  onnx/model.onnx
  tokenizer.json
  config.json
  1_Pooling/config.json
```

### Vector memory

When a chat gets long, vector memory can find old messages that match what you just said and add them to the prompt. It is off by default. `/memory` opens a window of rows. Change a row with ← and →, or type digits on a number row. Ctrl+S saves, `:wq` saves and closes, and Esc cancels.

| Row | What it does | Default |
| --- | --- | --- |
| Memory | On or off | Off |
| Results | How many old messages come back (0 to 20) | 3 |
| Skip | The most recent messages not searched, because they are usually still in the prompt. The two messages used as the search query are never searched, so 0 and 1 behave as 2. | 12 |
| Match | How alike a message must be to come back, as a percentage. Higher is stricter. | 15 |
| Depth | Where the memories go, counted in messages from the end. `0` is after the last. | 4 |
| Role | Whether the memory note is a `system`, `user` or `assistant` message | system |
| Template | The text added to the prompt. `{{result}}` marks where the recalled messages go, one per line. Macros such as `{{char}}` work. | `[Relevant memories from earlier in this chat: {{result}}]` |

If the template has no `{{result}}`, the messages are added on a new line after it. An empty template uses the default.

**Reading the window.** The header shows the recall mode. `embeddings on` means a complete embedding connection is used. `word matching` means the offline matcher is used, either because it was chosen or as a fallback. `memory off` means the Memory row is off. `embeddings incomplete` means *Use embeddings* is on but its connection is not complete. Saving reports the mode too, for example `vector memory saved (on - embeddings)`.

**How it works.** Before each reply, tarpi compares every message before the most recent *Skip* messages with your latest two messages, plus any text being continued. It adds the best matches, in story order, as one note built from the template. Each memory is cut at 600 characters. Nothing is stored. The chat file is the memory, and `/prompt` shows what was added. Only message text is compared, not who wrote it.

By default, matching uses a hashed bag of words, which works offline with no model and no download. If *Use embeddings* is on and the selected connection is complete, tarpi uses that embedding connection instead, with *Match* as the cosine cutoff. The two methods are never combined. If the connection is off, incomplete or fails, tarpi falls back to word matching. Word matching treats a curly apostrophe as straight, and treats `dragon's` as `dragon`. It matches words, not meaning, so "car" does not find "automobile".

---

## Chats

### Files and saving

Each chat is a `.jsonl` file in `~/.config/tarpi/chats/<Name>/`, in a folder named after the character's file. The first line is a header, and each message follows on its own line. Unknown fields are kept. You can open, copy or back up a chat as plain text.

A message's current text is stored in `mes`. Its swipes are stored in `tarpi_swipes` as differences from `mes`, with a hash of the base text. If you hand-edit `mes`, the hash makes tarpi discard outdated alternatives instead of rebuilding wrong text. Standard SillyTavern `swipes` arrays are still read on load. Swipes belong to each message separately: older replies keep their alternatives and swipe position as new messages are added, so `/undo` back to an older reply shows and cycles the swipes it already had.

Saving refuses to overwrite a file that another terminal has changed since it was loaded, which is recorded in `chat_metadata.integrity`. Reopen tarpi to load the newer version. A chat open on two devices behaves like two terminals sharing one file. Saving the stale copy is refused, and nothing is lost.

### Regeneration and nudges

A nudge is a short direction for the model. `/regen <text>` rewrites the last reply with the nudge, for example `/regen she hesitates, then refuses`. `/swipe <text>` writes a new swipe with a nudge, keeping the old ones. `/next <text>` (or `/n <text>`) asks the character to reply again without adding a message, using the same nudge.

- The nudge is added to that one prompt as the final system message, just before the character's turn. It reads `[Direction for <char>'s next reply: <text>]`. Macros such as `{{user}}` work.
- The nudge is **never saved** to the chat.
- `/regen` replaces the old reply and its swipes. `/swipe` keeps them. A nudged swipe applies only to that swipe.
- A plain `/regen` or Ctrl+R uses no nudge, and neither does a plain `/swipe`.
- While the box holds `/regen`, `/swipe` or `/next` (including `/n`), Ctrl+T cycles between the three commands and keeps the nudge as written.

### Summaries and branches

`/summarize` reads the chat and writes an in-depth summary. The summary covers who is who and how they relate, the events in order, every detail the story might depend on (names, places, objects, injuries, promises, secrets, decisions and feelings), what was said that matters, open plot threads, and the current situation. The original messages are never changed.

The instructions are editable. `/summarize-prompt` (or `/summ-prompt`) opens them in a full-screen editor. The built-in prompt is used until you save your own to `summarize-prompt.yaml`. Typing `:default` in the editor, or saving empty text, restores the built-in prompt. `{{user}}` and `{{char}}` are filled in for each request. The chat text is added after your instructions, so the text to summarize is always sent. On later passes of a long chat, the summary so far and the merge instruction are added too.

A **summary branch** is a separate view of the chat, alongside swipes and greetings. Each `/summarize` adds a new branch. Branch 1 is the original conversation. Branches 2, 3 and so on are summaries, oldest first. A summary branch starts with the summary as its first message, which is about a quarter of the length of the text it summarises and never more than a quarter of the *Context size*. Whatever you write next continues from it. Each branch keeps its own messages, and the model sees only the branch that is showing.

`/summarize` summarises the branch that is showing and adds the result as a new branch at the end, which then becomes the visible one. Nothing is replaced. While the summary is being written, nothing streams into the chat. The status row says `summarizing…`, with `part 2/4` for long chats, and the summary appears once it is complete. **Esc stops it and changes nothing.**

Switch branches with Ctrl+Left and Ctrl+Right, with an empty box. Clicking the left or right half of the `summary branch n/m` counter works too. Plain Left and Right still step through swipes and greetings.

`/deletebranch` (or `/db`) deletes the branch that is showing and displays the one before it, or the one after if you deleted the first. When one branch is left, the chat becomes a normal chat again. The newest `_before-summary` copy is also deleted. This is permanent.

Details:

- The summary uses the active API connection, with its own settings. Reply length is raised when needed, and sampling is made calm, with low temperature and penalties or variety settings neutralised where the connection has them. Your saved connection is not changed. The card, system prompt and persona are not included in the request.
- A chat too large for one request is read in parts. Each request includes the summary so far and the next part. If *Context size* is too small even for that, `/summarize` says so and does nothing.
- Before anything changes, the full chat is saved as `<chat>_before-summary`, or `...2` and `...3` for later copies. This copy is a normal chat file and is not listed by `/chats`. If the copy cannot be saved, nothing changes.
- Branches are stored in the chat file's first message as `tarpi_branch`, so the file stays a normal `.jsonl`.
- Summaries are written by the model, so check the result. Branch 1 and the backup copy still contain everything.
- Chats summarised by older versions, where the summary was stored as a second swipe, behave as normal chats. Run `/summarize` again to create branches.

---

## Model tools

Tool calling lets the model use built-in tools during a reply. It is available only on chat-completion connections: generic chat, OpenAI Chat, Anthropic and Gemini. Text completion and Cohere report an error rather than ignoring tools.

The built-in tools are:

| Tool | What it does |
| --- | --- |
| `roll_dice` | Roll dice in standard notation |
| `random_choice` | Pick one item from a list |
| `tarot_draw` | Draw from a 78-card tarot deck |
| `search_chat` | Search this chat |
| `search_lorebook` | Search the card's lorebook and active `/lore` books, skipping disabled books and entries |
| `character_info` | Read the card's fields |
| `get_time` | Read the current time |
| `ask` | Ask you a question with choices, plus an optional custom answer. It replaces the input box until you answer. |

tarpi runs the calls locally and sends the results back so the model can continue. Dice, choices and tarot draws use the operating system's secure random source. Tool calls and their results are temporary. Only the final prose of the reply is saved and replayed. Tool rows appear in the transcript, and `tools.hide: true` hides them while still running the tools.

Tools are **off by default**. Turn them on for one chat with `/tools on`, or set `tools.enabled: true` in `config.yaml`. `/tools off` and `/tools default` reverse that for a chat. In `ask`, Up and Down choose, and Enter or a click answers. Esc cancels the tool turn without sending a result.

```yaml
tools:
  enabled: false
  max_rounds: 4          # tool-to-model rounds per turn (1 to 16)
  max_result_chars: 8000 # longer results are cut and marked truncated (256 to 100000)
  hide: false            # true hides tool rows in the transcript
```

In `ask`, the model can pass `allow_custom: true` to add a typed custom-answer row. If the model still asks for tools after the last allowed round, tarpi asks once more without tools. If it still asks, the round stops with an error. A backend that rejects tools with a 400 or 422 error shows that error and suggests `/tools off`. The error is not retried silently.

---

## Sync

Sync lets several devices share characters, chats and settings. There are two providers, and you can use both. The **server provider** connects devices to one machine that runs `tarpi serve`. The **Git provider** stores the shared files in a Git repository.

### Choosing a provider

Set the default in `config.yaml`:

```yaml
sync:
  use: server      # server | git (default: server)
  server:
    serve_url: 192.168.1.20:7878
    clean_api_keys: true
    # items: [chat, api, system]    # what this server offers (see What is shared)
  # git:
  #   remote: git@github.com:you/tarpi-data.git
  #   branch: main
  #   path: tarpi
  #   # Synced items are shared by every client in `.item-settings` in the
  #   # repository; set them with `tarpi git-sync --set-items ...`.
  #   clean_api_keys: true
  #   auth: auto                 # auto | ssh | token | helper
  #   # auto accepts any remote; ssh needs user@host:path or ssh://;
  #   # token and helper need an http(s) remote.
  #   interval_secs: 60
```

`tarpi connect` uses the provider named by `sync.use`, and `server` is the default when that is missing. `tarpi connect --use server` or `--use git` changes the provider for one run. `tarpi serve` always uses the server provider. Older flat `sync:` keys are still read.

### Server provider

**Setup.** On the machine that keeps the data, run `tarpi serve`. It prints an address, a port and a **token**, which works like a password, and keeps running. On the other device, add the address under `sync.server.serve_url` in `config.yaml`, then run `tarpi connect <token>` once. The token is remembered after that, so `tarpi connect` is enough.

**Options.**

```
tarpi serve                  # share on the network, port 7878
tarpi serve --local          # only this machine (for example through an SSH tunnel)
tarpi serve -p 9000          # another port
tarpi serve --new-token      # replace the token

tarpi connect <token>        # first time; the token is remembered
tarpi connect                # uses sync.use
tarpi connect --use server   # force the server provider for this run
tarpi connect --use git      # force the Git provider for this run
tarpi connect --local-api    # keep this device's own API connection
tarpi connect --migrate      # one-way: download what the provider offers, then exit
```

`TARPI_TOKEN` can supply the token instead. `serve_url` is `host:port`, and an old-style `http://` prefix is ignored. The port can be left out when it is 7878.

**What is shared.** The serving machine decides what is shared. A device syncs exactly what the server offers and cannot ask for more. Set the list under `sync.server.items` in the server's `config.yaml`. If you leave it out, the server shares `chat`, `api` and `system`.

| Item | Files | Notes |
| --- | --- | --- |
| `chat` | `chats/`, `characters/`, `lorebooks/`, `persona/` | Chats and everything they use, together |
| `api` | `api.yaml` | A device can keep its own with `--local-api`. API keys are cleaned by default. |
| `formatting` | `formatting.yaml` | The device then reads and writes the shared copy |
| `system` | `system-prompt.jsonl`, `vector-memory.yaml`, `embeddings.yaml`, `summarize-prompt.yaml` | System prompts, vector memory, embedding connections, and the summary prompt. Embedding connection entries and Runtime sync; model paths, the CPU/GPU Device choice and local model files stay on each device. |
| `config` | `config.yaml` | The device reads the shared settings once connected. Its own `sync:` block still comes from its own file. |
| `preset` | `presets/*.json` | RP preset files. The active preset is per device and is never shared. |
| `command_hist` | `command_history` | Recent commands and messages (the command history). Off unless listed. |

`dictionary.txt` and the token are never shared. Removing an item from the list stops syncing it, and adding it back resumes syncing. A synced `command_history` is a whole file like any other: if both devices change it, the newer version wins and the older one is kept as a conflict copy.

**How `serve` works.** It does not open the chat screen. It prints the address and token, then answers requests until you press Ctrl+C. It listens on every network interface by default, and `--local` limits it to `127.0.0.1`. The token is created on the first run and stored in `~/.config/tarpi/serve-token`. You can still use tarpi on that machine as normal. For each connected device, `serve` prints a timestamped line when it connects, syncs, opens or switches a chat, adds or updates a file, and disconnects, along with the device's address. Nothing is written to a file or to the screen of the device.

**How `connect` works.** `connect` keeps a copy of the server's data in `~/.config/tarpi/remote/<host>-<port>/`. You choose a character as usual, and the chat screen opens on that copy. The copy is brought up to date before the screen opens, and again when you quit. While you use it, changes on either side sync almost at once. A check every 30 seconds is a backup. The last result is in `sync.log` in that folder.

- A file changed only on the server is downloaded. A file changed only on this device is uploaded. Deletions are passed on. Downloaded files keep the server's modification time, so "latest chat" means the same thing on every device.
- If both sides changed a file, the newer version wins, and the older one is kept beside it as `<file>.conflict-<time>`. A file that one side changed and the other deleted is never deleted.
- A server that suddenly lists no files is not treated as "delete everything". The same applies to a local copy that suddenly lists none, whose files are downloaded again.
- Files that cannot be read, because of a permission error, a file in use elsewhere, or unmounted storage, are left alone for that round on both sides.
- A file changed while it is being downloaded or deleted is left as it is. The next round settles it.
- **Token counts** are requested from the server's backend through `tarpi serve`, so the address in the shared connection does not need to be reachable from this device. An address of `127.0.0.1`, `localhost` or `0.0.0.0` is read as the server's host on the same port. For that to work, llama.cpp must listen on a network address, such as `--host 0.0.0.0`.
- **One connection.** `connect` keeps a single TCP connection to `serve` for the whole session. Sync, token counts, log notes and change notices all use it. Both sides send a small heartbeat when idle. If `serve` stops, the machine goes away, or the network drops, `connect` quits at once. Both machines must run the same tarpi version, and an older `serve` is refused with a message.
- **`--local-api`** keeps `api.yaml` on this device. A phone usually cannot reach the server's `127.0.0.1:8080`, so give it its own connection in `/api`.
- **`--migrate`** is a one-way copy rather than a sync. It downloads everything the server offers into this device's own `~/.config/tarpi/`, then exits. Nothing is uploaded, and nothing here is deleted. If a file already exists locally and differs, the local copy is kept beside it as `<file>.conflict-<time>`. `config.yaml` is migrated last. If `config` is offered, the migrated file replaces this device's own, so you may need to point its `sync:` block back at the server before the next `connect`.
- **Lorebooks** are shared like everything else. A new book's file name ends in six random characters, so two devices creating a book with the same name never write the same file.
- **The same chat open on two devices** behaves like two terminals on one file. Saving the stale version is refused with `save refused ... Reopen tarpi`. Reopen the chat to load the other version.

### Git provider

The Git provider stores the shared files in any Git repository: GitHub, GitLab, Codeberg, a self-hosted Gitea or Forgejo, or a bare repository reached over `file://`, SSH or HTTPS. tarpi keeps a bare cache and uses Git's low-level commands. It fetches the branch, reads the remote file tree, transfers only the files that changed, and makes one commit and push per round. No working tree is checked out.

**Commands.**

```
tarpi git-sync --once       # one two-way sync round (the default)
tarpi git-sync --pull       # one-way: remote changes into local data
tarpi git-sync --push       # one-way: local changes to the remote
tarpi git-sync --status     # provider, branch, path, scope, key cleaning, last commit
tarpi git-sync --migrate    # one-way: download everything the remote offers
tarpi git-sync --set-items chat,api,formatting,system,config,preset,command_hist
                            # save the items every client syncs in .item-settings
```

`git-sync` syncs this device's own `~/.config/tarpi` data, and keeps its cache in `~/.config/tarpi/remote/git/repo.git`.

**What is synced.** The items a Git repository syncs are stored in the repository itself as `.item-settings` (under `path:` when a path is configured), not in each device's `config.yaml`. Set them once with `tarpi git-sync --set-items chat,api,formatting`; every client reads that file and uses the same selection. Valid names are `chat`, `api`, `formatting`, `system`, `config`, `preset`, and `command_hist`. A missing `.item-settings` keeps the legacy default (`chat`, `api`, `system`); an empty file selects nothing. Changing `.item-settings` takes effect on every client's next sync round, without deleting local files that are no longer selected. `--set-items` writes one commit containing `.item-settings` and does not sync files in the same command; run `tarpi git-sync --once` (or let a connected session sync) afterwards.

**Connected sessions.** `tarpi connect --use git` works on a separate copy under `~/.config/tarpi/remote/git-<hash>/`, one for each remote, branch and path. This keeps a plain session and a connected session from sharing chat files. A new copy is seeded from local data only when the repository has no files in scope yet. Otherwise the repository's data wins. Before the chat opens, the copy runs an initial sync. If that fails, `connect --use git` stops. A connected session syncs in the background while the chat runs. The scanner notices saves and starts a round after about 350 ms. A timer, set by `interval_secs` (default 60), runs rounds as a safety net. Setting it to `0` turns off only the timer. Quitting does **not** run a final round. Anything not yet synced goes out at the next session, so quitting never waits on the network. Every Git command has a time limit: 30 seconds for network operations and 60 seconds for local ones.

**Plain sessions.** Plain `tarpi` never starts Git sync. It runs no round at startup, none in the background, and none on quit, and it uses this device's own data. Clearing a chat in a plain session therefore cannot delete it from the repository. `tarpi -l` does not sync either. Explicit `tarpi git-sync` commands always sync.

**Only changed data moves.** tarpi caches each local file's size, modification time and hash, and the last remote tree. A round with no changes makes no commit and transfers nothing. Changing one file uploads one file in one commit. A `path:` setting leaves the rest of the repository alone, and a missing branch is created on the first push.

**Conflicts** follow the same file-level rules as the server provider. There is no merge inside a file. If only one side changed a file, that version wins. If both changed it, or both created it, the newer one wins by modification time, and a tie goes to the remote. The losing version is kept locally as `<file>.conflict-<time>` and is never committed. A modified file beats a deleted one, and an unchanged deletion is passed on. A rejected push is fetched again, replanned and retried a limited number of times. tarpi never force-pushes. Authentication and protected-branch errors fail at once.

**Shared `config.yaml`.** Syncing the `config` item never overwrites a device's `sync:` block. Git stores the shared config without that block and merges it back in when pulling.

**Key cleaning and local embedding fields.** `clean_api_keys` is on by default for both providers. Synced `api.yaml` and `embeddings.yaml` files keep their connections, addresses, models, Runtime and settings, but every `api_key` field is blank. Each device keeps its own keys locally. `embeddings.yaml` never stores `model_path` or `onnx_device` in the synced copy: each device keeps its own model path and CPU/GPU choice locally, and pulling merges them back for matching connections. Setting `clean_api_keys: false` syncs raw API keys, which is risky; it does not sync embedding model paths or device choices. `--status` reports `api keys: NOT cleaned` when raw keys are shared. For the server provider, the serving machine's setting governs and is announced to connecting devices. For Git, each device's own setting applies.

#### Getting a Git token

For an HTTPS remote (`https://...`), create a token in the hosting service's settings. Give it write access to the data repository, and copy it when it is shown, since most services show it only once.

| Host | Where to create it | Permissions |
| --- | --- | --- |
| GitHub or GitHub Enterprise | Settings, Developer settings, Personal access tokens. Choose Fine-grained (or Tokens classic). | Fine-grained: select the repository and grant **Contents: Read and write**. Classic: `repo` for a private repository, or `public_repo` for a public one. |
| GitLab or self-managed GitLab | Preferences, Access Tokens, Add new token. Or a project or group token with a role that can push. | `write_repository`, and optionally `read_repository`. |
| Codeberg, Gitea or Forgejo | Settings, Applications or Access Tokens | Repository write access, such as `write:repository`. |
| Self-hosted Git over HTTP | Your server's user or token settings | Push and fetch access to the repository. |

Then set the HTTPS URL and `auth: token`:

```yaml
sync:
  git:
    remote: https://github.com/you/tarpi-data.git
    auth: token
    # token_env: TARPI_GIT_TOKEN   # the default; change it to read another variable
```

Export the token in the environment where tarpi runs, not in `config.yaml`:

```bash
export TARPI_GIT_TOKEN=your_token_here
tarpi git-sync --once                  # check that authentication works
```

If tarpi runs from a terminal, put the export in your shell profile. If a service or launcher starts it, set the variable there. The token reaches only the Git process, through a private helper. It is never written to the config, the repository or the command line. The helper sends `TARPI_GIT_USERNAME` if set, which defaults to `x-access-token`. On GitLab, `export TARPI_GIT_USERNAME=oauth2` is the usual HTTPS username. With `auth: token`, credential helpers configured in Git (such as `credential.helper=store`, a credential cache, or a credential manager) are ignored, so stored credentials cannot override the token.

**Using SSH instead.** Create a key with `ssh-keygen -t ed25519`, and add the `.pub` file to the host's SSH keys page. Then use an SSH remote, such as `git@github.com:you/tarpi-data.git`, with `auth: auto` or `auth: ssh`. `auth: ssh` never prompts for a password or passphrase, so use a key without a passphrase or one loaded in ssh-agent.

`auth: token` and `auth: helper` require an `http(s)://` remote. `auth: ssh` requires an SSH remote (`user@host:path` or `ssh://...`). `auth: auto` accepts any remote. A mismatch is refused in `/config` and when Git sync starts.

#### Automatic sync flow

Setting `sync.git.remote` turns Git sync on. `sync.use: git` only chooses Git as the provider for `tarpi connect`. When sync is set up, the flow is:

1. **At startup.** `tarpi connect --use git` prepares the copy and runs its first round before the chat opens. A failed first round stops the command. The round reads `.item-settings` from the repository to decide what to sync; if the repository has no files yet in that scope, the copy is seeded from local data. Otherwise the repository is pulled. A connected chat keeps its copy if a round fails, and it retries in the background. A configuration error, such as a missing token variable, is printed and auto-sync stays off until it is fixed. If both providers are configured and `connect` uses the server, the Git provider also runs for that session.
2. **While chatting.** Local saves trigger rounds, and a timer runs them periodically. Each round checks `.item-settings` when the remote head changes, compares files with the saved state, uploads only what changed, and commits and pushes only when something was uploaded. When both providers are configured, a shared lock makes them take turns, so their changes converge instead of racing.
3. **Manual control.** `tarpi git-sync --once` runs the same two-way round and exits. The `--pull`, `--push`, `--status`, `--migrate` and `--set-items` options are optional extras, not a required part of the flow.

### Security

- `serve_trust_all` (in `sync:`, default `false`) decides whether a token is needed. With `false`, `serve` creates a token and requires it, and `connect` asks for it. With `true`, **anyone who can reach the port gets in without a token**. Only use that on a network you fully trust. `connect` needs no setting, because it asks the server.
- `sync.server.encrypted` (default `true`; legacy flat `sync: encrypted` is also read) encrypts the whole link. Each connection gets fresh keys, so nobody on the network can read chats, characters, settings, or API keys when `clean_api_keys` is off. Altered, dropped or repeated messages end the link. The token is not sent over the wire. Each side proves it knows the token, bound to that connection's keys. **Set `encrypted` to the same value on both devices.** If they differ, nothing connects. `connect` prints `encryption settings do not match` with both values, and `serve` logs `refused: encryption mismatch`. `serve` reads the setting at startup, so restart it after changing it. Versions of tarpi from before this setting cannot connect to an encrypted server, so update both sides.
- With `encrypted: false`, the connection is plain TCP. Use it only on a network you trust. Otherwise run `serve --local` and reach it through an SSH tunnel, such as `ssh -L 7878:127.0.0.1:7878 server`. Then set `serve_url: 127.0.0.1:7878`.
- Anyone with the token can read and change every shared file. API keys are cleaned by default. Setting `clean_api_keys: false` shares raw keys, including over the server link or in a Git repository.
- `--new-token` locks out every device until each one gets the new token.
- If another device cannot reach the port, check the serving machine's firewall.

---

## Placeholders and macros

- `{{user}}`, `{{char}}`, and the older `<USER>`, `<BOT>`, `<CHAR>` and `<GROUP>` are replaced in greetings when a chat is created, and in every message shown on screen.
- When you send a message, these macros are filled in: `{{roll:1d6}}`, `{{random::a::b}}`, `{{time}}`, `{{date}}`, `{{time_UTC+2}}`, `{{newline}}`, `{{trim}}` and `{{//comment}}`. Unknown macros are left as typed.
- Messages you send or edit, and replies, are trimmed. There are no spaces or blank lines at the start or end, and no trailing spaces on lines.

---

## Appearance

### Prose colours

tarpi uses your terminal's own colours, so it looks right on light and dark backgrounds. At startup, it asks the terminal for its foreground and background colours and its palette. Each style below comes from the theme.

- Plain text uses the terminal's default colour.
- `*narration*` is bold and a neutral grey, between the theme's foreground and background brightness.
- `"speech"` uses the theme's yellow. Speech inside narration is in the plain speech colour.
- Narration inside speech, as in `"well *sigh* ok"`, is bold and a lighter shade of the speech colour.
- `` `code` `` hides its backticks and sits on a background slightly lighter than the terminal's (slightly darker on a light theme). Inside it, `*`, `**` and quotes are shown literally. Use more backticks around text that contains a backtick.
- `{{char}}`, `{{user}}` and other macros get the theme's primary colour, in bold, adjusted to stay readable.

The chat box and the other text editors use the same colours while keeping the markup characters visible, so `*narration*`, `"speech"`, `` `code` `` and `{{macros}}` are easy to spot before sending or saving.

If a terminal does not answer the colour request, tarpi waits at most 300 ms, once, and then uses `COLORFGBG` or xterm-like defaults.

### Small screens and phones

tarpi fits terminals as small as about 10 columns by 6 rows. Below that, it shows `too small`.

- **Under 100 columns:** the top bar shows only the connection dot instead of the backend name. Below **60 columns**, `Save` and `Stop` replace the wider button labels, `Card` replaces `Card save`, and the status row hides the message and token counters. When space runs out the top bar also drops the dot, leaving the chat path.
- **Input box height:** while editing a long message the box grows, but never so tall that fewer than two message rows remain.
- **Windows** such as help, `/char`, `/chars`, `/chats`, the persona window and `/char-img` fill the space between the top bar and the input box, with a one-cell margin around them. On a small terminal they fill that whole area and help lines wrap. Only below 12 columns or 8 rows do they take the whole screen.
- `/chars`, `/chats` and the persona window take the full width on small screens. Long lines are cut with `…`, and narrow terminals show `msgs`.

**Phones (Termux).** tarpi detects Android.

- **Tap a message** to edit it, the same as clicking on desktop.
- **Tap the `‹2/3›` counter** in the last reply's header to change swipes. Tapping the left half goes to the previous swipe, and the right half goes to the next one. Earlier replies keep their swipes saved but hide the counter and button until they become the last reply again (for example after `/undo`).
- **Tap a text input** — the chat box, a text window, `/config`, `/summarize-prompt`, the `/search` or `/help` query line, the model picker filter, a card/form field or an `ask` answer — to open the keyboard. tarpi turns mouse reporting off for that moment, then back on. If the keyboard does not appear on the first tap, tap again.
- Enter sends. For a new line, use Termux's extra-keys row: ALT then Enter, or CTRL then J. ESC on that row leaves INSERT mode, and so does typing the NORMAL-mode keys quickly.
- Set `mouse.open_keyboard_on_tap: false` to stop tarpi turning off mouse reporting when you tap a text input.

---

## Configuration

### config.yaml

Settings live in `~/.config/tarpi/config.yaml`. Edit them with `/config`, or open the file in any editor. The first run creates the file with every option written and commented out. A `config.toml` with the same keys is still read when there is no `config.yaml`. Every setting is optional.

Ctrl+S (or `:w`) checks the YAML, saves it and applies it at once. A YAML error is reported and nothing is written. Unknown keys are refused, at any level. A typo such as `editor.vim.enable` is reported with a suggestion for the correct key. `chars_per_token` must be a positive number. Settings under `sync:` are read when `serve`, `connect` or `git-sync` starts.

The main settings are:

| Setting | Default | What it does |
| --- | --- | --- |
| `chars_per_token` | `3.2` | Characters per token used to estimate prompt size and fit history when there is no exact count |
| `command_menu` | `true` | Show the `/` command menu above the box. `false` turns it off. Enter then runs what you typed, and command history still works. |
| `sync` | see [Sync](#sync) | `use`, `server` and `git` settings |
| `mouse.open_keyboard_on_tap` | `true` | On a phone, tapping a text input opens the keyboard |
| `mouse.tap_to_move_cursor` | `true` | Tapping or clicking the box moves the cursor |
| `editor.autopair` | `true` | Closes quotes, asterisks, backticks and brackets as you type. Typing a closer steps over it. Pasted text is never changed. |
| `editor.spellcheck` | `false` | Offline spell checking in the chat box and the other text windows. Misspelled words are underlined in red. Extra words go in `~/.config/tarpi/dictionary.txt`, one per line. Character and persona names are always accepted. Tab on a marked word offers up to six suggestions. |
| `editor.relative_line_numbers` | `false` | Gutter numbers count from the cursor line. Multi-line text windows only. |
| `editor.wrap` | `true` | Wrap long lines in text windows. `false` scrolls sideways instead. The chat box always wraps. |
| `editor.scroll_off` | `0` | Lines kept above and below the cursor when scrolling follows it |
| `editor.side_scroll_off` | `0` | Columns kept left and right of the cursor when scrolling sideways |
| `editor.vim.enabled` | `true` | Vim-style INSERT, NORMAL and VISUAL modes. `false` gives plain text editing. |
| `editor.vim.normal_mode_keys` | `qq` | Keys typed quickly in INSERT mode to enter NORMAL mode. Any sequence of 2 or more characters works, such as `jk`. |
| `editor.vim.leader` | `space` | The leader key for mappings. One character, or the word `space`. |
| `msg_seperator.enabled` | `true` | Draws a faint line under each message. Also accepted as `msg_separator`. |
| `msg_seperator.char` | `╌` | The character used for that line. Exactly one character, in quotes. |
| `tools` | see [Model tools](#model-tools) | `enabled`, `max_rounds`, `max_result_chars`, `hide` |
| `keybinds` | see [Keybinds](#keybinds) | Remaps chat shortcuts |

**Command history** always works, whatever `command_menu` is set to. Changes to `msg_seperator` apply to the open chat at once, but the file itself is never rewritten. To add that section, edit the file by hand.

### Keybinds

Each action can take one key, such as `send: ctrl+enter`, or a list, such as `edit_last: [ctrl+p, alt+p]`. `none` disables an action. Any action you leave out keeps its default. Chords are case-insensitive. Valid key names are `ctrl`, `alt` and `shift` combined with `enter`, `esc`, `tab`, `backtab`, the arrow keys, `home`, `end`, `pgup`, `pgdn`, `backspace`, `delete`, `insert`, `f1` through `f24`, `space`, `plus`, or any single character. Action names are case-insensitive, and `-` can be used in place of `_`. If two actions that can fire together share a key, saving is refused and the conflict is named. `?` or F1 shows the keys currently in use.

Some keys are resolved by context. For example, `send` also accepts a highlighted menu entry, and `stop` also closes a menu. The same actions drive the help and search windows.

| Action | Default | What it does |
| --- | --- | --- |
| `send` | `enter` | Send, save an edit, or accept the highlighted menu entry |
| `newline` | `shift+enter` | Insert a new line in the input box |
| `stop` | `esc` | Stop generating, cancel an edit, leave VISUAL mode, or close a menu, help or search |
| `quit_or_clear` | `ctrl+c` | Clear a non-empty box or command line. Quit when empty. |
| `delete_or_quit` | `ctrl+d` | Delete at the cursor. Quit when the box is empty. |
| `continue` | `ctrl+k` | Continue the last reply |
| `regenerate` | `ctrl+r` | Regenerate the last reply |
| `cycle_reply_mode` | `ctrl+t` | Cycle `/regen`, `/swipe` and `/next` in the input box, keeping the nudge |
| `edit_last` | `ctrl+p` | Edit the character's last reply |
| `edit_user` | `ctrl+o` | Edit your last message |
| `save_card` | `ctrl+s` | Save an edited greeting to the card |
| `help` | `f1` | Open the help reference |
| `swipe_prev`, `swipe_next` | `left`, `right` | Previous or next swipe or greeting, with an empty box |
| `branch_prev`, `branch_next` | `ctrl+left`, `ctrl+right` | Previous or next summary branch, with an empty box |
| `page_up`, `page_down` | `pageup`, `pagedown` | Scroll the chat |
| `history_prev`, `history_next` | `up`, `down` | Walk through message and command history in the input box |
| `complete` | `tab` | Open or advance command completion or spelling suggestions |
| `menu_next`, `menu_prev` | `down`, `up` and `backtab` | Next or previous menu or suggestion entry |
| `line_start`, `line_end` | `home` and `ctrl+a`, `end` and `ctrl+e` | Start or end of the line |
| `word_left`, `word_right` | `alt+left`, `alt+right` | Move one word |
| `cursor_left`, `cursor_right` | `left`, `right` | Move the cursor |
| `cursor_up`, `cursor_down` | `up`, `down` | Move the cursor in a multi-line draft or in NORMAL and VISUAL mode |
| `backspace`, `delete` | `backspace`, `delete` | Delete before or at the cursor |
| `clear_line` | `ctrl+u` | Clear the draft or command line |
| `delete_word` | `ctrl+w` | Delete the word before the cursor |
| `half_page_up`, `half_page_down` | `ctrl+u`, `ctrl+d` | Move half a box up or down in NORMAL and VISUAL mode |

### Data files

Everything tarpi uses is kept in `~/.config/tarpi/`. Copy the folder to back it up.

| File or folder | What it holds |
| --- | --- |
| `config.yaml` | Settings. Edit with `/config`. |
| `api.yaml` | Model connections. Edit with `/api`. |
| `formatting.yaml` | Context and instruct templates. Edit with `/formatting`. Local unless the `formatting` sync item is enabled. |
| `system-prompt.jsonl` | System prompts, one per line. Edit with `/system`. |
| `persona/` | Personas, one YAML file each, plus `active`. Edit with `/persona`. |
| `characters/` | `Name.png` or `Name.json` card files |
| `lorebooks/` | Lorebooks, one JSON file each. Edit with `/lore`. |
| `embeddings.yaml` | Embedding connections. Edit with `/embedding`. |
| `vector-memory.yaml` | Vector memory settings. Edit with `/memory`. Deleting it turns memory off and restores the defaults. |
| `summarize-prompt.yaml` | The instructions `/summarize` sends. Deleting it restores the default. |
| `global-variables.json` | Values of global preset variables (`$name`), kept across chats. |
| `presets/` | RP presets as JSON, plus `active`. Edit with `/presets`. |
| `chats/<Name>/*.jsonl` | One folder per character, with its chats |
| `command_history` | Recent commands and messages. Delete it to clear the history. Shared only when `sync.server.items` or the repository `.item-settings` includes `command_hist`. |
| `dictionary.txt` | Extra words for the spell checker |
| `serve-token` | The token for `tarpi serve`. Not shared. |
| `remote/` | Local copies made by `connect`, with their own `sync.log` |

---

## Limitations

- **Backends.** The generic kinds speak OpenAI-compatible `/v1/completions` or `/v1/chat/completions`; the 54-profile catalog adds native Anthropic Messages, Gemini and Cohere protocols and many OpenAI-compatible hosted and local profiles (including llama.cpp, Ollama, OpenRouter and LM Studio). On a chat-completion connection, *Instruct mode* does not apply, because the server applies the model's chat template. The context template still does. Besides the chosen backend and provider endpoints (models, tests, counts), tarpi contacts only an embedding endpoint you configure, `tarpi serve` or a Git remote for sync, a SillyTavern server for `import-st`, links you give to `/import`, and remote image URLs when the active preset enables `request_images`.
- **Group chats** are not supported.
- **Sync** copies whole files and does not merge inside a chat. The link is encrypted by default, but without a token a server cannot be told apart from an impostor. An open chat is not reloaded when another device changes it.
- **Lorebooks** support the World Info features described in [Lorebooks](#lorebooks). Semantic matching needs an embedding connection, and without one, keyword matching still works.
- **Model tools** work only on chat-completion connections. The tools list is in [Model tools](#model-tools).
- **RP presets** use a numeric per-character `prompt_order` group when one exists for the character (SillyTavern's ID or tarpi's stable native ID), and the global order otherwise. Media inlining works for local and data pictures by default, and for remote pictures when `request_images` is on, on chat-completion connections only.
- **Token counts** that trim history are estimates based on `chars_per_token`. The status row is exact once the connection's tokenizer or `usage` has answered. Profiles without a count route (for example OpenRouter and Ollama) rely on the `usage` reported with each reply.
- **Unfinished markup** is closed while streaming. An open `*narration`, `**bold` or `"speech` is shown with its closing marker added, and the model's own closing marker replaces it. Nothing is added for a lone `*` (in `2 * 3`, for example), a bullet, or an asterisk inside a word. A `*` with no partner is a plain asterisk.
- **Markdown** is minimal. `*narration*` is bold grey, `**bold**` is bold, `"quoted speech"` is yellow, and `` `code` `` has a slightly lighter background. Images (`![alt](src)` and `<img>`) render as pictures where the terminal allows, or as half-block characters. Styles end at a blank line.
- **Mouse capture** is on, for the Send button, click-to-edit and folding thinking blocks. Dragging in a text editor selects text. Hold Shift to use the terminal's own selection in the transcript.

---

## Building and how it works

### Building

The installer downloads a release binary for Linux on x86_64, aarch64 or armv7, or for Termux. It installs to `~/.local/bin`, or to `$PREFIX/bin` on Termux. Where no binary exists, it builds from source. Options go after `sh -s --`: `--method binary|source|aur`, `--variant default|tract|onnx|tract-onnx` (default is the no-LocalOnnx build), `--version vX.Y.Z`, and `--prefix DIR`.

On Arch Linux, use `yay -S tarpi-bin` for the prebuilt default package or `yay -S tarpi` to build the default from source. The LocalOnnx variants are `tarpi-bin-tract`, `tarpi-bin-onnx`, `tarpi-bin-tract-onnx`, plus the source packages `tarpi-tract`, `tarpi-onnx` and `tarpi-tract-onnx`; all conflict with each other.

To build by hand, install a Rust toolchain from [rustup.rs](https://rustup.rs). The first build takes a few minutes. Cargo features select the LocalOnnx runtimes: `tract`, `onnx`, or both (`--features tract,onnx`). The default build has no runtime features, compiles neither backend, and hides LocalOnnx from the new-connection kind picker.

```
cargo build --release
cp target/release/tarpi ~/.local/bin/
```

### How it works

tarpi builds the prompt itself and sends it directly to your model. Nothing goes through any other server.

Everything tarpi uses is kept in its own folders: cards in `characters/`, personas in `persona/`, system prompts in `system-prompt.jsonl`, RP presets in `presets/`, formatting in `formatting.yaml`, connections in `api.yaml`, and chats in `chats/`. Before every reply, tarpi re-reads those files. That is why a change to a template, persona, system prompt or sampler applies to the next message.

The steps for each reply are as follows. Settings are loaded into memory from those files, and no server is asked. The card and chat are read from, and saved to, tarpi's own folders. The context template, instruct template, example dialogue and stop strings are rendered. For a chat-completion connection, the same content is sent as chat messages. The request, with the connection's samplers, goes to the backend. The reply streams onto the screen, and the chat is saved back to its `.jsonl` file.

Saves are serialised per file, and tarpi never silently overwrites a file that changed underneath it, whether from a hand edit or another terminal. Background work runs on a single async runtime with bounded lanes. `tools/async_audit.py` checks that production code uses only the approved blocking calls.

---

## Development

- `cargo test --locked` runs the tests. CI runs the tests and `cargo build --release --locked` for the default, `tract`, `onnx` and `tract,onnx` feature sets on Linux; on Windows it builds all four feature sets and runs the default tests.
- `tools/live-harness/` drives the real binary in a pseudo-terminal against mock backends. It checks the emulated screen, the requests sent, and the files written. See its [README](../tools/live-harness/README.md).
- `docs/LIVE_PROBES.md` describes the optional real-network probes for each provider profile, which are skipped unless credentials are set.
- `release.sh` bumps the version, tags the release, waits for the release workflow, and updates the AUR packages.
- `dict/` holds the spell-checker word list, generated by `tools/gen_dict.py`. `tools/async_audit.py` checks production code against the approved list of blocking calls.
