# tarpi reference

The full manual. For install and a quick start, see the [README](../README.md).

## Contents

- [Command line and commands](#command-line-and-commands)
  - [Starting tarpi](#starting-tarpi) · [Choosing a character](#choosing-a-character) · [Chat commands](#chat-commands)
  - [Command menu](#command-menu) · [Path menu](#path-menu) · [Command history](#command-history)
- [Keys](#keys)
  - [Everyday keys](#everyday-keys) · [Vim modes](#vim-modes) · [Find and replace](#find-and-replace)
- [API connections (`/api`)](#api-connections-api)
  - [Provider catalog](#provider-catalog) · [Generic text completion](#generic-text-completion-connections) · [Generic chat completion](#generic-chat-completion-connections) · [OpenRouter Chat](#openrouter-chat-completions) · [Ollama compatibility](#ollama-openai-compatibility)
- [Formatting](#formatting) · [Personas](#personas) · [Prompt window](#prompt-window) · [Author's Note](#authors-note) · [System prompts](#system-prompts) · [RP presets](#rp-presets)
- [Characters](#characters)
  - [Character window](#character-window) · [Greetings and card save](#greetings-and-card-save) · [Importing](#importing-characters) · [Deleting](#deleting-characters) · [Copying from SillyTavern](#copying-from-sillytavern)
- [Lorebooks](#lorebooks) · [Embedding setup](#embedding-setup) · [Vector memory](#vector-memory)
- [Chats](#chats) · [Regeneration and nudges](#regeneration-and-nudges) · [Summarizing a long chat](#summarizing-a-long-chat)
- [Sharing between devices](#sharing-between-devices)
- [Placeholders and macros](#placeholders-and-macros) · [Prose colours](#prose-colours) · [Small screens and phones](#small-screens-and-phones)
- [Configuration](#configuration) · [Limitations](#limitations) · [Build](#build) · [How it works](#how-it-works)

## Words used here

| word | meaning |
| --- | --- |
| **character / card** | The file describing who you talk to (name, personality, first message). Usually a `.png` or `.json` from a site like chub.ai. |
| **backend** | The program running the AI model (llama.cpp, Ollama, ...). tarpi talks to it. |
| **persona** | Who *you* are in the chat (name and a short description). |
| **swipe** | A different version of the same reply. Flip with Left / Right. |
| **prompt** | All the text tarpi sends to the model for one reply. |
| **lorebook** | Notes added to the prompt only when certain words come up in the chat. |
| **token** | A piece of text, roughly 3–4 characters. Models measure length in tokens. |
| **context size** | How many tokens the model can read at once. |
| **window** | A box that opens over the chat (like `/chars` or `/api`). Esc closes it. |

---

## Command line and commands

Everything it needs is its own, kept in `~/.config/tarpi/`: characters, personas, system prompts, formatting, API connections and chats. The only outside thing is your model backend.

### Starting tarpi

```
tarpi                  # open the character window, pick one, then chat
tarpi tarpi            # continue the latest chat with Tarpi
tarpi tarpi 3          # open Tarpi's chat number 3 (or by name: Tarpi03)
tarpi tarpi -n         # start a new chat (Tarpi01, Tarpi02, ...)
tarpi -l               # list characters
tarpi tarpi -l         # list Tarpi's chats
tarpi import-st <url>  # copy characters, personas, prompts and presets from SillyTavern
tarpi serve            # share your data with other devices (short: s)
tarpi connect [token]  # sync with the provider selected by `sync: use:` (server or git)
tarpi git-sync         # sync local data with the Git repository under `sync.git:`
```

That is the whole command line: `[character] [chat]`, `-n` (new chat) and `-l` (list), plus `import-st`, `serve`, `connect` and `git-sync`.

- `s` and `c` are short for `serve` and `connect`, so a character named `s` or `c` can't be given by name on the command line.
- Character names match the card name or file name, ignoring case; a unique part is enough.
- Chats are numbered per character (`Tarpi01`, `Tarpi02`, ...). Give a number, an exact name, or a unique part of a name.
- Characters are added and deleted inside tarpi: `/import`, and `d` in `/chars`.

### Choosing a character

`tarpi` with no character name opens the chat screen with a `choose a character` window over an empty screen.

- ↑/↓ then Enter (or click / tap) picks one and opens its latest chat. `d` deletes one (asks `y`).
- Esc, or a click outside the window, quits. Nothing is opened or saved until a character is chosen.
- While only the default `Tarpi` exists, a yellow guide at the bottom says to press Enter on it and type `/import` in the chat.

With no characters at all, tarpi writes a default card, `Tarpi` (`characters/Tarpi.json`: an unhinged, funny, blunt assistant who is secretly helpful), so the window is never empty. It is only made when the characters folder is empty. `tarpi -l` does not make it.

### Chat commands

Type these in the message box. Type `/` to open a menu of them.

| Command | What it does |
| --- | --- |
| `/chats` | Open a window with this character's chats. Pick one, choose `+ new chat`, or press `d` to delete one (asks `y`). `_before-summary` copies are not listed. The open chat can't be deleted here (use `/newchat`), except when it is the last one: then tarpi goes back to the `choose a character` window. |
| `/chars` | Every character (★ = favourite). Pick one to switch, `d` deletes one with all its chats (asks `y`; only `y` says yes). |
| `/char` | Open this character's card to read and edit (see [Character window](#character-window)). |
| `/char-img` | Show the card's picture. Full resolution under Kitty graphics, iTerm2 images or Sixel (kitty, WezTerm, Ghostty, iTerm2, foot, Windows Terminal, mlterm); half-block cells elsewhere, including Termux and tmux. Force a mode with `TARPI_IMAGE=blocks\|kitty\|iterm\|sixel`. Inline chat images use the same protocols. Any key or click closes it. |
| `/import <thing>` | Add one thing: a character card (`.png` / `.json` file, a chub.ai or pygmalion.chat link, a direct link, or JSON text), a standalone lorebook, or an RP preset. The kind is detected from the content. |
| `/persona` | Choose who you are in the chat. `+ new persona` creates one, `e` edits, `p` sets where its description goes, `d` deletes (see [Personas](#personas)). |
| `/image <path-or-url> [description]` (alias `/attach`) | Put an image attachment (`![description](path-or-url)`) in the draft; sending it inlines the picture for vision models when the active preset allows media inlining and the connection's vision toggle is on. Pasting a single image path, image URL or `data:image` URI does the same. |
| `/system` | Choose the system prompt. `+ new system prompt`, `e` edits, `d` deletes. **Off while a file preset is active** (see [System prompts](#system-prompts)). |
| `/presets` | Choose an RP preset (SillyTavern Chat-Completion preset): Enter activates, `e` edits (form / blocks / variables / lint), `d` deletes (see [RP presets](#rp-presets)). |
| `/impersonate` | Ask the model to write your next message, streaming into the input box (uses the active preset's impersonation prompt or a built-in default). Typing is disabled while it runs. Esc stops it, keeping what arrived. |
| `/prompt` | Show the exact prompt the next reply will use (see [Prompt window](#prompt-window)). |
| `/note` or `/an` | Edit this chat's Author's Note (see [Author's Note](#authors-note)). |
| `/tools [on\|off\|default]` | Turn the built-in model tools on or off **for this chat** (stored in the chat metadata, overriding `tools.enabled`); no argument toggles, `default` clears the override. |
| `/memory` | Vector memory settings (see [Vector memory](#vector-memory)). |
| `/lore` | Lorebook manager (see [Lorebooks](#lorebooks)). |
| `/embedding` or `/embed` | HTTP embedding setup for lorebooks and vector memory (see [Embedding setup](#embedding-setup)). |
| `/api` | API settings: server address, model and samplers. Quit with `q` / Esc to return to the chat; the next reply uses what you saved. |
| `/models` | Switch the active connection's model in the same full-screen picker as `/api`. Picking saves to `api.yaml` at once and applies to the next reply; Esc cancels. If the picked model declares reasoning levels, a modal first asks which reasoning level to use (rows: the model's default, then each declared level; Enter/click picks, Esc accepts the default). Works on connections with a server model list (Chat completions, OpenRouter, Ollama). |
| `/formatting` | Context template, instruct template and reply cleanup (see [Formatting](#formatting)). |
| `/config` | Open `config.yaml` in a window. Ctrl+S (or `:w`) checks the YAML, writes it and applies it at once; the window stays open, `:wq` saves and closes. A YAML mistake is reported and nothing is written. Vim modes work here, with `#` comments drawn muted. Settings under `sync:` are read when `serve` / `connect` / `git-sync` start. |
| `/new` | Start a new chat with this character (keeps the current one). |
| `/newchat` or `/nc` | Delete this chat and start a new one. |
| `/new-greeting` or `/ng` | Write a new alternate greeting in a window (see [Greetings and card save](#greetings-and-card-save)). |
| `/del-greeting` or `/dg` | Delete the greeting that is showing (asks first). |
| `/regen [nudge]` | Rewrite the last reply, optionally steered (see [Regeneration and nudges](#regeneration-and-nudges)). |
| `/swipe [nudge]` | Write a new swipe of the last reply, keeping its existing swipes, optionally steered. |
| `/next [nudge]` or `/n` | Ask the character to reply without sending a message, like an empty send, optionally steered. |
| `/continue` or `/c` | Keep writing the last reply. |
| `/undo [n]` or `/u [n]` | Delete the last message, or the last `n`. Stops at the first message of a branched chat. |
| `/summarize` or `/summ` | Write a summary of the chat as a new branch (see [Summarizing a long chat](#summarizing-a-long-chat)). |
| `/summarize-prompt` or `/summ-prompt` | Edit, in a full-screen window, the instructions `/summarize` sends (`{{user}}` and `{{char}}` are filled in per request; the chat itself is added below). Opens on the built-in prompt until one is saved to `summarize-prompt.yaml`; `:default` in the editor (or saving an empty text) restores that default, Ctrl+S saves. |
| `/deletebranch` or `/db` | Delete the branch that is showing. |
| `/one-shot` | **Lock this chat for good.** No editing, `/undo`, regenerating, `/continue`, swipes (greeting switching too) or summary branches. Asks you to type `/one-shot` a second time; anything else cancels. A grey `ONE SHOT MODE` tag stays at the start of the status row. A reply being written can't be stopped (no Esc, no Stop button; `/quit`, `/chats` and `/chars` wait until it is done). You can still send new messages. Stored in the chat file (`tarpi_one_shot`). **No command undoes it.** |
| `/help` or `/h` | Every key and command. F1 does the same. |
| `/quit` or `/q` | Exit. |

### Command menu

Typing `/` opens a menu of commands above the box. It narrows as you type (`/ch` lists `/chats`, `/char`, `/chars`, `/char-img`), and shows while the box holds a single `/word` in INSERT mode (not while editing a message). Once a space follows the command, it closes.

| Key / click | What it does |
| --- | --- |
| Tab or Down | Next command, filled in. A space is added only for commands that take an argument (`/import `, `/regen `, `/undo `). The top entry is highlighted from the start, so the first press goes to the second. |
| Shift+Tab | Previous command, filled in. Wraps around. |
| Up | On a bare `/` after running a command: brings back the command history. Otherwise the same as Shift+Tab. |
| Enter | Chooses the highlighted command. One that takes no argument runs at once; one that takes an argument is filled in with a space (`/imp` → `/import `). A full name or short form (`/c`, `/nc`) runs as typed. |
| Click / tap | Fills in the command; no-argument commands run at once. |
| Esc or Ctrl+C | Hide the menu; the box keeps what is in it. |

Only `/import`, `/regen`, `/swipe`, `/next` and `/undo` take arguments. The menu lists short forms (`/summ`, `/nc`, `/db`, `/n`, `/c`, `/u`, `/q`, `/h`); longer spellings (`/characters`, `/character`, `/summarise`, `/switch`) still run when typed in full.

Esc or Ctrl+C while the command menu, path menu or spelling menu is showing only hides that menu: it does not quit, stop a reply, cancel an edit or leave a mode. With no menu showing, Esc does what it normally does (see [Keys](#keys)).

### Path menu

After `/import `, press Tab to browse folders and card files (`.png` / `.json`).

- It never opens by itself. With just `/import `, it lists the folder tarpi was started in. `~` is your home folder.
- Typing after the last `/` narrows the list (any case). Hidden files and folders appear only when the name starts with `.`.
- A path in quotes (`/import "~/My Cards/so`) or with `\ ` before its spaces is understood.
- It does not open for a link or JSON text, or when nothing matches. It works even with `command_menu: false`.

| Key / click | What it does |
| --- | --- |
| Tab | With the menu closed: open it and fill in the first entry. With it open: fill in the next entry (wraps). |
| Down / Shift+Tab / Up | Next / previous entry. |
| Enter | Choose the entry. A folder is filled in and opened; a file is filled in and imported at once. |
| Esc or Ctrl+C | Hide the menu, nothing else. |
| Click / tap | A folder opens; a file closes the menu. |

A folder is filled in as `folder/` and spaces as `\ `, so the box always holds something `/import` can read back. The menu closes when the box stops holding an `/import` path.

### Command history

Every command tarpi understood (with its arguments) and every message you sent is remembered, newest last, in `~/.config/tarpi/command_history` (the last 200; one per line). It survives quitting, switching chat or character, and is shared between terminals. Delete the file to clear it. Unknown commands are not kept.

- **Up** in INSERT puts the newest entry in the box, whether the box is empty, holds a one-line draft, or holds only `/`. Up again goes back. **Down** comes forward, and past the newest puts your draft back.
- A half-typed `/word` belongs to the command menu: Up/Down cycle that while it is open.
- Enter sends the message or runs the command shown. Typing or editing ends the walk.
- It only starts from a single-line draft, not while editing a message. A recalled entry may itself be several lines.
- Up/Down no longer scroll the chat in the input box — use PgUp/PgDn or the wheel. (In NORMAL/VISUAL mode and while editing a message, Up/Down move the cursor.)
- Works with `command_menu: false` too.

---

## Keys

### Everyday keys

The table below lists the default keys. Every chat shortcut is configurable under `keybinds:` in `/config` (see [Keybinds](#keybinds)); `?` / F1 shows the keys currently in use. The menu, path and history tables in this file likewise describe the default keys.

The row under the input box shows the number of messages and the token count of the whole prompt (system prompt, card, persona, examples, instruct formatting and every message — **not** trimmed to the context window).

The count is exact when the backend's count route or a reply's `usage` has answered. Local catalog routes with a documented tokenizer (llama.cpp `/tokenize`, vLLM/SGLang `/tokenize`, KoboldCpp `/api/extra/tokencount`, TabbyAPI `/v1/token/encode`, LocalAI `/v1/tokenize`, MLX-LM server_v2 `/v1/messages/count_tokens`) are on by default; hosted count routes (OpenAI/Mistral Responses input tokens, Anthropic/Together/MLX Messages count tokens, Gemini `:countTokens`, Kimi estimate-token-count, Cohere/Featherless textize) are opt-in per connection via *Count tokens before reply*. Until a count or reply usage arrives, or with no connection, the row shows the `chars_per_token` estimate (`~1.2k`). Missing or partial usage never marks the count exact. While a reply is being written, the row stays as it was.

| Key | What it does |
| --- | --- |
| Shift+Enter | New line. Needs a terminal with the kitty keyboard protocol (kitty, WezTerm, foot, Ghostty, Alacritty, recent iTerm2). |
| Enter, or **Send** | Send. An empty box just asks the character to reply. |
| Esc | Hide an open menu; otherwise stop generating (the partial reply is kept) or cancel an edit. |
| Ctrl+K, `/continue` | Continue the last reply. |
| Ctrl+R | Regenerate the last reply. The new reply replaces it and wipes all its swipes. |
| Ctrl+P | Edit the character's last reply. |
| Ctrl+O | Edit your own last message. |
| Ctrl+E (editing) | Jump to the end of the line. |
| Ctrl+S | While editing the character's greeting: also save the edit into the character card (see [Greetings and card save](#greetings-and-card-save)). |
| Click in the input box | Move the cursor there (also while editing a message). |
| Click a message | Edit that message in the input box (Enter saves, Esc cancels; your draft comes back). |
| Left / Right | Previous / next swipe (→ past the last generates a new one). Only while the box is empty and nothing is being edited. In a new chat, while the greeting is the only message, they switch between the card's alternate greetings (wrapping). |
| Ctrl+Left / Right | Previous / next summary branch (wraps), with an empty box and not editing. |
| PgUp / PgDn, wheel | Scroll the chat. The wheel over the text box scrolls only the box. Click the ↓ indicator in the status row (or type) to jump to the newest message. |
| Tab | Spelling suggestions for the marked word at the cursor, when `editor.spellcheck: true` (see [Configuration](#configuration)). |
| F1 | Help window. Scroll it with ↑/↓, PgUp/PgDn, Home/End or the wheel; any other key closes it. |
| Ctrl+C / Ctrl+D | Quit; Ctrl+C clears a non-empty box (or command line) first, and only hides an open menu instead. |
| Ctrl+A / Ctrl+W / Ctrl+U | Line start / delete word / clear the line. |
| Ctrl+U / Ctrl+D | Half a box up/down; in forms, previous/next field. |

### Vim modes

The message box can work like vim. It starts in INSERT mode (normal typing), also when opening a message to edit. Type `qq` quickly (configurable) to reach NORMAL mode. The mode shows under the box. Enter sends in INSERT and NORMAL mode; Shift+Enter adds a new line in every mode.

If you don't use vim, turn it off with `editor: {vim: {enabled: false}}` in `/config`: the box becomes plain text editing.

| Keys | What they do |
| --- | --- |
| `i a I A o O` | Back to INSERT (at / after cursor, line start / end, new line below / above). |
| `h j k l w W b B e E 0 ^ $ gg G` | Motions; counts work (`3w`); capitals are WORD motions. A count on `j`/`k` (`11j`) travels that many *lines* — the distance the relative line numbers show — while a bare `j`/`k` follows wrapped display rows. |
| `x X r<c>` | Delete char / char before / replace char. |
| `gcc` | Toggle comments on the current line (a count does that many lines): `//` in card text fields, `#` in `/config`. |
| `dd cc yy D C S s` | Line and to-end-of-line operations. |
| `d c y` + motion | `dw`, `cW`, `y$`, ... |
| `d c y` + `i` / `a` + object | Text objects: `iw aw iW aW` (word), `i" a" i' a'` and backtick quotes, `i* a*` (the `*narration*` around the cursor within the paragraph), `i( a( ib ab`, `i[ a[`, `i{ a{ iB aB`, `i< a<` (brackets, nested, over several lines). When the cursor is before a quote pair on the line, the next pair is used. |
| `Y` | Yank the line (same as `yy`). |
| `gg` `G` in `/char`, persona, system prompt and note windows | First line of the first field / last line of the last field of the whole window. |
| `<leader>y` + motion, `<leader>yy`, `<leader>Y` | The same yanks, and also copy to the system clipboard (a count goes before the leader: `3<leader>yy`). |
| `v` `V` | VISUAL mode (characters / whole lines). |
| `p` `P` | Paste after / before. |
| `u` | Undo; a count goes back that many steps (`3u`). |

`y` fills vim's own register (for `p` / `P`). `<leader>y` also sends the text to the system clipboard through `wl-copy`, `xclip`, `xsel`, `pbcopy`, `termux-clipboard-set` or `clip.exe`, falling back to OSC 52 (works over SSH; in tmux: `set -g set-clipboard on`). The status line says what was copied and how. A linewise yank (`yy`, `V`) ends in a newline. `<leader>` is set by `editor.vim.leader` (default `space`).

**Undo steps.** One INSERT session is one step; each NORMAL-mode change (`x`, `dd`, `p`, `:s`, ...) is one step. Picking a spelling suggestion, pasting, Ctrl+U clearing the box, and Backspace/Delete/Ctrl+W in NORMAL mode are steps of their own. The history is cleared when the box is emptied by sending or when a different message is opened for editing.

**Mouse selection.** Dragging with the mouse button held down in any text editor (the chat box, `/char` fields, `/config`, lorebook and embedding text windows, and the `/api` value editor) selects the dragged text, shown in reverse video. A press that moves more than a couple of cells becomes a selection; a plain click keeps its old meaning (move the cursor / tap). With vim modes on, the drag enters VISUAL mode anchored at the press point, so `d`, `y`, `c`, `<leader>y` and the other VISUAL commands act on it. With `editor.vim.enabled: false` the mode stays INSERT (there are no vim commands to apply); the text is still highlighted until the next click or edit. Releasing the button copies a non-empty selection to the system clipboard, like `<leader>y` (the status line says what was copied); the highlight stays until the next press anywhere, which clears it (and leaves VISUAL mode). Transcript text is not selectable this way — hold Shift for the terminal's own selection there.

| Keys | What they do |
| --- | --- |
| `d` `x` | Delete the selection (`D` `X`: whole lines). |
| `y` `Y` | Yank the selection (`Y`: whole lines). |
| `<leader>y` `<leader>Y` | Same, and copy to the system clipboard. |
| `c` `s` | Change the selection (`C` `S` `R`: whole lines). |
| `gc` | Comment the selection: in card fields, `v` wraps it in `/* */` and `V` toggles `//` on its lines; in `/config`, both toggle `#` on the touched lines. Running it again removes the marks. |
| `p` `P` | Replace the selection with the register (`p` keeps the replaced text). |
| `i` / `a` + object | Select a text object (`viw`, `vi"`, `va(`, `vi*`, ...). |
| `o` | Jump to the other end of the selection. |
| `j` `k` (after `V`) | Move by whole lines, however many rows a long line wraps over. With `v` and in NORMAL mode they follow wrapped rows. |
| `v` `V` | Switch between character and line selection. Pressing the active one leaves VISUAL. |
| Esc | Leave VISUAL mode (Esc again cancels an edit). |

### Find and replace

`:` in NORMAL mode opens a Vim-style command line on the bottom row (`COMMAND`). In VISUAL mode it starts with `'<,'>` for the selected lines. Enter runs it; Esc (or Backspace on an empty line) leaves; Ctrl+U clears it; Ctrl+W deletes a word.

| Command | What it does |
| --- | --- |
| `:%s/find/new/` | Replace the first `find` on every line. |
| `:%s/find/new/g` | Replace every `find`. |
| `:s/find/new/` | Current line only. |
| `:3,5s/...`, `:.,$s/...`, `:'<,'>s/...` | Line ranges (`N`, `.` current line, `$` last line, `%` everything). |
| `:5` | Go to line 5. |
| `:q` / `:q!` | Close the window, refusing (or with `!`, discarding) unsaved changes. |

- **Flags:** `g` all matches on a line, `i` ignore case, `I` match case (default).
- **Delimiter:** any character (`:%s#a/b#c#`); `\/` is a literal `/`.
- **Replacement:** `&` is the found text (`\&` a literal `&`), `\n` a line break. A missing replacement deletes the match (`:%s/foo`).
- **Preview:** while typing the pattern, every match is highlighted (black on yellow) and the bottom row shows how many (`no match` in red). After the second delimiter (`:%s/foo/`) the box previews the result with new text in green. Nothing changes until Enter; Esc restores the text.
- **After:** the status line says `N substitutions on M lines` or `E486: Pattern not found`. `u` undoes a whole `:s`.
- Matching is plain text (no regular expressions), so `.` and `*` mean themselves.

---

## API connections (`/api`)

`/api` is where you tell tarpi which model to use and how it behaves. A full-screen manager opens over the chat. Quit with `q` / Esc to return exactly where you were: same chat, scroll position, draft and swipes. Saved changes apply at once and to the next reply. On a phone, mouse reporting is switched on while the manager is open and restored afterwards. Text settings (name, address, key and text parameters) open in the shared text editor on Enter: typing starts at the end of the current value, Enter accepts one-line fields (in a small modal window), Ctrl+S accepts multi-line ones (Extra request fields, Grammar — these edit full-screen, like `/config`), Esc cancels; vim modes, mouse selection and `:` commands work inside it. Every multi-line text edit in tarpi is full-screen like that; single-line ones stay modal. The chat box itself is unchanged.

The model picker is itself a full-screen view, shared by `/api` and `/models`. `/models` opens it directly for the active connection without opening the manager; picking a model saves `api.yaml` immediately, so the next reply uses it and `/api` shows the same **Model** setting. Esc cancels without saving. When the picked model is in a server list that declares reasoning levels for it (and the connection has a **Reasoning effort** setting), `/models` — unlike picking from the **Model** row inside `/api`, which just steps the effort there — opens a modal to choose the level first: a *default (model's own)* row (unset) followed by each declared level (`off` only when declared), preselected to the currently stored level when it is one of them. ↑/↓ (or the wheel) moves, Enter or a click on a row picks it and saves model and level together, and Esc accepts the default. A model known to support reasoning but declaring no levels gets no modal (no levels are guessed; type a custom one in `/api`). On a connection without a server model list (llama.cpp, OpenAI-compatible), `/models` reports that and points to `/api`.

Connections are stored in `~/.config/tarpi/api.yaml`. Replies go straight to the backend: `/v1/completions` for the generic text-completion kind, `/v1/chat/completions` for the generic chat-completion kind and most catalog profiles, and native `/v1/messages`, `generateContent`/`streamGenerateContent` or `/v2/chat` for the Anthropic, Gemini and Cohere catalog profiles. The token count in the status row comes from a reply's normalized `usage` or the profile's count route when enabled. There is no fallback to any other API. With no active connection, sending a message shows `no API connection` and nothing is generated.

The first time you open `/api`, a `local` connection (catalog `llamacpp_server` at `http://127.0.0.1:8080`) is created. Press `n` to add another; the searchable, scrollable full-screen **Provider** picker (laid out like the model picker: title header, filter line, result count, list and footer hint) lists the two generic completion kinds plus the 54-profile catalog in a plain grouped list like `/formatting`, with group headers (**Generic endpoints**, **Frontier cloud APIs**, **Cloud inference**, **Gateways and routers**, **Local / self-hosted**) and a blank line between groups instead of inline `[category]` tags. The **Generic endpoints** group has **Generic text completion** (`/v1/completions`) and **Generic chat completion** (`/v1/chat/completions`). A filter line is always visible at the top (`Filter: ` with the active text and the terminal cursor after it, like the model picker; the count line below shows `N of 56 providers`); type any word to filter by provider label, kind id or group, use ↑/↓/PgUp/PgDn/Home/End, the mouse wheel, Ctrl+U to clear the filter, Enter to add and Esc to cancel. Scrolling keeps the selected group heading visible; choosing a profile creates a connection with its catalog default address, model/count/reasoning settings, auth style and wire protocol, selected so you can set its key/model and press `s` to save. Hosted catalog-profile **Address** rows are fixed to the provider URL and shown grayed out without a `(locked)` label — Enter does not open an editor. Only the two **Generic endpoints**, the **Local / self-hosted** profiles, and profiles whose default URL contains a placeholder to fill in (Azure resource, Vertex project/location, Databricks workspace, Cloudflare account) retain an editable address (for a local profile the catalog URL is just the default; edit it to any host/port). Setting a **Generic chat completion** connection's address to a URL matching a supported catalog profile automatically changes that connection to the profile (keeping its model and params); custom URLs stay generic chat completion.

**Automatic migration.** `api.yaml` carries a `schema: 3` marker. Older files are migrated once on load and saved back: `kind: chat` connections whose URL matches a unique catalog OpenAI-Chat profile become that profile (`https://net.beaverai.org/v1` → `beavernet`, `https://api.nano-gpt.com/api/v1` → `nanogpt`, etc.), `kind: openrouter` → `openrouter_chat`, `kind: llamacpp` → `llamacpp_server`, and `kind: ollama` → `ollama_chat`; names, keys, URLs and params are kept (legacy `n_predict`/`num_predict` map to `max_tokens`, `repeat_penalty` to `repetition_penalty`). Generic text completion (`openai`) and custom-URL generic `chat` connections remain as they are. Provider-specific legacy `llamacpp`/`openrouter`/`ollama` kinds are no longer selectable; files marked `schema: 3` never re-migrate.

### Provider catalog

Profiles are data rows with a wire protocol (`OpenAiChat`, `Anthropic`, `Gemini`, `Cohere`), auth header style (bearer, `x-api-key` + `anthropic-version`, `api-key`, `x-goog-api-key`), reasoning dialect, streaming-usage policy and preflight count route.

- **Hosted profiles (44):** `openai_cloud`, `anthropic`, `gemini`, `xai`, `mistral`, `cohere`, `deepseek`, `alibaba`, `moonshot`, `zai`, `minimax`, `baidu`, `tencent`, `volcengine`, `azure`, `bedrock`, `vertex`, `databricks`, `together`, `fireworks`, `groq`, `cerebras`, `sambanova`, `deepinfra`, `nebius`, `novita`, `siliconflow`, `nvidia_nim`, `hyperbolic`, `featherless`, `perplexity`, `openrouter_chat`, `nanogpt`, `requesty`, `huggingface`, `vercel`, `venice`, `chutes`, `aimlapi`, `cometapi`, `cloudflare`, `beavernet`, `sandbase`, `refuseless`.
- **Local profiles (10):** `ollama_chat`, `llamacpp_server`, `vllm`, `sglang`, `lmstudio`, `koboldcpp`, `tabbyapi`, `localai`, `mlxlm`, `dockermodelrunner`.
- **Reasoning effort** stores one canonical value and each profile maps it to the provider's documented request fields: flat `reasoning_effort` (none/off maps to `none`), DeepSeek `thinking.type` + `reasoning_effort`, nested `reasoning: {effort}` (OpenRouter, Vercel, DeepInfra, AI/ML API), `thinking.type` + `reasoning_effort` (Z.AI, Tencent, Volcengine), `enable_thinking` / `thinking_budget` (Alibaba, Baidu, SiliconFlow, Novita), `chat_template_kwargs` (Featherless, Chutes, Docker Model Runner), Anthropic adaptive `thinking` + `output_config.effort` (numeric value = legacy budget), Gemini `thinkingConfig.thinkingLevel`/`thinkingBudget` + `includeThoughts`, and Cohere `thinking`. Empty/`auto` sends nothing. `extra_body` is merged last and wins except over tarpi-owned messages/stream fields. Per-model allowed levels come **only from the API's model-list metadata** where advertised: OpenRouter/Hugging Face `reasoning.supported_efforts`, NanoGPT `/v1/models?detailed=true` `reasoning_efforts`/`reasoning.supported_efforts`, Requesty `reasoning.supported_efforts` (with `supports_reasoning`), Venice `model_spec.capabilities.reasoningEffortOptions`, Vercel `reasoning_options` (`type: "effort"` values), xAI `capabilities.reasoning_effort`, Anthropic `capabilities.effort` per-level `supported` flags, DeepSeek `/models` `effort.supported_levels`, Volcengine `/api/v3/models` `effort.supported_levels`, Z.AI's `/api/paas/v4/models` ids merged with its `/api/v1/models` `supported_reasoning_levels`, LM Studio `/api/v1/models` `models[].capabilities.reasoning.allowed_options` (entries keyed by `key` and `display_name`), and Ollama `/api/show` `thinking.values`. Model-list paths and queries match each provider's docs: Cohere uses `/v1/models?page_size=1000` and its `models[]` envelope, Together accepts its top-level array, Featherless requests `?all=true`, Nebius `?verbose=true`, CometAPI uses `/api/models`, and Cloudflare Workers AI uses its `/models/search?format=openrouter` API. There are no hardcoded model-family guesses; if the API lists no levels, type one manually or leave it unset (the selector keeps the current value and never clears a manually typed level just because a list is absent). BeaverNet uses flat `reasoning_effort` (pass-through upstreams may tolerate or ignore it) and parses both `reasoning` and `reasoning_content` traces.
- **Reasoning traces** are parsed from OpenAI-compatible `reasoning_content` / `reasoning`, content parts (including Mistral nested thinking chunks), `reasoning_details` as a fallback, native Anthropic `thinking_delta`, Gemini `parts[].thought === true`, Cohere content-delta `thinking`, and Ollama top-level `thinking`. Provider-reported reasoning is stored on the message's `extra.reasoning` regardless of `<think>` preset splitting; signatures/base64 are never shown.
- **Usage and exact totals:** responses and streams normalize `prompt_tokens`/`completion_tokens`, `total_tokens`, `reasoning_tokens`, `cached_tokens` and `cache_write_tokens`. `total_tokens` is authoritative when present (xAI reports reasoning outside completion but includes it in total); otherwise the total is prompt + completion, plus reasoning only where the profile declares it outside completion. Anthropic's `message_start` input counts and `message_delta` output counts are merged; Gemini `usageMetadata` includes `thoughtsTokenCount` in its total. One merged usage event is emitted per reply. Stream usage policy: `Include` sends `stream_options.include_usage`; `AlwaysOn` (DeepSeek, Fireworks, OpenRouter Chat, Venice, BeaverNet) expects provider-included usage without sending the field; `OptionalRetry` (Novita, Hugging Face, Chutes, AI/ML API, CometAPI, Cloudflare) retries once without `stream_options` on a pre-stream 400; `Never` covers native streams. If no usage arrives, the estimate remains and `exact` stays false.
- **Preflight counts** send structured messages where documented: OpenAI/Mistral `/v1/responses/input_tokens`, Anthropic/Together/MLX `/v1/messages/count_tokens`, Gemini `:countTokens`, Kimi `/v1/tokenizers/estimate-token-count`, SGLang `/tokenize` with `messages`, TabbyAPI `/v1/token/encode` with structured messages, and the text routes listed above. The token actor hashes both prompt text and structured messages so role/template boundary changes invalidate its cache. Cloud counting is off by default; local routes with a documented endpoint default on.
- **Generic completion kinds stay:** `openai` (labeled **Generic text completion**, `/v1/completions`) and `chat` (labeled **Generic chat completion**, `/v1/chat/completions`) remain selectable for custom or local endpoints. Provider-specific old kinds (`llamacpp`, `openrouter`, `ollama`) are retired from the picker and old saved connections auto-migrate once to `llamacpp_server`, `openrouter_chat` and `ollama_chat` as described above; `openai`/`chat` custom URLs are untouched.


- **Left:** your connections. ★ marks the one chats use.
- **Right:** address, optional API key (for servers started with `--api-key`), and every setting, grouped as Generation, Sampling, Repetition, DRY, XTC, Mirostat, Dynamic temperature and Advanced. Numbers are sliders; settings that differ from their defaults are yellow.

| Key / click | What it does |
| --- | --- |
| Up / Down (`j` / `k`) | Select a setting (in the list: a connection; on a narrow terminal's stacked connections grid: the segment in the row above/below). |
| Left / Right (`h` / `l`) | Step a slider by one, flip a switch (in the stacked grid: the previous/next segment). Shift+arrows, `H` / `L`: 10 steps. |
| Home / End | Slider to minimum / maximum. |
| Enter | Type an exact value (sliders, numbers, text, address, key). Flips a switch. |
| Click / drag on a slider, wheel | Set with the mouse. The wheel scrolls. |
| `r` (or Backspace) | Reset this setting. `R` resets every setting of the connection. |
| `t` | Test the connection. Shows the loaded model and the server's context size. |
| `c` | Set *Context size* to the one the server reported. |
| `p` | Presets: **Normal**, **Creative** or **Crazy** (Enter applies; `*` marks the one in use; `1`-`3` jump to one; Esc cancels). |
| `a` | Use this connection for chats (★). |
| `n` / `d` | New connection / delete the selected one. |
| `[` `]`, Tab | Previous / next connection. Tab moves between the list and the settings. |
| `s` | Save to `api.yaml` (asks on quit if there are unsaved changes). |
| `q` / Esc | Quit. |

**Presets** reset every sampler setting (Sampling, Repetition, DRY, XTC, Mirostat, Dynamic temperature) in one go; anything a preset doesn't name goes back to its default. Generation and Advanced settings (reply length, context size, stop strings, sampler order, grammar) and the address are left alone. Applying one only changes the window: press `s` to save. Afterwards you can fine-tune with sliders.

- **Normal**: balanced (temperature 0.8, min-p 0.05).
- **Creative**: temperature 1.15 and DRY on.
- **Crazy**: temperature 1.8 with XTC, DRY and dynamic temperature.

**Good to know:**

- Chats re-read `api.yaml` before every reply, so saving in `/api` (even from another terminal) applies to the next message.
- *Context size* is how much history tarpi sends. **Keep it at or below the server's `-c`.**
- *Stop strings*, *DRY breakers* and *Sampler order* are text fields (the first two a JSON list). Invalid values are refused when you press Enter.

**Leak guard.** Whatever the server does with stop strings, tarpi also watches the reply as it streams. If the model starts writing a turn marker (`<|im_start|>`, `<|eot_id|>`, `[INST]`, `### Instruction:`, any `<|...|>` token), a line beginning with your name (`You:`, also indented or markdown like `**You:**`), the instruct template's prefixes, or a stop string, the reply is cut right before it and the request is dropped. Control tokens are caught even when garbled: stray spaces, zero-width characters, full-width or look-alike brackets, doubled or missing bars (`<|eot_id>`, `|eot_id|>`), or a token that runs into text (`<|eot_id|more`). Token names of Llama 3/4, ChatML, Gemma, DeepSeek, Granite and fill-in-the-middle models are known by name, as are llama.cpp's `[end of text]` banner and Gemma's `<unusedNN>` slots. Role words left alone on a line by a new turn (`assistant` from a Llama 3 header) are caught as lines of their own, so `\nassistant\n` is cut but `assistant professor` is not. A tail that might begin a marker is held back for a moment, so nothing appears and vanishes, and a marker cut short at the end is trimmed. Finished replies, continuations and summaries are scanned once more before saving. Always on; nothing to set up.

### Generic text completion connections

Talks to `POST /v1/completions`: vLLM, LM Studio, KoboldCpp, TabbyAPI, text-generation-webui, llama.cpp's `/v1` routes, OpenRouter and similar.

- **Address:** e.g. `http://127.0.0.1:8000`. A trailing `/v1` is fine; it is added if missing.
- **API key:** only if the server wants one (sent as `Authorization: Bearer`).
- **Model name:** sent as `model` with every request. OpenAI, vLLM, OpenRouter and LM Studio need it; many local servers ignore it.
- **`t` (test)** uses `GET /v1/models` and shows the first model listed (and vLLM's context length, which `c` can copy).

tarpi builds the whole prompt itself (context and instruct templates) and sends it as one text `prompt`. The chat completions endpoint is not used; a model offered only there needs the [Chat completions](#chat-completions-connections) kind.

**Which settings are sent.** Temperature, Top P, *Max reply tokens*, stops and *Stream reply* are always sent. Settings only some servers know (Top K, Min P, Typical P, repetition penalty, frequency/presence penalties, seed, *Ban EOS token*) are left out while they hold their "off" value (0, 1 or -1), so strict servers never see a field they would refuse.

**Extra request fields** takes a JSON object, e.g. `{"xtc_probability": 0.5, "xtc_threshold": 0.1}`, merged into every request and winning over the settings above, except `prompt` and `stream`. `{"max_completion_tokens": N}` replaces `max_tokens` instead of joining it (for newer hosted models). Presets set Sampling and Repetition only; they switch on Top K, Min P and the repetition penalty, so use them with servers that know those fields.

**Token count.** Where the server has `POST /tokenize` (vLLM, llama.cpp) and *Count tokens on the server* is on, the count in the status row is exact. Otherwise the chat's token count is the `usage` the server reports (`stream_options: {"include_usage": true}`), exact until the chat changes, then the `chars_per_token` estimate (`~`) again. A server that rejects `stream_options` can be told to leave it out with `{"stream_options": null}` in *Extra request fields*.

### Generic chat completion connections

Talks to `POST /v1/chat/completions`, offered by llama.cpp's `/v1`, LM Studio, vLLM, KoboldCpp and hosted APIs. Use it for models only served as chat models.

- **Address, API key, `t`, samplers and presets** work as for [OpenAI-compatible connections](#openai-compatible-connections).
- **Model:** select **Model** and press Enter (or run `/models`). tarpi fetches `GET /v1/models` into the same full-screen picker as OpenRouter. If the list fails or is empty, Enter uses what you typed.
- **Reasoning effort:** the `‹ effort ›` selector under **Model** (←/→ or Home/End; Enter types a custom value). Levels come only from the model's fetched API metadata (`reasoning_efforts`, `reasoning.supported_efforts`, etc.); there are no hardcoded family guesses. If the API exposes no list, the selector holds only the current value/unset and manual entry; `auto`/empty sends nothing, any other level is sent as `reasoning_effort`. Picking a model whose API metadata declares no reasoning clears the effort; when the API lists no allowed levels but the user typed one, that value is preserved. OpenRouter Chat connections use the same selector (sent as `reasoning: {"effort": ...}`).

**No instruct template.** tarpi sends the chat as `messages`; the server writes the model's chat template around them, so *Instruct mode* in `/formatting` is ignored. Roles say who is speaking; the **context template (story string)** is still used in full.

**What each part becomes.** The story string (system prompt, description, personality, scenario, persona, `wiBefore` / `wiAfter` lore, Author's Note anchors) is the first **system** message. Example dialogue becomes **user** / **assistant** turns. Chat history keeps its roles; the Author's Note in chat, character depth prompts, lore at a depth and vector memory are inserted as **system** (or user / assistant) messages at their depth. `/regen <nudge>` is a system message just before the reply, and `/continue` ends with the character's half-written reply as an **assistant** message. Keep, undo, swipes, summaries and the context budget work the same; `/prompt` shows every message with its role.

**Extra request fields** win over sampler settings, never over `messages` or `stream`; `{"max_completion_tokens": N}` replaces `max_tokens`, and `{"stream_options": null}` removes the usage request.

**Token count.** Same as OpenAI-compatible: exact from `/tokenize` when enabled, else `usage` from each reply.

### OpenRouter (Chat Completions)

The OpenAI-compatible kind preconfigured for [openrouter.ai](https://openrouter.ai): address `https://openrouter.ai/api`, API key from openrouter.ai/keys. Replies use `/v1/completions`, so **only models that still offer plain text completion work**; a chat-only model returns an error that tarpi shows.

**Picking a model.** Select **Model** and press Enter, or run `/models` to open the same full-screen picker for the active connection. The model list needs no key.

- Type to filter; every word must appear in the model's id or name (any case).
- Up/Down, PgUp/PgDn, Home/End, the wheel or a click pick; Esc cancels.
- Ctrl+U clears the filter. Ctrl+R refetches the list.
- Each line shows context length and price per million tokens (input/output, or `free`). `*` marks the model in use.
- If nothing matches, Enter uses what you typed as the model name.

Press `c` after picking to copy the model's context length into *Context size*, then `s` to save. `t` tests with `/v1/key`. OpenRouter has no `/tokenize` and no EOS ban, so those settings aren't listed. The token count is the `usage` OpenRouter sends with each reply, exact until the chat changes.

### Ollama (OpenAI compatibility)

Catalog profile `ollama_chat` talks to Ollama's OpenAI-compatible `/v1/chat/completions` (default `http://127.0.0.1:11434`); old native `ollama` connections auto-migrate here on load. An API key is only for a proxy or hosted Ollama. Model list enrichment still posts `POST /api/show` for each model and reads `thinking.values`/`thinking.default` into the reasoning selector. **Thinking** maps canonical reasoning effort to Ollama's compatible field; empty sends nothing. Token counts come from the reply's `usage` object (exact until the chat changes), keeping the `~` estimate when no usage is reported.

**For programmers.** A provider kind is one file: implement `conn::Provider` (settings list, request body and stream parser — see `src/conn/llamacpp.rs`, `src/conn/openai.rs`, `src/conn/ollama.rs`) and add it to `conn::providers()`. The manager, file format, token counting and generation pick it up.

---

## Formatting

`/formatting` opens a full-screen editor for how tarpi lays out the text sent to the model. The defaults work for most models; change it only if your model needs a specific template (ChatML, Llama 3, ...). Settings live in `~/.config/tarpi/formatting.yaml` (every setting is written; hand edits are fine). It is **local to each device** — `serve` / `connect` do not share it. Until you save, built-in defaults apply. The next reply uses what you saved.

**The four parts:**

- **Context template** — the story string: `{{#if description}}...{{/if}}`, `{{description}}`, `{{personality}}`, `{{scenario}}`, `{{persona}}`, `{{system}}`, `{{char}}`, `{{user}}`. Also where the story string goes (`prompt`: the top of the prompt, or `chat`: into the history at a depth and as a system / user / assistant message), *Always add the name* (end a non-instruct prompt with `Name:`), *Example messages* (`gradual push-out`, `always include`, `never include`), example separator and chat start, and the stop-on-separators / stop-on-names switches.
- **Instruct template** — instruct mode on/off, names (`none` / `force` / `always`), wrap and macros, prefix and suffix for user, assistant and system, first / last assistant prefix, first / last user prefix, last system prefix, system-same-as-user, skip examples, stop sequence, stop strings, and story string prefix / suffix.
- **Reply cleanup** — trim unfinished sentences, collapse blank lines, single line, custom stop strings (one per line, macros work).
- **Display** — *Streaming speed*: how many tokens per second are shown while a reply streams (`0` = as fast as it arrives, the default). Display only: the reply is generated at backend speed; a slower setting draws it out. When the stream ends, the rest types out at the set speed before the reply is saved (Esc stops the wait and keeps what arrived). A non-streamed reply appears whole. *HTML/Markdown rendering*: `render` (default) parses Markdown and HTML into terminal styling — headings are bold, emphasis and bold keep the prose colours, lists get bullets/numbers, blockquotes get a quiet rail, links show their text, code and tables are laid out, `<details>` panels are dimmed, `<font color>` colours apply, comments/`<style>`/`<script>` are dropped, and `![alt](src)` / `<img src="...">` show inline pictures; preset display transforms run in this mode. Pictures load in the background from `http(s)` URLs, `data:` URIs, `file://` URLs or local paths, are cached (8 MB source cap, downscaled to 640 px, at most 20 rows tall), and use the same protocols as `/char-img` (Kitty, iTerm2, Sixel, or wide-available half-block cells; `TARPI_IMAGE` overrides). Until a picture loads — or if it fails — its `[alt]` label stays in place. Click a visible picture to open it full screen in the `/char-img` viewer (any key or click closes it). `strip` removes the markup and keeps the words (blocks such as HTML comments, `<style>`/`<script>`, `<details>` panels are hidden whole; preset display transforms are skipped). `raw` shows the stored text as written. Display only: the stored message is unchanged, and editing still shows raw markup.

**Presets (press `p`)** are starting points for the part the cursor is in.

- **Instruct template:** Off, ChatML, Llama 3, Llama 2, Mistral, Mistral V7, Phi-3, Phi-4, Gemma, Zephyr, Command R, DeepSeek V3, OpenChat, Granite, Vicuna, Alpaca, Metharme, and more from SillyTavern: ChatML Names, Llama 3 Names, Llama 4, Llama 2 Chat, Gemma 2, GLM-4, Kimi K2, Alpaca Roleplay, Vicuna 1.0, Koala, Synthia, Tulu, OpenOrca OpenChat. They replace the instruct template and keep the story string.
- **Context template:** Default, Short, Labeled, Pygmalion, Story, Old Default, Simple Proxy, Alpaca, Metharme, Roleplay, No separators. They replace the story string, example separator and chat start and keep the stop switches. Everything else stays as it is.
- Reply cleanup and Display have no presets.

| Key | What it does |
| --- | --- |
| ↑ / ↓ (`k` / `j`), PgUp / PgDn, Home / End | Select a setting (click works; a second click acts on it). |
| Enter | Edit a text (in NORMAL mode when `editor.vim.enabled`; accepts a one-line text), or flip / step the setting. |
| ← / → (`h` / `l`), Space | Flip a switch, step through choices (like *HTML/Markdown rendering*), or step the streaming speed (`‹ … ›`; Shift+←/→ by 10). |
| Tab / Shift+Tab | Next / previous section. |
| `r` / `R` | Reset the setting / every setting to its default. |
| `u` | Undo the last change (repeatedly). |
| `p` | Presets of the part the cursor is in (↑/↓, Enter applies; `*` marks the one in use). |
| `s` | Save. |
| `q` / Esc | Quit (asks to save when there are unsaved changes). |

**Text windows.** Enter on a text setting opens it in the same editor as the chat box.

- One-line text gets a small window that grows if the text wraps. Type `\n` for a line break and `\\` for a backslash. Enter accepts. Quotes and brackets are not auto-closed.
- The **story string** has real lines; Enter is a new line, Ctrl+S accepts.
- With `editor.vim.enabled` the window opens in NORMAL mode: INSERT / NORMAL / VISUAL modes, `:` commands such as `:%s/find/new/g`, and the Ctrl+A / E / W keys. The mode shows as a coloured tag on the bottom edge. Without vim it opens ready to type.
- Ctrl+S or `:w` / `:wq` accepts. `:q` closes an unchanged window and refuses otherwise; `:q!` discards changes and closes. Esc leaves INSERT mode, then cancels (with changes, the first Esc warns and a second drops them).
- Below the list, a text setting is shown wrapped, with line breaks as `\\n`.

**Editing `formatting.yaml` by hand.** A number where a text goes (`story_string_depth: 3`), an empty value (`chat_start:` = no text), `wrap: no` / `on` / `off` for switches, and a choice in any case (`names_behavior: Force`) all mean what they say. If the file is not valid YAML, `/formatting` opens on the defaults and says why; saving first keeps the old file as `formatting.yaml.bad`. *Story string depth* and *Streaming speed* must be whole numbers 0–9999. A story string with an unclosed `{{#if}}`, a stray `{{/if}}` / `{{else}}`, or an `{{#if name}}` testing an unfilled name (a typo) is kept as typed with a warning.

---

## Personas

A persona is "you": a name and a short description the character sees. Each is a YAML file in `~/.config/tarpi/persona/` (`<id>.yaml` with `name`, `title`, `description`, `position`, `depth`, `role`, `lorebook`; hand edits are fine). `persona/active` holds the id in use. With no persona saved yet, the list shows a plain `User`, written to disk once you edit it.

**Using `/persona`.** A window lists each persona as `Name (Title)` with a description preview; the active one is marked `(current)`. ↑/↓ then Enter (or click / tap) picks one; Esc closes. The choice applies from the next message on and to chats in other terminals.

- `+ new persona` opens a form (name, title, description). **Ctrl+S saves, Esc cancels.**
- `e` edits the selected persona, `d` deletes it (asks `y`; the one in use can't be deleted).
- `p` sets where its description goes in the prompt. ←/→ change the row (Shift+arrows, PgUp / PgDn, `H` / `L`: ten at a time on Depth). ↑/↓ (`j` / `k`, Tab) pick a row. Digits type the depth. Enter or Ctrl+S saves, Esc cancels; both return to the persona list. With the mouse or a finger, a click on the left half of a row steps back, on the right half steps on.

**Where the description goes (`p`):**

| Row | Values |
| --- | --- |
| Position | **In the prompt** (`position: 0`, default: with the card, in the story string). **After the character** (`1`): immediately after the character description, before the rest of the story string. **Top of the Author's Note** (`2`) or **Bottom of the Author's Note** (`3`): added above / below the note text and sent wherever the note goes. **In the chat, at a depth** (`4`): added to the chat history. **Not sent** (`9`). |
| Depth | Only for the chat position: how many messages from the end. `0` is after the last message (default `2`). |
| Role | Only for the chat position: whether the injected message is a `system`, `user` or `assistant` message. |

---

## Prompt window

`/prompt` shows what the model will be sent for the next reply, built from current settings, persona, system prompt, card and chat: what fits into *Context size*. Nothing is sent or saved. It opens immediately with a local preview (keyword lorebook matching / offline word memory); when embeddings are enabled for lorebooks or vector memory, the semantic matches are then filled in asynchronously and the finished preview is cached for that prompt state, so reopening `/prompt` without changes is instant and includes semantic lorebook entries. On a summary branch it shows that branch's prompt.

Two pages, shown as tabs in the title:

1. **pre-prompt** — everything before the chat (system prompt, card, persona, examples).
2. **post-prompt** — the latest 20 messages (an Author's Note, post-history instructions or a `/regen` nudge sent among them count as messages) and the character cue at the end.

When more than 20 messages fit, older ones are sent but not shown; the post-prompt starts with a line saying how many. The title shows the whole prompt's size in characters and an estimated token count (`~`).

| Key / click | What it does |
| --- | --- |
| Up / Down (`k` / `j`), wheel | Scroll one row (wheel three). |
| PgUp / PgDn (or Space) | Scroll a page. |
| Ctrl+U / Ctrl+D | Half a page up / down. |
| Home / End (`g` / `G`) | Top / bottom. |
| Tab / Right / `l`, Shift+Tab / Left / `h`, `1` / `2` | Post-prompt / pre-prompt page (each opens at its top). |
| Esc, `q`, Enter, Ctrl+C or a click | Close. |

Long lines wrap; tabs show as four spaces. The window is read-only, and a typed draft is not part of it.

---

## Author's Note

A short note attached to one chat, like "Keep the pace slow." or "[Style: terse, present tense]". It is stored in the chat file (`note_prompt`, `note_position`, `note_depth`, `note_role`, `note_interval`) and is **per chat**: a new chat starts without one, and `/newchat` does not carry it over.

`/note` (or `/an`) opens a window with the text and four rows. With vim modes on it opens in NORMAL mode. **Ctrl+S saves, Esc cancels.** The text works like the fields of `/char`, including vim modes and the spell checker. Rows are never typed: ←/→ (or `h` / `l`) change them, ↑/↓ (`j` / `k`, Tab) move between them, a click on the left or right half of a row steps back or on.

| Row | Choices |
| --- | --- |
| Author's note | The text. `{{char}}`, `{{user}}` and other macros work. **Empty = nothing is sent.** |
| Position | *In the chat* (default): into the chat history. *After the card* / *Before the card*: with the system prompt and card, after or before them. |
| Depth | Only with *In the chat*. The note goes before the last N messages: `4` before the last 4, `1` before the last, `0` after the last (default `4`). ←/→ step one, PgUp / PgDn ten, or type digits (0–999). |
| Role | Only with *In the chat*: `system` (default), `user` or `assistant`. |
| Interval | Sent with every N-th message of yours: `1` (default) every reply, `3` every third, `0` never (0–9999). |

`before` and `after` fill `{{anchorBefore}}` and `{{anchorAfter}}` in the story string. A template with neither still gets the note before or after the story string. Changes apply from the next message on (the token count and `/prompt` change at once).

A persona positioned at the **Top** or **Bottom of the Author's Note** is added above or below the note text on its own line and travels with the note: the note's Position, Depth and Role decide where it goes. It is sent even when the note is empty, and when the Interval skips the note text for this reply.

---

## System prompts

Kept in `~/.config/tarpi/system-prompt.jsonl`, one JSON object per line (hand edits are fine):

```
{"id":"roleplay-simple","name":"Roleplay - Simple","content":"You are {{char}}. ...","post_history":"","active":true}
```

`id` is a short file-name-like id; `name` what the window shows; `content` the prompt; `post_history` post-history instructions; `"active": true` marks the one in use (only one line has it). The prompt in use fills `{{system}}` in the context template. With none saved or chosen, the system prompt is empty (the card's own system prompt and post-history instructions still apply). `{{char}}`, `{{user}}` and other macros work. A card's own system prompt still replaces the prompt in use (`{{original}}` inside it stands for the prompt in use).

**Using `/system`.** While a file RP preset is active, `/system` is off (the preset owns the system prompt; switch presets in `/presets`). The built-in `none` preset does not switch it off. Otherwise a window lists every system prompt by name with a preview; the one in use is marked `(current)`. Pick with ↑/↓ then Enter (or click); Esc closes.

- `+ new system prompt` opens a form (name, prompt, post-history instructions). Ctrl+S saves, Esc cancels. **A new prompt is not switched on by itself: pick it in the window.**
- `e` edits one; `d` deletes it (asks `y`; the one in use can't be deleted).

---

## RP presets

An RP preset is a SillyTavern Chat-Completion preset file (like Voyage): ordered prompt blocks plus sampler settings. Import it once, activate it, and every reply is built from its blocks instead of the story string.

Presets are plain JSON files in `~/.config/tarpi/presets/` (`<name>.json`, in SillyTavern's own shape — hand edits are fine), plus `presets/active` naming the one in use. Importing is local only.

**Importing.** `/import <file>`. The name comes from the file name. Importing the same file twice is safe (identical presets are skipped; `--overwrite` replaces by name). `tarpi import-st` copies a server's presets the same way. Files over 4 MiB or with over 512 prompt blocks are refused; oddities (unknown fields, mistyped values) are kept with defaults and listed in the lint tab of the preset's edit window.

**Activating.** `/presets` → pick one → Enter. With no preset chosen, the classic prompt is used. `none` heads the list: tarpi's built-in default preset (the classic prompt's pieces as marker blocks: `main`, the card markers, `dialogueExamples`, `chatHistory`, `jailbreak`), synthesized in code, editable like any preset (edits kept in `presets/none.json`), never deletable. The choice applies from the next reply and is re-read before every reply; hand edits take effect on the next message. Deleting the active preset is refused.

In `/presets`, Enter activates the chosen preset; `d` deletes it (not `none`). `e` opens its edit session, four pages as tabs:

- **preset** — name, whether samplers apply on activation, format strings (world-info, scenario, personality, new-chat/example prompts, continue prompt, impersonation prompt).
- **blocks** — toggle blocks (Space), edit a block's text / role / position / depth / injection order / triggers (Enter), move blocks (Ctrl+↑/↓), add (`a`), delete (`d`, asks `y`; markers can't be deleted), filter with `/`, switch `prompt_order` group with `[` / `]` (global, default, per-character, custom ids; the header shows the selected group), or press `c` to create/switch to a copy of the order for the active chat character. Cards created natively get a stable numeric prompt-order id derived from the card file/name (ST imports use the server character index). The block form's **Triggers** row takes comma-separated SillyTavern modes (`normal`, `continue`, `impersonate`, `swipe`, `regenerate`, `quiet`; `all` clears them). Unknown trigger names are lint-noted and skipped, non-numeric `prompt_order` character ids are preserved and lint-noted, and the variables/lint pages use the active character's order.
- **variables** — current values; Space flips one.
- **lint** — notes.

Tab / Shift+Tab and ←/→ (`h` / `l`) switch pages (on the blocks / variables / lint pages, `1`–`4` also switch; on the form page in NORMAL mode digits switch, in INSERT they type). Showing a blocks / variables / lint page activates the preset being edited first; unsaved form edits are kept. Esc goes back to the form page; Esc again leaves (with the discard guard).

**How a preset builds the prompt.** Blocks run in the preset's `prompt_order` (the global order; a matching per-character `prompt_order` group is used for the active character — imported cards use the server list index stored in `data.extensions.tarpi_character_id`, native cards a stable id derived from their file/name). Stock markers are filled from your data:

- `main` and `jailbreak` from the preset's own text, falling back to your `/system` prompt and then the card's own system prompt / post-history instructions only when the preset's block is empty.
- `charDescription`, `charPersonality`, `scenario`, `personaDescription` from the card and persona.
- `worldInfoBefore` / `worldInfoAfter` from lorebooks, wrapped in `wi_format`.
- `dialogueExamples` from the card's example dialogue.
- `chatHistory` is the chat itself.

Blocks marked for depth injection land in the history at their depth and role, alongside the Author's Note and friends. Blocks after the history (like Voyage's "Rules recall") stay after it, before the cue. `{{macro}}` substitution works as everywhere, plus preset variables: `{{ .setting_x = 1 }}` sets one, `{{if .setting_x}}…{{else}}…{{/if}}` (also `{{if !.x}}`, `{{setvar::x::v}}`, `{{getvar::x}}`, `{{incvar::x}}`) tests it, in block order. A Variables block sets defaults, option blocks override, rules test. History messages can read variables but their assignments are discarded.

The story string and `/formatting`'s context template are not used while a preset is active (the instruct template still is, on text backends). An empty `main` or `jailbreak` still falls back to `/system`; `/system` itself is off while a file preset is active (the built-in `none` doesn't switch it off — its empty `main` is what `/system` fills). `/prompt` shows the evaluated prompt and its title names the preset.

**Block injection triggers.** A block's empty `injection_trigger` means every generation; otherwise it is included only when its list contains the current mode (`normal`, `continue`, `impersonate`, `swipe`, `regenerate` or `quiet`; whitespace around values is ignored). `/regen` and `/swipe` are distinct (tarpi threads the mode through the prompt build), and unknown trigger values are skipped with a lint warning. `/summarize` is tarpi's quiet generation path: it evaluates and includes `quiet`-triggered preset blocks (as system context on chat connections or prepended text on text completions) without bringing in the roleplay card prompt.

**Media inlining.** `media_inlining` (default true in SillyTavern presets) turns `![alt](src)` and `<img src=...>` references in chat/card/prompt text into multimodal content parts for chat-completion connections: OpenAI-compatible `image_url` parts, Anthropic base64 `image` blocks and Gemini `inlineData` parts. Each connection has an **Image input (vision)** toggle under `/api` (off by default; turn it on for a vision-capable model; Cohere and text-completion connections never inline images) — when off, media stays as markdown text with a warning. `data:` URIs need no network; local file paths are read only from trusted user chat messages (never from card, lorebook or preset text; use `/image` or paste a path/URL to attach one) and remote http(s) images are fetched only when the preset's `request_images` is `true` (off by default). Remote prefetch checks active sources only and refuses private/loopback/link-local hosts and redirects. At most 8 images per request, 5 MB each and 16 MB total are inlined, allocated newest-first so recent pictures win; other references stay as text with a warning. The prompt shows `[image: alt]` placeholders and each attached image adds a 256-token estimate to `/prompt` and the status token count. Pasting an image path/URL or using `/image` builds the markdown attachment for the draft.

**Samplers.** Activating a preset also writes its sampler fields (`temperature`, `top_p`, `top_k`, `top_a`, `min_p`, `typical_p`, repetition / frequency / presence penalties, `seed`, `openai_max_context`, `openai_max_tokens`, `stream_openai`) into the *active* connection (`/api`), snapped to that kind's ranges; the status line says how many were set, clamped or dropped (full notes in the lint tab). Turn it off with **Apply samplers on activation** in the preset's form. Fields with no home on a kind (`n`, a named logit-bias preset, `verbosity` with no extras bucket) are reported as dropped, never silently sent. On Chat completions and OpenRouter connections, a preset's `reasoning_effort` (when not `auto`) sets that connection's *Reasoning effort*; elsewhere `reasoning_effort` / `verbosity` (when not `auto`) and an embedded `logit_bias` are merged into *Extra request fields*. The `/api` heading shows `· samplers by preset <name>` until you change a sampler by hand. Switching the preset off does not undo sampler values.

**Continue, empty sends, impersonate.** With a preset, `/continue` follows its `continue_prefill` / `continue_nudge_prompt` / `continue_postfix`; an actual empty send or `/next` when the last message is the character's uses `send_if_empty` when set (on chat completions, a blank `send_if_empty` falls back to a short continuation cue so the request ends with a user turn). Regenerating or swiping a reply whose earlier kept history still ends on the character's message (for example the reply to an empty send) uses the same cue, including with a nudge. `/prompt` previews do not add that synthetic empty-send cue, and when it is sent it comes last after depth-based lore/notes, which stay placed against the real chat history; a chat with no history yet gets `new_chat_prompt`. `/impersonate` streams your next message into the input box (nothing is saved to the chat; a failure puts your previous draft back). The active preset's impersonation prompt is used when it has one, else a built-in default.

**Reasoning / thoughts.** Under a preset, reasoning is separated from the reply: chat backends' reasoning deltas and `...` spans on text backends are stored on the message. **Thinking blocks** in `/formatting` (Display): `hidden`, `collapsed` (default: a `▸ thinking…` header) or `expanded` (dimmed above the reply). Click a header to fold it. Reasoning never becomes part of the sent history. Without a preset, ` thinking` text stays ordinary reply text.

**Regex scripts.** A preset's `regex_scripts` run locally. Display scripts (the usual kind — Voyage's tracker cards and dialogue colour) transform what you *see*, never the stored chat: `<details>` cards render as dimmed blocks, `<font color>` dialogue is coloured, `<style>` is dropped. `promptOnly` scripts transform history / lore text before it is sent. Everything is capped (pattern/input/replacement sizes, a time budget for lookaround/backreference patterns, quantifier bounds — a `[\s\S]{0,30000}`-style span is refused up front). A script that can't compile is turned off with a lint note; one that keeps missing its time budget is switched off for the session. **Preset display** in `/formatting` (Display) switches between `native` (rendered) and `raw` (the model's text as-is).

**Limits.** Prompt-manager per-character orders beyond the global/default and numeric per-character `prompt_order` groups are kept in the file and lint-noted as ignored; non-numeric `character_id` groups are preserved and skipped. Media inlining is not applied on text-completion connections or Cohere. A preset's `function_calling` flag is noted but tarpi runs its own built-in tools on chat-completion connections (`config.yaml` `tools:`); web search stays off. Block injection triggers support all SillyTavern modes (`normal`, `continue`, `impersonate`, `swipe`, `regenerate`, `quiet`; empty means all) and can be edited in the block form; unknown values are lint-noted and skipped.

---

## Characters

### Character window

`/char` opens the whole card: file, name, description, personality, scenario, first message, example dialogue, system prompt, post-history instructions, every alternate greeting and the Character's note. Text is raw card text (`{{char}}` / `{{user}}` stay as they are).

Every field except the card file is editable, including the name. Renaming writes the new name to the card (card file and chat folder names stay). The name is one line and can't be empty. It opens at the top of Name in NORMAL mode when vim modes are on (`i` to type). Field titles highlight with the cursor; the window scrolls to follow.

The **Character's note** (SillyTavern's depth prompt, `extensions.depth_prompt`) has its own screen, opened with Enter on its row: the text, plus **Depth** (`0` = after the last message) and **Role** (`system`, `user`, `assistant`). ←/→ (or `h` / `l`) change depth and role, digits type the depth, ↑/↓ move, a click on the left or right half of a row steps. Ctrl+S or `s` saves to the card; Esc returns. It is sent with every reply, independent of the chat's Author's Note; empty text sends nothing.

**Comments.** Card text fields (description, personality, scenario, first message, example dialogue, system prompt, post-history instructions, alternate greetings and the Character's note) take `//` and `/* */` comments for notes the character should never say. `//` comments out the rest of the line, at line start or after a space (so `https://...` stays text). With vim modes, `gcc` toggles `//` on the current line (a count does that many lines), and `gc` in VISUAL mode comments the selection: `v` wraps it in `/* */`, `V` toggles `//` on its lines. `/* ... */` may span lines; an unclosed `/*` is not a comment (text after it is kept, the lone `/*` cut). Comments stay in the card file, drawn grey here, but are cut out before the prompt is built: a field holding only a comment counts as empty. Greetings are made without them. Name has no comments.

| Key / click | What it does |
| --- | --- |
| Tab | With `editor.spellcheck: true`: spelling suggestions for the word at the cursor (does not jump fields). |
| Up / Down | Move a row. Past the first / last row of a field, go to the previous / next field. |
| Enter | New line inside the field. |
| Click / tap on a field | Put the cursor there. |
| `gg` / `G` (NORMAL mode) | First line of the first field / last line of the last field of the window. |
| Left, Right, Home, End, Ctrl+A / E, Backspace, Delete, PgUp / PgDn | As in a text box. |
| Ctrl+U / Ctrl+D (NORMAL / VISUAL mode) | Half a window up / down; at a field edge, into the previous / next field. |
| Mouse wheel | Scroll the window. |
| Ctrl+S, `:w`, **Save** | Write changed fields to the card file. The window stays open. |
| `:wq` or `:x` | Save, then close. |
| `:q` / `:q!` | Close; `:q` refuses with unsaved changes, `:q!` discards them and closes. |
| Esc, **Cancel** | Close without saving. |

Ctrl+S / `:w` / Save in `/persona`, `/system`, `/note` and `/config` likewise only save; `:wq` saves and closes. A new persona or system prompt is created by the first save.

Each field uses the same editor as the chat box (vim modes included unless `editor.vim.enabled: false`): `qq` or Esc to NORMAL, `i a I A o O` to INSERT, all motions, operators, VISUAL mode and `:%s/find/new/`. Find/replace only touches the field you are in. In NORMAL mode, `j` / `k` on the last / first row of a field move to the next / previous field. Esc in INSERT goes to NORMAL; Esc in NORMAL closes the window (with unsaved changes it asks once more).

**Saving.** Only changed fields are written. Alternate greetings are saved as one list (an emptied greeting is dropped). A failed save keeps the window open with the error in the status line. Existing chats keep their messages; new chats use the saved card.

### Greetings and card save

While you edit the chat's first message, **Ctrl+S** (or the **Card save** button) writes the edit into the character card itself. tarpi finds which greeting you're looking at by matching its text against the card's first message and alternate greetings, so the right one is updated (`first_mes` or the matching greeting) even if swipes are in a different order. The status line says which one was saved. `{{char}}` / `{{user}}` (or `<BOT>` / `<USER>`) are put back if the original greeting used them.

**Save** / Enter only changes this chat; **Card save** changes the card for every future chat.

`/new-greeting` (`/ng`) opens a window to write a new alternate greeting: Enter (or **Save card**) adds it to the card and makes it the current swipe in this chat; Esc (or **Cancel**) discards it. Shift+Enter adds a line. `/del-greeting` (`/dg`) deletes the greeting that is showing (asks first).

### Importing characters

```
/import tarpi.png                                    # V2/V3 card PNG
/import ~/Downloads/tarpi.json                       # card JSON (V1, V2, V3, Pygmalion)
/import /path with spaces/tarpi.png                  # quotes or \ before spaces also work
/import https://chub.ai/characters/<creator>/<name>  # chub.ai (also characterhub.org)
/import https://pygmalion.chat/character/<id>        # pygmalion.chat
/import https://example.com/cards/tarpi.png          # direct link to a card .png / .json
/import {"name": "Tarpi", ...}                       # JSON given directly
```

Paths are read like a shell: `~` is your home folder, a relative path starts from where tarpi was started, and quotes, `\ ` and `file://` links are understood. `/import` with nothing after it shows what it takes. Tab after `/import ` browses (see [Path menu](#path-menu)).

The card is saved into `~/.config/tarpi/characters/` as it came (PNG stays PNG, JSON stays JSON), named after the character: `Tarpi.png`, or `Tarpi-1.png` when that name is taken. Before saving, tarpi checks that the input is a card (a PNG with an embedded `chara` / `ccv3` chunk, or JSON with `spec`, `name` or `char_name`).

**A name that is taken.** Another character already has the card's name → a small window asks:

- **Import** (Enter or `i`) imports under the next free numbered name (`Tarpi-1`, ...) and puts the number in the card's name too, so `/chars` shows `Tarpi` and `Tarpi-1`. If the card carries a lorebook, it is copied and linked to the new character under the next free name too.
- **Cancel** (Esc, `c`, `q`, or a click) imports nothing.
- ←/→, Tab or `h` / `l` move between the buttons. If another window is open when the import finishes, the question waits.

**Links.** chub.ai / characterhub.org and pygmalion.chat links are fetched directly by tarpi (chub: card PNG on its image host, then its download endpoints; pygmalion: its export endpoint). Any other http(s) link is treated as a direct link to a card file (up to 50 MB; file type detected from content). If every attempt fails, each reason is listed. **Downloading the card PNG in a browser and importing the file always works.** Lorebook links are refused.

**While it runs.** The import runs in the background: the status row shows `importing… 5s` and you can keep chatting. When done it says `imported "Tarpi" (Tarpi.png)`, and `/chars` lists it. One import runs at a time; leaving the chat cancels a download still in progress. Before a chat is open, `/import` is not available (the default `Tarpi` character gives you one to open `/import` from).

**With `tarpi connect`,** the characters folder is the local copy of the server's data; `/import` changes that copy and the sync passes it on at once. The server log shows `imported character ...` / `deleted ...`; other devices get it at their next sync. Two devices importing the same new name at once end in a conflict: newer wins, older kept beside it.

### Deleting characters

`/chars` → `d` on a character → it asks `Delete 'Tarpi' and its chats? y = yes, other = no`. **Only `y` says yes; Enter does not.** The card file and the character's folder in `chats/` (including `_before-summary` copies) are deleted. The list stays open with a note (`deleted Tarpi and its 3 chats`).

Deleting the character you are chatting with stops the reply being written, deletes everything and returns to the `choose a character` window. If it was the only character, the default one is written and offered. In a `/one-shot` chat a running reply can't be stopped, so the open character can't be deleted until it's done. **This cannot be undone.** With `tarpi connect`, the deletion propagates; a file changed on another side in the meantime is never deleted.

### Copying from SillyTavern

`tarpi import-st <url>` copies everything from a SillyTavern server that needs no login (the default single-user setup; accounts and basic auth are not supported). It only reads from the server.

```
tarpi import-st http://127.0.0.1:8000
tarpi import-st http://127.0.0.1:8000 --overwrite
```

- **Personas** (name, title, description, position, depth, role, lorebook; no pictures) go into `persona/`. Name clashes get `name-2.yaml`, etc. An identical persona (same name, title and description) is skipped, so rerunning is safe. `--overwrite` / `-o` replaces the one with the same name and title. If you have not chosen a persona yet, the server's active one becomes yours.
- **System prompts** (the server's presets plus the one it has switched on) go into `system-prompt.jsonl` the same way: identical ones skipped, `--overwrite` replaces by name, otherwise `name-2`; the active one becomes yours if none chosen yet.
- **Characters** are copied into `characters/` as card PNGs with the same file name. An existing character is skipped (`--overwrite` replaces it).
- **Chats** are copied into `chats/`. An existing chat is kept (`--overwrite` replaces it).
- **RP presets** are copied into `presets/` the same way.

---

## Lorebooks

A lorebook is a set of notes added to the prompt only when certain words come up in the chat. A card's own lorebook (`character_book` in V2 / V3 cards) works as it does in SillyTavern; importing the card is all it takes.

Before every reply, the latest messages (`scan_depth`, 4 when unset) are searched for each entry's keys, and matching entries are added to the prompt.

- **Keys.** An entry is on when one of its `keys` appears in those messages, ignoring case unless case sensitive. A `constant` entry is always on. A selective entry with `secondary_keys` looks at those too, per its *Secondary logic* (SillyTavern's `selectiveLogic` in `extensions`): needs any one (default), needs every one, blocked if any appears, or blocked if all appear (fires when only some do). In `/lore` this is the *Secondary logic* row; off ignores secondary keys. Keys are plain text or SillyTavern regex keys `/pattern/flags` (`i`, `m`, `s`; `g` / `u` are accepted and ignored; an invalid pattern falls back to plain text), and `matchWholeWords` limits one-word plain keys to whole words. A key with a comma in it (including inside a regex) stays one key. Each entry scans the book's `scan_depth` latest messages, or its own `scanDepth` when set.
- **Probability and timing.** `useProbability` rolls `probability` percent when an entry would otherwise activate (`0` never, `100` always), before inclusion-group resolution, so a failed roll leaves the other group members eligible; a later recursive pass can roll again. `delay` keeps an entry off until the chat has at least that many messages. `sticky` keeps a triggered entry active for that many further messages without its key and skips the probability roll; `cooldown` blocks it for that many messages after the sticky window ends. The timed state is kept per chat in `chat_metadata` (including timers started on an empty chat); `/prompt` previews never change it.
- **Inclusion groups.** Entries sharing a name in `group` compete and only one activates. With `groupOverride`, the highest `insertion_order` wins; otherwise `groupWeight` gives weighted random odds. `useGroupScoring` first keeps only members with the most matched keys.
- **Recursion.** Activated entries' text is scanned too, so they can trigger further entries (bounded so cyclic entries stop). `excludeRecursion` keeps an entry from being activated by another entry's text; `preventRecursion` stops its text from triggering others; `delayUntilRecursion` activates it only during a recursive pass.
- **Triggers and filters.** `triggers` limits an entry to generation types (`normal`, `continue`, `impersonate`, `regenerate`, `swipe`, `quiet`; empty or missing means any; surrounding whitespace is ignored). Trigger matching is the same exact mode check for lorebooks and preset blocks, so `/regen` and `/swipe` are distinct and `normal` is ordinary generation only. `characterFilter` limits entries by character names, card tags and persona names with SillyTavern's One of / Required / Excluded modes (including the legacy `isExclude` shape); `/lore` keeps the card tags.
- **Where it goes.** `before_char` fills `{{wiBefore}}` of the story string, `after_char` fills `{{wiAfter}}`. A template without them leaves lore out. An entry set to "at depth" goes into the chat like the Author's Note, with its depth and role. SillyTavern's Author's Note and example-message positions count as before / after; an entry that came with one keeps its number when saved or exported until you change its position.
- **Matching.** Curly quotes count as straight ones, and any run of spaces or line breaks counts as one space, so `Jack's` finds `Jack’s` and `Silver Tower` finds `silver\ntower`.
- **Order.** Entries go in by `insertion_order`, lowest first. With a `token_budget`, the highest orders are tried first and kept while they fit; an entry that no longer fits is skipped and smaller ones after it still get their turn (token counts are the `chars_per_token` estimate). An entry bigger than the whole budget is never used; `/lore` says so on save. A book with no `token_budget` (0) is held to a quarter of the room the prompt has (*Context size* minus reply length), shared by all such books, so lore can't push the chat out of context; set a budget to choose your own. Identical text in the same place is sent only once, even from two books. The token count at the bottom follows the same budget.
- **Text.** `{{char}}`, `{{user}}` and other macros work inside entries. `/prompt` shows what was added for the next reply.
- **Editing a card's book.** `/lore` does not change a card. Edit the card in SillyTavern, or the `character_book` in the card's file. The card is read when the chat opens; `/char` and Card save keep the book as it is. To work on it in tarpi, copy it into your own lorebook with `c` in `/lore`.

**Asked on import.** When `/import` adds a card with a lorebook, a small window asks whether to import it and link it to the character.

- **Yes** (Enter or `y`) copies the book into your own lorebooks and puts the character in its *On for* list, so it is on for that character right away.
- **No** (Esc, `n`, `q`) leaves it; `c` in `/lore` copies it later. ←/→, Tab or `h` / `l` move between the buttons.
- Not asked when you already have a copy of this card's lorebook. A copy remembers its character, so a same-named book from another character doesn't count (older copies without that memory are recognised by name).
- A copy or imported book whose name is taken gets the next free number: `Lorebook-1`, `Lorebook-2`, ...
- While a copy of a character's own book is on for that character, the card's own book is left out of the prompt, so entries aren't sent twice.
- A copy stays as it is even if the card's own book changes later. `/lore` marks such a copy `(card changed)` and `/import` says so when re-importing the card. To take over the card's version, delete the copy (`d`) and copy the card's book again (`c`).

### The /lore manager

`/lore` manages tarpi's own lorebooks, one file each in `~/.config/tarpi/lorebooks/` (a V2 `character_book` plus a small `extensions.tarpi` block, readable by other tools). They work like a card's book, with the same keys, positions, order and budget, and are used together with the card's. Saved books apply from the next reply. When lorebook embeddings are enabled in `/embedding`, the `/lore` header shows `embeddings on` (or `embeddings setup incomplete` when the selected connection is incomplete); keyword keys remain active alongside embeddings.

Three screens: the book list, a book (settings and entries), and an entry.

- **Book list:** `n` new · `c` copy the lorebook inside one of your characters (already-copied ones aren't listed) · Space switches the book `[x]` / `[ ]` (off = never used) · `D` duplicate (the copy starts on for nobody) · `x` / `X` export (V2 / SillyTavern; a folder gets `<book>.json`, existing files are never overwritten) · `d` delete.
- **Book settings:** *On for every chat* (Space or ←/→), *On for*, *Scan depth*, *Token budget*. **On for** opens a list of all characters with a switch each (Enter or Space toggles, Esc closes); ←/→ adds or removes the character of the current chat. A character that no longer has a card stays in the list ("no such card") so it can be removed.
- **Entries:** `n` add (opens empty; Enter on *Keys* or *Text* fills them in), Space toggles on/off, `D` duplicates, `d` deletes. Basic rows are Title, Keys, Secondary keys, *Secondary logic*, *Always on*, *Case sensitive*, *Whole words*, Position, Depth and Role (only for an entry in the chat), Order and Text. Advanced rows cover per-entry *Entry scan depth* (empty = book), *Probability %* / *Use probability*, *Sticky* / *Cooldown* / *Delay*, *Inclusion groups* / *Group override* / *Group weight* / *Group scoring*, *Exclude recursion* / *Prevent recursion* / *Delay until recursion*, *Triggers*, *Character filter* (JSON), *Ignore budget* and *Vectorized*.
- **Keys:** comma-separated. A key containing a comma is shown and typed in quotes: `"Smith, John", dragon` (double a quote inside). Spaces inside a key are kept.
- **File names:** any `*.json` file in the folder, whatever its name. A name that can't be used (starts with `.`, contains `/`, `\` or `:`) is listed as a problem at the top of the list.
- **Changed elsewhere:** `/lore` works on the file as it is on disk. A book another device deleted can't be opened or switched; a save is refused instead of bringing it back.
- **Values:** rows shown as `‹ value ›` (Scan depth, Token budget, Position, Depth, Role, Order) change with ←/→ (Scan depth and Depth by 1, Token budget by 100, Order by 10). Enter on a number lets you type one.
- **Saving:** `s` saves, `u` undoes the last change, `q` goes back (asks about unsaved changes).
- **Spelling:** with `editor.spellcheck: true`, a book's Description and an entry's Text are checked (Tab opens suggestions, as in the chat box). Titles and keys are not. Words of the book's name, entry titles and keys, character names and persona names count as spelled right.

**Editing and import.** Number fields only take digits (Order also a leading `-`). Every World Info option tarpi honors (including `ignoreBudget` and `vectorized`) is editable in the entry form, saved and exported (including `x` / `X` and SillyTavern World Info export). `vectorized` controls whether an entry is eligible for tarpi's embedding matching; tarpi uses its own `/embedding` connection rather than reading SillyTavern's external vector store. Triggers are validated against the SillyTavern mode names; `characterFilter` takes a SillyTavern JSON object (empty or `off` clears it).

---

## Embedding setup

`/embedding` (or `/embed`) is the embedding connection manager. There are no tabs. Like `/api`, the layout responds to the terminal width: on wide terminals the **Connections** list (the saved **Api**/**Local** connections, then `+ new` last) sits in a left column beside **Lorebooks** and **Vector memory**; on narrow terminals the connections become a stacked segment bar on top of the form. Connection settings stay in the **Edit connection** modal (`e` on a connection, or Enter while the connections list has focus). **Tab** switches keyboard focus between the Connections list/bar and the rest of the form (like `/api`) and is the only way across: arrows, Home/End and paging stay inside the focused area and clamp at its ends, so ↓ from the last connection lands on `+ new` and never spills into Lorebooks, while ↑ from the first form field stays put. With the list focused, ↑/↓ (and ←/→) move only among the connections and `+ new` — on the narrow stacked bar they navigate the segment grid spatially, wrapping at the edges. Rows save immediately to `~/.config/tarpi/embeddings.yaml` (shared by `serve` / `connect` with the `system` item).

- **Connections group:** `+ new` (the last entry of the Connections list, selectable with ↑/↓ and Enter, or press `n` anywhere to open the kind picker) adds a uniquely named **Api** or **Local** connection (`API`, `API 2`, `Local`, `Local 2`, …). Moving onto an existing connection row selects it (rows show only the connection name, no kind tag) and shows the `e edit · d delete · t test` hint only while a connection row is selected; press **`e`** on it to open the **Edit connection** modal with **Name** and its kind fields (**URL**, **API key**, **Model** for Api; **Model file** and **Status** for Local) — ↑/↓ select a highlighted field, Enter edits text, Esc closes. A connection text field (**Name**, **URL**, **API key**, **Model**, **Model file**) opens in INSERT mode with the cursor at the very end even when the vim modes are on, ready to append (Esc reaches NORMAL mode as usual). Choosing a kind for a new connection opens the same **Edit connection** modal immediately. `d` deletes the selected connection after confirmation (scopes that used it move to the first remaining connection, or to none when empty). Connections have a stable id and unique display **Name**. **Api** connections have **URL** (an OpenAI-compatible embeddings base URL such as `http://127.0.0.1:8081/v1`, resolved to `/v1/embeddings`, or a full `/embeddings` endpoint), optional **API key** (bearer token) and **Model** (the model name sent in the request). **Local** connections have **Model file**: a path to a user-supplied `.m2v` Model2Vec model file (`~` expands to your home directory). tarpi never downloads models; **Status** shows `ready · <dims> dims · <size> MiB` or a path/header error, using a cheap cached metadata + header check while editing (the full layout and CRC checksum are verified once when the model is first loaded or tested, and a load error is then shown in **Status** too). A Local connection needs no URL, API key or model name.
- **`< >` connection selectors:** the **Lorebooks** and **Vector memory** groups each have one `< >` selector that cycles only through the added connections (Left / Right, wrapping; no manual input). The selector shows the added connection's name (no kind tag); when at least one connection exists it also includes `off` (no connection for that scope), and when none exists it shows `none`. Every prompt and cache entry is scoped by the selected connection, backend kind, model/path, role, prefix and input type, so switching a selector never mixes vectors.
- **Lorebooks group:** *Enabled* switches semantic matching on; *Connection* picks the Api/Local connection with `< >`. *Query* chooses **Latest message** (default: the latest non-system chat message; `/continue` uses the assistant message being continued, and an empty send uses the last character message) or **Recent window** (the previous scan-depth window fallback). *Prefixes* auto-detects known model families for Api connections (E5 `query:`/`passage:`, Nomic `search_query:`/`search_document:`, Qwen3's query instruction; none for BGE-M3/OpenAI and none for Local), can be turned *Off*, or set to *Custom* with the *Query prefix* / *Entry prefix* rows. *Input type* auto-sends the provider's query/document type on OpenRouter (`search_query`/`search_document` for Cohere, Gemini and Voyage; `query`/`document` for Perplexity v2), or can be forced *On* / *Off*; it is not used by Local. *Min score (%)* is the absolute cosine cutoff (0 disables absolute matching); *Relative margin (%)* at 0 uses *Min score*, and above 0 anchors on each book's best entry and accepts entries within that many points of it (ignoring *Min score*); *Max extra entries* caps semantic-only additions per book; *Timeout (ms)* caps one API request and is not used by Local.
- **Vector memory group:** *Use embeddings* (on by default) switches `/memory` recall between semantic embeddings and its offline word matching, independently of Lorebooks *Enabled*. Unlike lorebook keys + embeddings, the two memory matchers are never combined: when embeddings run they replace word matching, and word matching is used only as the fallback when embeddings are off, incomplete, unavailable, or fail. *Connection* picks the memory connection with its own `< >` selector (it can be the same connection as Lorebooks or a different Api/Local one). *Timeout (ms)* is the memory request timeout, independent of the Lorebooks timeout and not used by Local. *Results*, *Skip*, *Match*, *Depth*, *Role* and *Template* stay in `/memory`. `/lore` shows `embeddings on` in its header when lorebook embeddings are enabled, and `/memory` shows the active recall mode and connection; the `/embedding` header status reports both lorebooks and memory status (`embeddings on`, `keyword keys only`, `word matching` or `setup incomplete`).
- **Testing (`t`):** tests the connection selected by the focused row — the highlighted connection when a Connections row/`+ new` is selected, the connection of the Lorebooks group when a Lorebooks row is selected, or the connection of the Vector memory group when a memory row is selected — using the current chat's semantic query and active lorebooks. The report shows vector dimensions/time, the query, the current threshold/cutoff, and the top entry scores (entries that would match are marked `*`); a bad key, URL, missing/invalid `.m2v` file or unsupported dimensions is reported as an error instead of silently falling back. Esc/Enter closes the report, `t` tests again.
- **Line editing:** Left / Right changes values and cycles selectors; Enter toggles switches, cycles selectors/options, or opens a text/number editor for names, URLs, keys, model names, paths, prefixes and numbers. Text rows save immediately on accept; invalid values stay in the editor with an error note.

When enabled, active lorebooks' non-constant entries are embedded in batches and cached in memory by connection/backend + model/path + role + prefix + input type + final enriched/chunk text (Local entries also include the canonical model path and file identity/version, so replacing the `.m2v` file or using a path alias never reuses stale vectors); prompt query vectors are cached the same way so regenerations and swipes on the same message avoid another request, while `/prompt` builds its preview locally first, then refreshes it with embeddings in the background and caches the finished prompt for that state; `/embedding`'s `t` test always computes its query live. The cache shares vector arrays instead of copying them and evicts least-recently-used entries. Before embedding, an entry gets deterministic name macros resolved (`{{user}}`, `{{char}}`, `{{persona}}`), its title and keys prepended (e.g. `Luna — sister: ...`), and entries over 2,000 characters are split by lines/sentences into ~800-character chunks with ~15% overlap; the entry's score is its best chunk while the whole entry is still inserted when it fires. Each prompt embeds its semantic query once (see *Query* above); on a cache miss, document and query requests run together. Matching entries are added up to *Max extra entries* per book alongside entries that matched by key; the normal token budget and insertion order still apply. Vector memory uses its own selected connection and the shared cache: when `/memory` is on and *Use embeddings* is on, the older messages before *Skip* are embedded (long messages chunked the same way) and scored against the latest-two-message query with the Match threshold and Results limit from `/memory`; the word matcher is not also run, no match adds nothing, and a missing/invalid local model or failed request falls back to word matching for that prompt. If the endpoint/model is offline, times out, missing or returns bad data for lorebooks, the prompt uses keyword/constant entries only and the main chat's status row shows `embedding failed, using keywords only: ...` (like a token-count failure). Keyword matching remains active whether embeddings are on, off, or failing.

### Local embeddings (Model2Vec) and `tarpi m2v convert`

Local connections use the pure-Rust `m2v` runtime with a user-supplied `.m2v` v1 Model2Vec file; no Python, service, or ONNX Runtime is needed, and it compiles/runs on x86_64, aarch64 and 32-bit ARMv7 Linux/Termux. Supported local dimensions are 256, 384 and 512. `.m2v` v1 stores a WordPiece vocabulary up to 65,535 rows, and each input is pooled from up to 512 tokens. The loaded embedder is cached once per file (reloaded when the file's metadata changes), and embedding calls run in memory without per-call model or filesystem setup. On x86_64 the runtime uses AVX2+FMA, on aarch64 NEON, and on 32-bit ARMv7 it falls back to the portable scalar kernel (still sub-millisecond for short queries and ~12 MB RSS on the recommended 8M model).

To convert a local Model2Vec model directory (`model.safetensors`, `tokenizer.json`, optional `config.json`; download the model yourself — the command never touches the network) into a packed `.m2v`:

```
tarpi m2v convert <model-dir> <output.m2v> [--verify] [--split-camel] [--force]
```

If you clone a Hugging Face model repository with plain `git clone`, `model.safetensors` may be only a tiny Git LFS pointer stub (and `tokenizer.json`/`config.json` can be too) unless git-lfs is installed and has pulled the objects. The converter detects this and prints a clear Git LFS pointer error instead of a parse failure. Fetch the real file first, for example with `curl -L -o blink-8M/model.safetensors https://huggingface.co/minishlab/blink-8M/resolve/main/model.safetensors` (or `git lfs pull` where git-lfs is available); Termux needs no Python or git-lfs for that curl download.

Options: `--verify` reopens the produced file with `m2v`, checks that its tokenizer produces the expected source token IDs for the samples, and checks cosine parity against the source f32 table (failing if no known sample tokens could be checked); `--split-camel` enables camelCase/PascalCase splitting for code-oriented tokenizers; `--force` atomically overwrites an existing output path (without it, an existing file is never clobbered, including under a race). The command prints dimensions, vocabulary size, file size, CRC32 and (with `--verify`) sample parity. Only plain Model2Vec F32/F16 `embeddings` tensors with a WordPiece tokenizer are supported; unsupported dimensions, I8/other quantized dtypes, extra tensors, non-WordPiece/unsupported tokenizer normalizers or pre-tokenizers, and mismatched `config.json` (`normalize: false` or `hidden_dim`) are rejected with a clear error. Unknown/OOV tokens are skipped during pooling to match Model2Vec. The source safetensors file is memory-mapped and quantized row by row into the output buffer, so converting 512-d models works with modest RAM, including on 32-bit builds. Skip the converter for a pre-packed `.m2v`.

Recommended models (check each model card's license; tarpi does not fetch them):

**Laptop / desktop (x86_64, aarch64; ample RAM and disk):**

- [potion-retrieval-32M](https://huggingface.co/minishlab/potion-retrieval-32M) — 512-d high-recall retrieval; ~124 MB f32 source → ~32 MB `.m2v`.
- [potion-base-32M](https://huggingface.co/minishlab/potion-base-32M) — 512-d general-purpose; ~124 MB f32 source → ~32 MB `.m2v`.
- [blink-code-16M](https://huggingface.co/minishlab/blink-code-16M) — 256-d code/technical text; also pre-packed as `blink-code-16m-256.m2v` (17.9 MB) in [dataDaemon/m2v-models](https://huggingface.co/dataDaemon/m2v-models).
- [potion-base-8M](https://huggingface.co/minishlab/potion-base-8M) — 256-d balanced general model; ~30 MB f32 source → ~9 MB `.m2v`.

**ARM / Termux (ARMv7 and ARM64 phones, low RAM):**

- Prefer the pre-packed **`blink-8m-256.m2v`** (8.6 MB, 256-d, ~12 MB RSS, sub-millisecond embeddings even on 32-bit ARMv7) from [dataDaemon/m2v-models](https://huggingface.co/dataDaemon/m2v-models). Its raw source is [minishlab/blink-8M](https://huggingface.co/minishlab/blink-8M) (256-d, ~31 MB f32) if converting yourself.
- If it fits, `blink-code-16m-256.m2v` (17.9 MB) is the next-smallest pre-packed option. Avoid converting 124 MB f32 512-d models on-device unless you have RAM/swap headroom — convert on a laptop and copy the `.m2v` to the phone.

Example workflow: download the model files yourself into a local folder, run `tarpi m2v convert ~/Downloads/potion-retrieval-32M ~/models/potion-retrieval-32M.m2v --verify` (or copy a pre-packed `.m2v`), then in `/embedding` press `n` → **Local**, set **Model file** to that path, and choose the connection with the Lorebooks / Vector memory `< >` selectors. Press `t` to verify it loads and see dimensions/scores. Model files are not synced by `serve` / `connect`; each device needs its own local copy/path.
---

## Vector memory

When a chat gets long, tarpi can dig out old messages that match what you just said and add them to the prompt. Off by default. `/memory` opens a window of rows; change a row with ←/→ (or type digits on a number row), Ctrl+S saves (`:wq` saves and closes, Esc cancels).

| row | what it does | default |
| --- | --- | --- |
| Memory | on / off | off |
| Results | how many old messages come back (0–20) | 3 |
| Skip | the latest this-many messages aren't searched, because they're usually still in the prompt (the two messages your search is made of are never searched, so 0 and 1 act as 2) | 12 |
| Match | how alike a message must be to come back, in percent: higher is stricter | 15 |
| Depth | where memories go: this many messages from the end (0 = after the last) | 4 |
| Role | who the memory note is said by: `system`, `user` or `assistant` | system |
| Template | the text put into the prompt; `{{result}}` is where recalled messages go, one per line (macros like `{{char}}` and `{{user}}` work) | `[Relevant memories from earlier in this chat:` `{{result}}]` |

If the template has no `{{result}}`, the messages are added on a new line after it. An empty template is the default one.

**Reading the `/memory` window.** Its header shows the current recall mode: `embeddings on` when the selected embedding connection will be used, `word matching` when the offline matcher (or its fallback) will be used, `memory off` when the Memory row is off, and `embeddings incomplete` when *Use embeddings* is on without a complete connection. Two quiet lines under the header explain the active mode and connection name/kind (from the Vector memory `< >` selector), note that embeddings replace word matching (never combined), explain that *Match* is cosine similarity in embedding mode, and point to `/embedding` for changing the embedding setup. Saving reports the mode too (`vector memory saved (on - embeddings)` or `(on - word matching)`).

Settings live in `~/.config/tarpi/vector-memory.yaml` (shared by `serve` / `connect`). Deleting the file turns it off and restores defaults. There is no setting in `config.yaml`. The choice to use embeddings for memory lives in `embeddings.yaml` (`memory.enabled`, on by default) and is edited in the **Vector memory** group of `/embedding`; its own `< >` selector picks any added Api/Local connection (`memory.connection`), and `memory.timeout_ms` stays independent from the Lorebooks timeout. Legacy flat `embeddings.yaml` files with `url`/`model`/`memory_url`/`memory_use_lorebook` migrate automatically to connections and selectors on load.

Before each reply tarpi compares every message of the chat before the latest *Skip* ones with your latest two messages (plus any text being continued) and adds the best matches, in story order, as one note built from the Template. Each memory is cut at 600 characters. Nothing is stored: the chat file is the memory, and `/prompt` shows what was added (the local preview uses the offline word fallback first, then updates with embedding recall in the background and caches it). Only message text is compared, not who said it.

By default it matches with a hashed bag of words, offline, with no model and no download; when **Vector memory → Use embeddings** is on and its selected connection is complete, it instead uses that Api or Local embedding connection (shared with Lorebooks or its own, with the same cached vectors scoped by connection) with *Match* as the cosine cutoff. The two matchers alternate rather than combine; if the connection is off, incomplete, or fails, it falls back to the word match. In word mode a curly apostrophe counts as straight and `dragon's` counts as `dragon`, but it matches words, not meaning, so "car" does not find "automobile".

---

## Chats

Each chat is a `.jsonl` file in `~/.config/tarpi/chats/<Name>/<chat>.jsonl` (one folder per character, named like the card file without extension): a header line, then one message per line; unknown fields are kept. You can open, copy or back it up as plain text. A message's current text is in `mes`; its swipes are stored compactly in `tarpi_swipes` as diffs against `mes`, with a hash of the base text so hand-editing `mes` safely discards stale alternatives instead of reconstructing wrong text (standard SillyTavern `swipes` arrays are still read on load).

Saving refuses to overwrite a file another terminal changed in the meantime (`chat_metadata.integrity`); reopen tarpi to reload it. A chat open on two devices behaves like two terminals on one file: saving the stale copy is refused (`save refused ... Reopen tarpi`) and nothing is lost.

### Regeneration and nudges

`/regen <text>` rewrites the last reply with a direction for the model, e.g. `/regen she hesitates, then refuses` or `/regen shorter, more dialogue`. `/swipe <text>` takes a nudge the same way, for a new swipe instead of a replacement. `/next <text>` (`/n <text>`) asks the character for another reply without adding a message, like an empty send, with the same optional nudge.

- The nudge is added to that one prompt as the very last system message, right before the character's turn: `[Direction for <char>'s next reply: <text>]`. Macros like `{{user}}` work.
- It is **never saved** to the chat.
- The new reply replaces the old one and its swipes (for `/regen`).
- A plain `/regen` or Ctrl+R has no nudge; neither does a plain `/swipe`.
- A `/swipe` nudge steers that swipe only; swiping back to an older version shows it as it was.

### Summarizing a long chat

`/summarize` reads the whole chat and writes an in-depth summary: who is who and how they relate, events in order, every fact the story may depend on (names, places, objects, injuries, promises, secrets, decisions, feelings), what was said that matters, open plot threads, and the current situation in the last paragraph. The original chat is kept untouched.

The instructions it sends are yours to edit: `/summarize-prompt` (`/summ-prompt`) opens a full-screen editor on them — the built-in prompt until you save your own to `summarize-prompt.yaml` (shared by `serve` / `connect` like the other `system` files; deleting the file restores the default). `{{user}}` and `{{char}}` are filled in per request, and the chat part — plus, on later passes of a long chat, the summary so far and the merge instruction — is still added below your text, so the text to summarize is always sent. Type `:default` in the editor (or save an empty text) to restore the built-in prompt, Ctrl+S to save.

A summary branch is a separate view next to swipes and greetings. Every `/summarize` adds a new one:

- **branch 1** is the actual conversation.
- **branch 2, 3, ...** are summaries, oldest first. A summary branch shows just the summary as its first message (about a quarter of the tokens, aimed at 25% of the text's length, never more than a quarter of the *Context size*). Everything you say continues from it.

`/summarize` summarizes the branch that is showing and appends the result as a new branch at the end, which then shows. **Nothing is replaced.** The first message shows a cyan `summary branch 1/3` counter. Each branch keeps its own messages; the model only sees the branch showing.

While writing, nothing streams into the chat: the status row says `summarizing…` (with `part 2/4` for long chats), then the summary appears whole. **Esc stops it and changes nothing.**

**Switching branches** (empty box, not editing): **Ctrl+Left** / **Ctrl+Right**, wrapping, or tap / click the left / right half of the `summary branch n/m` counter. Plain Left / Right still browse swipes and greetings.

**Deleting a branch.** `/deletebranch` (`/db`) deletes the branch showing and shows the one before it (the one after it if the first was deleted). With one branch left the chat is a normal chat again. It also deletes the newest `_before-summary` copy; when no branch remains, all of them. Works on branch 1 too. **Permanent.**

Details:

- The summary uses the active API connection, with its own settings: reply length raised as needed, sampling made calm (low temperature, no DRY / XTC / penalties / dynamic temperature, no extra stop strings). Your saved connection is not changed. Card, system prompt and persona are not part of that request.
- A chat too large for one request (with its summary) is read in parts: each request gets the summary so far plus the next part. If *Context size* is too small even for that, `/summarize` says so and does nothing.
- Before changing anything, the full chat is saved as `<chat>_before-summary` (then `...2`, `...3`). It is a normal chat file, not listed by `/chats`, and removed by `/deletebranch`. If that copy can't be saved, nothing is changed.
- Branches are stored in the chat file inside the first message (`tarpi_branch`), so the file stays a normal `.jsonl`.
- `Ctrl+S` / **Card save** is not offered on the summary. Branched chats don't get the card's alternate greetings as swipes. `/undo` won't delete the first message of a branched chat.
- Needs at least three messages. Summaries are written by the model, so **read the result**; branch 1 and the saved copy still have everything.
- Chats summarized by older versions (summary as a second swipe of the first message) behave as normal chats; run `/summarize` again to get branches. Chats in the earlier two-branch format load as they are.

---

## Sharing between devices

tarpi can sync its shared files through two providers under the same `sync:` section: the existing `serve` / `connect` TCP provider and a Git repository provider (GitHub, GitLab, Codeberg, any self-hosted or bare Git remote). Both work alongside each other; neither replaces the other.

```yaml
sync:
  # Default provider for `tarpi connect`: server | git. Omitted: server.
  use: server
  # Existing serve / connect provider.
  server:
    serve_url: 192.168.1.20:7878   # host:port; the port may be left out for 7878
    clean_api_keys: true           # strip API keys from synced api/embeddings files
  # Optional Git repository storage provider.
  # git:
  #   remote: git@github.com:you/tarpi-data.git
  #   branch: main
  #   path: tarpi                 # optional subfolder in the repository
  #   items: [chat, api, formatting, system, config, preset]
  #   clean_api_keys: true        # false stores raw API keys in the repository (risky)
  #   auth: auto                  # auto | ssh | token | helper
  #   interval_secs: 60
```

`tarpi connect` uses the provider named by `sync.use:` (`server` when omitted). `tarpi connect --use server` and `tarpi connect --use git` override the choice for one run; `tarpi serve` is always the server provider's serving command. Existing flat `sync:` keys (`sync: { serve_url: ..., items: ... }`) and `sync: [items]` are still read as the `server` category.

### Setup for the server provider

**1. On the computer that keeps the data:**

```
tarpi serve
```

It prints an address, a port and a **token** (a password), and keeps running.

**2. On the other device**, add the server's address to `~/.config/tarpi/config.yaml`:

```yaml
sync:
  use: server
  server:
    serve_url: 192.168.1.20:7878   # host:port; the port may be left out for 7878
```

**3. On the other device**, first time only, with the token:

```
tarpi connect <token>
```

The token is remembered; afterwards just run `tarpi connect`.

### Options

```
tarpi serve                  # share on the network, port 7878
tarpi serve --local          # only this machine (e.g. through an SSH tunnel)
tarpi serve -p 9000          # another port
tarpi serve --new-token      # replace the token

tarpi connect <token>        # first time (the token is remembered)
tarpi connect                # uses sync: use:
tarpi connect --use server   # force the TCP server provider for this run
tarpi connect --use git      # force the Git repository provider for this run
tarpi connect --local-api    # keep this device's own API connection (server provider)
tarpi connect --migrate      # one-way: download what the chosen provider offers, then exit
```

`TARPI_TOKEN` can supply the token instead. `serve_url` is `host:port` (an old-style `http://` prefix is ignored). Without it, `connect` says it is missing.

### What is shared

**The server provider's serving machine chooses.** A connecting device syncs exactly what the server offers and cannot ask for more. On the serving machine, list kinds under `sync: server: items:` in `config.yaml` (or the legacy `sync: items:`):

```yaml
sync:
  server:
    items: [chat, api, formatting, system, config, preset]
```

(The whole section may be just `sync: [chat, api, system]`.) Left out, a server shares `chat`, `api` and `system`; the Git provider uses the same item names under `sync.git.items:` and the same legacy default. Both providers have a separate `clean_api_keys` option, default `true`: syncing `api.yaml` or `embeddings.yaml` sends the connections, URLs, models and settings but blanks every `api_key` / `*_api_key` field, preserving each device's own keys locally when pulling. Setting `clean_api_keys: false` stores raw API keys in the synced data/repository and is an explicit risky choice (the server and Git sync commands print a warning, and `git-sync --status` reports it). For the server provider the serving machine's `sync.server.clean_api_keys` governs and is advertised to connecting devices; for Git each device's `sync.git.clean_api_keys` governs its own sync.

| item | files | note |
| --- | --- | --- |
| `chat` | `chats/`, `characters/`, `lorebooks/`, `persona/` | the chats and everything they're made of, together |
| `api` | `api.yaml` | a client can keep its own with `--local-api`; API keys are cleaned by default (`clean_api_keys`) and local keys stay per device |
| `formatting` | `formatting.yaml` | the client then reads and writes the shared copy |
| `system` | `system-prompt.jsonl`, `vector-memory.yaml`, `embeddings.yaml`, `summarize-prompt.yaml` | system prompts, vector memory, embedding connection settings and the `/summarize` prompt (local `.m2v` files are per-device) |
| `config` | `config.yaml` | the client reads the shared settings once connected (its own `sync:` provider block still comes from its own file); Git stores the shared config without the machine-local `sync:` block and keeps the local block when pulling |
| `preset` | `presets/*.json` | RP preset files; the active preset is per machine and never shared |

`command_history`, `dictionary.txt` and the token are never shared. Narrowing the list later simply stops syncing those files; listing them again resumes.

### Git repository storage

The Git provider stores files in any Git repository — GitHub, GitLab, Codeberg, a self-hosted Gitea/Forgejo, or a bare repo reachable by `file://`, SSH or HTTPS. No working tree is checked out: tarpi keeps a bare cache and uses Git plumbing to fetch the branch, read the remote tree, transfer only changed blobs, and make one commit/push per round. Explicit commands (`tarpi git-sync`) sync this device's own `~/.config/tarpi` data and keep their cache under `~/.config/tarpi/remote/git/repo.git`. `tarpi connect --use git` works in its own copy under `~/.config/tarpi/remote/git-<hash>/` (one per remote/branch/path, with its cache beside it), like the server provider's copy, so a plain local session and a connected session never share their chat files. A fresh connect copy is seeded from local data only when the repository has no files in scope yet; otherwise the repository data wins and is pulled into the copy.

```yaml
sync:
  use: git
  git:
    remote: git@github.com:you/tarpi-data.git   # or https://gitlab.com/you/tarpi-data.git
    branch: main
    path: tarpi          # optional; omit to use the repository root
    items: [chat, api, formatting, system, config, preset]
    clean_api_keys: true # blank api_key fields in synced api/embeddings files (default)
    auth: auto           # auto uses system Git/SSH agent/credential helper
    # token_env: TARPI_GIT_TOKEN   # auth: token reads the token from this env var
    interval_secs: 60    # background auto-sync cadence; 0 disables the timer
```

- **API keys are cleaned by default.** `clean_api_keys: true` (the default) syncs `api.yaml` and `embeddings.yaml` with every `api_key` field blanked, so connection addresses/models/settings travel while each device keeps its own keys locally (pulling merges local keys back into the cleaned copy). Set `clean_api_keys: false` to sync raw API keys; `--status` reports `api keys: NOT cleaned` and sync warns. This option is separate from the same option under `sync.server.clean_api_keys: true` (where `serve` cleans API/embedding keys on the wire and each device keeps its own).
- **Authentication.** `auto` (default) lets system Git use the SSH agent or credential helper with terminal prompts disabled; `ssh` forces non-interactive SSH (`BatchMode`); `token` reads the token from the environment variable named by `token_env` (default `TARPI_GIT_TOKEN`) through a private askpass helper and never writes it to config or the repository; `helper` delegates to Git's credential helper. Embedded `user:password@` credentials in http(s) URLs are rejected. See [Getting a Git token](#getting-a-git-token) below.
- **Commands.**

```
tarpi git-sync --once       # one two-way sync round (default)
tarpi git-sync --pull       # one-way pull of remote changes into local data
tarpi git-sync --push       # one-way push of local changes to the remote
tarpi git-sync --status     # provider, branch, path, scope, API key cleaning, last commit/log
tarpi git-sync --migrate    # one-way download everything remote offers into ~/.config/tarpi
```

  `tarpi connect --use git` works on its separate remote copy, performs an initial sync and keeps syncing in the background while the chat runs. Quit does **not** run a final round: the loop stops (cancelling any round in flight) and anything unsynced — the last seconds' changes, or a first round that had not run yet — simply goes out at the next session, so quitting never waits on the network. Plain `tarpi` does not start Git sync at all — no startup round, no background rounds, and no final round on quit — and it reads/writes this device's own data, not a connect copy, so clearing a chat in a plain session cannot delete it from the repository. Run `tarpi connect --use git` for a synced session or `tarpi git-sync` for explicit rounds on the local data. `tarpi -l` does not sync either. Every git command is time-bounded (30 s network operations, 60 s local ones). Explicit `tarpi git-sync` commands always sync. When both `server` and `git` providers are configured and tarpi is run via `connect`, the two providers share a round lock and run one at a time, so overlapping scopes converge instead of racing.
- **Only changed data moves.** Unchanged files are not rehashed or transferred; the state cache remembers each local file's size/mtime/hash and the last remote tree, so starting with an unchanged remote only checks the remote head and stats local files (no file reads, `ls-tree`, or `git fetch` when the cached commit still matches). A no-op round makes no commit and does not rewrite the state file. A one-file change hashes, writes and pushes one blob and produces one commit. A subfolder `path:` leaves unrelated files in the repository untouched; a missing branch is created on first push.
- **Conflicts between devices** follow the same file-level rules as `serve` / `connect` (no line/message merge): only one side changed → that version wins; both changed the same path (or both created it) → newer wins by local mtime vs the last commit touching that path, ties go to the remote, and the loser is kept locally as `<file>.conflict-<time>` (never committed); modify vs delete keeps the modification; unchanged deletes propagate. A rejected non-fast-forward push is re-fetched, replanned and retried a bounded number of times (never force-pushed); auth/protected-branch errors fail immediately. If the local file changed after the scan, a pull/delete leaves it for the next round instead of overwriting it. Force-pushed/rewritten remote history is fetched into the cache and merged by tree content against the local base. Empty-remote/empty-local wipe guards, unreadable-file skipping and size limits match the server provider.
- **Shared `config.yaml`.** Syncing the `config` item never overwrites a device's own `sync:` provider definitions: Git commits `config.yaml` without the machine-local `sync:` block and merges that block back when pulling. `tarpi connect` with the server provider likewise overlays the local `sync:` section over a shared config copy.

#### Getting a Git token

For an HTTPS remote (`https://...`), create a token in the hosting service's settings, give it write access to the data repository, and copy it when it is shown (most services show it only once):

| Host | Where to create it | Permissions needed |
| --- | --- | --- |
| GitHub / GitHub Enterprise | **Settings → Developer settings → Personal access tokens → Fine-grained tokens → Generate new token** (or **Tokens (classic)**) | Fine-grained: select the data repository, **Contents: Read and write** (Metadata read-only is added automatically). Classic: `repo` for a private repository (`public_repo` for a public one). |
| GitLab / self-managed GitLab | **Preferences → Access Tokens → Add new token** (or a project/group access token with a role that can push) | `write_repository` (and `read_repository` if you prefer to list both). |
| Codeberg / Gitea / Forgejo | **Settings → Applications / Access Tokens** | Repository write permission (for example `write:repository`). |
| Self-hosted bare HTTP Git | your Git server's user/token settings | push/fetch access to the repository. |

Then configure the HTTPS URL and `auth: token`:

```yaml
sync:
  git:
    remote: https://github.com/you/tarpi-data.git
    auth: token
    # token_env: TARPI_GIT_TOKEN   # default; change to read another variable
```

Export the token in the environment where tarpi runs, not in `config.yaml`:

```bash
export TARPI_GIT_TOKEN=your_token_here   # GitHub, GitLab, Codeberg, etc.
tarpi git-sync --once                    # verify authentication once
```

If tarpi is started from a terminal, export it in your shell profile; if it is started by a service/launcher, add the environment variable there. The token is passed only to the Git child process through a private askpass helper; it is never written into config, the repository, or command-line arguments. The askpass helper sends `TARPI_GIT_USERNAME` if set (default `x-access-token`); on GitLab, `export TARPI_GIT_USERNAME=oauth2` is the usual HTTPS username.

**SSH instead of a token:** create an SSH key (`ssh-keygen -t ed25519`) and add its `.pub` file to the host's SSH keys page (GitHub **Settings → SSH and GPG keys**, GitLab **Preferences → SSH Keys**, or the host's equivalent), then use an SSH remote such as `git@github.com:you/tarpi-data.git` with `auth: auto` or `auth: ssh`. `auth: ssh` never prompts for a password or passphrase interactively, so use an unencrypted key or an ssh-agent.

#### Automatic sync flow

`sync.git.remote` is what enables Git sync; `sync.use: git` only makes `tarpi connect` choose Git as its primary provider. Once a remote is configured:

1. **At startup:** `tarpi connect --use git` (or plain `tarpi connect` with `sync.use: git`) prepares its own copy of the repository data under `~/.config/tarpi/remote/git-<hash>/` and runs an initial round before the chat opens; an initial sync failure stops `connect --use git`. If the repository has no scoped files yet, the fresh copy is seeded from local data; otherwise the repository is pulled and local plain-session deletions do not reach the repository. Plain `tarpi` runs no Git round at startup or in the background at all, and uses `~/.config/tarpi` directly. A connect chat keeps its copy if a round fails and retries in the background; a configuration/open error (such as a missing token variable) is printed and auto-sync stays off until it is fixed. If both `server` and `git` are configured and `connect` uses the server, the Git provider also runs alongside it for that connect session.
2. **While chatting (connect git sessions):** the scanner notices local saves and triggers a round after a short debounce (about 350 ms). The `interval_secs` timer (default `60`) also runs periodic rounds as a safety net; `0` disables only that timer, not the startup or change-triggered rounds. A round fetches branch/tree metadata, compares local files and remote blobs with the saved state, transfers only changed blobs, and commits/pushes only if something was uploaded. When both providers are configured, a shared round lock runs their rounds one at a time so their changes converge instead of racing.
3. **On quit (connect git sessions):** no final round. The background loop stops at once (cancelling any round in flight); changes made in the last seconds stay local and go out at the next session's first round.
4. **Manual control:** `tarpi git-sync --once` runs the same two-way round and exits; `--pull`, `--push`, `--status`, and `--migrate` do one-way/status/migration work. They are optional conveniences, not a required wrapper around the automatic flow.

### How serve works

- It does not open the chat screen. It prints the address and token, then answers requests until Ctrl+C.
- By default it listens on every interface; `--local` limits it to `127.0.0.1`.
- The token is made on first run and kept in `~/.config/tarpi/serve-token`.
- You can keep using tarpi on the serving machine as usual.
- It prints one line per thing connected devices do, with time and device address:

```
14:02:11  192.168.1.31  first sync: 3 downloaded, 1 uploaded
14:02:11  192.168.1.31  connected
14:02:13  192.168.1.31  opened chat Tarpi03 with Tarpi
14:05:40  192.168.1.31  updated chat Tarpi03 with Tarpi (uploaded)
14:06:02  192.168.1.31  switched to chat Tarpi01 with Tarpi
14:09:12  192.168.1.31  added character Tarpi (uploaded)
14:09:12  192.168.1.31  synced: 1 downloaded
14:11:48  192.168.1.31  left chat Tarpi01 with Tarpi
14:11:49  192.168.1.31  disconnected after 9m 38s
```

The server sees connections, uploads (`added` / `updated`), deletes, refused uploads (the file changed there meanwhile) and wrong tokens. The device reports the rest (chat opened / switched / left, new chat, character switch, sync results) over the same connection. Nothing is printed on the device's screen or written to a file.

### How connect works

It keeps a **copy** of the server's data in `~/.config/tarpi/remote/<host>-<port>/`. You pick a character as usual and the normal chat screen opens on that copy. Everything works as usual, even if the connection drops for a while.

- **Syncing.** The copy is brought up to date before the screen opens, and synced once more when you quit. While open, changes on either side are synced almost at once; a slow check every 30 seconds is a safety net. The last result is in `sync.log` in the copy's folder.
- **Who wins.** A file only the server changed is downloaded. A file only this device changed or created is uploaded. Deletes are passed on. Downloaded files keep the server's modification time, so "latest chat" is the same on every device.
- **Both sides changed the same file.** The newer version wins; the older is kept beside it as `<file>.conflict-<time>` (not listed by tarpi, not shared). A file one side changed and the other deleted is never deleted. A server that suddenly lists no files isn't treated as "delete everything", nor is a copy here that suddenly lists none (its files are downloaded again).
- **Unreadable files** (permission error, file held by another program, unmounted storage) are not "deleted": that round leaves them alone on both sides, and a server tells the device which files it couldn't read. A file changed here while being downloaded or deleted is left as it is; the next round settles it.
- **Token counts** are asked from the server's backend through `tarpi serve`, so the address in the shared connection need not be reachable from this device. For replies and the connection check, a shared address of `127.0.0.1`, `localhost` or `0.0.0.0` is read as the server's host (same port). So llama.cpp must listen on a network address there (`--host 0.0.0.0`).
- **One connection.** `connect` keeps a single TCP connection to `serve` for the whole session: sync, token counts, log notes and change notices travel over it. Idle, both sides send a tiny beat every 50 ms, and any data counts as a beat, so a long upload doesn't look dead. If `serve` stops, the machine goes away, or the network drops, `connect` quits at once; silence is noticed after 0.3 s idle, or 5 s while a request or big file is in flight. The server drops a silent device after 5 s. A busy or slow link may close by mistake; nothing is lost — changes stay local and are sent next time. Both machines must run the same tarpi version: an older `serve` (HTTP) is refused with a message.
- **`--local-api`** keeps `api.yaml` on this device. A phone usually can't reach a model at the server's `127.0.0.1:8080`, so give it its own connection with `/api`.
- **`--migrate`** is a one-way move instead of a sync: it downloads everything the server offers (its `sync: items:`) straight into this device's own `~/.config/tarpi/` — no copy in `remote/`, no background sync, no chat screen — then exits. Nothing is uploaded and nothing here is deleted. An identical local file is left alone; a differing one is kept beside it as `<file>.conflict-<time>` before the server's version replaces it. `config.yaml` is migrated last. Running it again only fetches what changed. Afterwards plain `tarpi` uses the migrated data as its own. If `config` is offered, the migrated `config.yaml` replaces this device's own (the command says so, and its `sync: serve_url` may need pointing back at the server before the next `connect`).
- **Characters** are added with `/import` and deleted with `d` in `/chars` on the connected device as usual; the sync carries both.
- **Lorebooks** are shared like everything else. If another device changed or deleted a book meanwhile, saving is refused (`not saved: this lorebook was changed ... somewhere else`); leave without saving (`q`, then `n`) and reopen it. A new book's file name ends in six random characters, so two devices creating a same-named book never write the same file.
- **The same chat open on two devices** behaves like two terminals on one file: saving the stale version is refused (`save refused ... Reopen tarpi`); reopen the chat to load the other version.

### Security

- `serve_trust_all` (under `sync:`, default `false`) decides whether a token is needed. With `false`, `serve` creates and requires the token, and `connect` asks for it. With `true`, **anyone who can reach the port gets in without a token**. Only do that on a network you fully trust. `connect` needs no setting: it asks the server.
- `encrypted` (default `true`) encrypts the whole link: every connection gets fresh keys (X25519 + ChaCha20-Poly1305), so nobody on the network can read chats, characters or shared settings (or API keys when `clean_api_keys: false`), and tampered, dropped or repeated messages end the link. The token is not sent; each side proves it knows it, tied to the connection's keys. **Set it the same on both devices.** If they differ, nothing connects: `connect` prints `encryption settings do not match` with both values, and `serve` logs `refused: encryption mismatch`. `serve` reads the setting at start, so restart it after changing it. A tarpi from before this setting can't connect to an encrypted one; update both.
- With `serve_trust_all: true` there is no token, so the link is protected from listening in, but nothing tells the real server from an impostor. Use a token on any network you don't fully trust.
- With `encrypted: false` the connection is **plain TCP**: only on a network you trust, or use `--local` with an SSH tunnel (`ssh -L 7878:127.0.0.1:7878 server`, then `serve_url: 127.0.0.1:7878` and `tarpi connect`).
- Anyone with the token can read and change every shared file. API keys in `api.yaml` / `embeddings.yaml` are cleaned by default (`clean_api_keys: true`); setting `clean_api_keys: false` shares raw keys, including over the server link or in a Git repository.
- `--new-token` locks everyone out until they get the new one.
- If the port doesn't answer from another device, check the serving machine's firewall.

---

## Placeholders and macros

- `{{user}}`, `{{char}}` and the old `<USER>` / `<BOT>` / `<CHAR>` / `<GROUP>` are replaced in greetings (when a chat is created) and in every message on screen.
- When you send a message these macros are filled in: `{{roll:1d6}}`, `{{random::a::b}}`, `{{time}}`, `{{date}}`, `{{time_UTC+2}}`, `{{newline}}`, `{{trim}}` and `{{//comment}}`. Unknown ones are left as typed.
- Messages you send or edit (and replies) are trimmed: no spaces or empty lines at the start or end, no trailing spaces on lines.

---

## Prose colours

tarpi uses your terminal's own colours, so it looks right on light and dark terminals. At start-up it asks the terminal for its foreground, background and palette (`OSC 10`, `OSC 11`, `OSC 4;1`–`OSC 4;6`).

- Plain text keeps the terminal's default colour.
- `*narration*` is bold and a neutral grey between the theme's foreground and background brightness.
- `"speech"` is the theme's yellow. Speech inside narration (`*he said "hi"*`) is plain speech colour, no blending.
- Narration inside speech (`"well *sigh* ok"`) is bold and a lighter shade of the speech colour (the yellow lifted 45% towards the terminal's text colour). The rest of the quote is not bold.
- `` `code` `` hides its backticks and sits on a background 5% lighter than the terminal's (5% darker on a light theme). Inside it everything is literal: `*`, `**` and quotes are not styled. Use more backticks (`` ``a ` b`` ``) for a backtick inside. An unclosed `` ` `` in a paragraph is shown as a plain backtick; while streaming, an open code span is closed for you.
- `{{char}}`, `{{user}}` and other `{{macros}}` (in messages and text windows) get the theme's primary colour, bold and adjusted towards black or white when it would wash out. A macro is one token, so `*` or `"` inside it doesn't change surrounding styles.

The chat input box, character card fields, lorebook text and the other editable text windows use the same macro and prose colours while keeping the markup characters visible, so `*narration*`, `"speech"`, `` `code` `` and `{{macros}}` are easy to spot before sending or saving.

Terminals that don't answer cost at most 300 ms once; then `COLORFGBG` and xterm-like colours are used.

---

## Small screens and phones

tarpi shrinks to fit small terminals, down to about 10 columns by 6 rows. Below that it says `too small`.

- **Under 44 columns:** buttons shrink to `Send` / `Stop` / `Save` / `Card`; the top bar drops the API, then the persona, then the version number.
- **Under 16 rows:** the two stacked buttons while editing a greeting become two one-row buttons, and the input box never grows so tall that fewer than two message rows remain.
- **Windows** (help, `/char`, `/chars`, `/chats`, persona windows and `/char-img`) are drawn between the top bar and the input box, with a one-column margin on each side (and one row above and below when there is room), so both stay visible. On a small terminal they take that whole area, and help lines wrap. Only under 6 rows by 12 columns do they take the whole screen.
- `/chars`, `/chats` and persona windows take the full width on small screens and cut long lines with `…` (narrow terminals show `msgs`).

**Phone / Termux.** tarpi notices it runs on Android.

- **Tap a message** to edit it, as a click on desktop.
- **Tap the `‹2/3›` counter** in the last reply's header to change swipes: left half previous, right half next (past the last generates a new one).
- **Tap the text box** to open the keyboard. tarpi switches mouse reporting off for that moment and back on once the keyboard is up. If the keyboard doesn't show on the first tap, tap the box again.
- Enter sends. For a new line, use Termux's extra-keys row: ALT then Enter, or CTRL then J. ESC on that row leaves INSERT mode, as does typing the NORMAL-mode keys (`qq`) quickly.

---

## Configuration

Settings live in `~/.config/tarpi/config.yaml`. Type `/config` in a chat to edit it. The first run creates the file fully commented. A `config.toml` with the same keys is still read when there is no `config.yaml`. Every setting is optional.

```yaml
# Rough chars-per-token used to trim old history to the context window
# chars_per_token: 3.2

# The menu of /commands above the input box
# command_menu: true

# Sharing between devices
sync:
  # serve_url: 192.168.1.20:7878
  serve_trust_all: false
  encrypted: true

mouse:
  # Phones (Termux): tapping the input box opens the on-screen keyboard
  open_keyboard_on_tap: true
  # Clicking / tapping in the input box moves the text cursor there
  tap_to_move_cursor: true

editor:
  # Auto-close quotes, *asterisks* and brackets while typing
  # autopair: true
  # Spell checking in the input box (off by default)
  # spellcheck: false
  # true: gutter numbers count from the cursor line (cursor line absolute).
  # false: absolute numbers. Multi-line text windows only, never the chat.
  relative_line_numbers: false
  # true: long lines wrap (Up/Down by display row). false: one row per
  # line, clipped with horizontal scrolling. Text windows only; the chat
  # box always wraps.
  wrap: true
  # Lines kept above/below the cursor when scrolling follows it (vim's
  # scrolloff), in text windows and the chat box. 0 = cursor may touch edge.
  scroll_off: 0
  # Columns kept left/right of the cursor when scrolling sideways (only
  # with wrap: false). 0 = the cursor may sit on the edge column.
  side_scroll_off: 0
  vim:
    # true: vim-style INSERT / NORMAL / VISUAL modes in the input box
    # false: normal text editing, no modes
    enabled: true
    # Typed quickly in INSERT mode, these keys switch to NORMAL mode (2+ characters)
    normal_mode_keys: qq
    # <leader> key for NORMAL / VISUAL mappings: one character, or the word space
    leader: space

msg_seperator:
  # true: a faint line under every message. false: only an empty row
  enabled: true
  # The character the line is made of: exactly one character, in quotes
  char: "╌"

# Chat shortcuts (the values below are the defaults). Remove an action to keep
# its default, use one key or a list, or `none` to disable it.
keybinds:
  # chat
  send: enter
  newline: shift+enter
  stop: esc
  quit_or_clear: ctrl+c
  delete_or_quit: ctrl+d
  continue: ctrl+k
  regenerate: ctrl+r
  edit_last: ctrl+p
  edit_user: ctrl+o
  save_card: ctrl+s
  help: f1
  # navigation
  swipe_prev: left
  swipe_next: right
  branch_prev: ctrl+left
  branch_next: ctrl+right
  page_up: pageup
  page_down: pagedown
  history_prev: up
  history_next: down
  complete: tab
  menu_next: down
  menu_prev: [up, backtab]
  # editing
  line_start: [home, ctrl+a]
  line_end: [end, ctrl+e]
  word_left: alt+left
  word_right: alt+right
  cursor_left: left
  cursor_right: right
  cursor_up: up
  cursor_down: down
  backspace: backspace
  delete: delete
  clear_line: ctrl+u
  delete_word: ctrl+w
  half_page_up: ctrl+u
  half_page_down: ctrl+d
```

- **`chars_per_token`**: characters per token when tarpi has no exact count; used to decide how much old history fits.
- **`sync:`**: `serve_url` (address for `connect`), `serve_trust_all` (read by `serve` only; default `false`), `encrypted` (default `true`; set the same on both devices), `items:` (read by `serve` only; see [What is shared](#what-is-shared)). See [Sharing between devices](#sharing-between-devices).
- **`command_menu: true`** (default): the `/command` menu above the box. `false` turns it off — Tab / Up / Down / Esc keep their old meaning and Enter runs what you typed. Command history (Up on a bare `/`, empty box or one-line draft) still works.
- **`editor.autopair: true`** (default): closes `"`, `'`, `*`, `` ` `` and `(` `[` `{` as you type, in INSERT mode and in `/char`. Typing the closer steps over the existing one; Backspace in an empty pair removes both. It stays out of the way next to words (`2*3`, `5"`, apostrophes like `don't`), when the paragraph already has an unclosed one, and when the next character is a letter. Pasted text is never changed. `editor.autopair: false` turns it off.
- **`editor.spellcheck: true`** (default `false`): offline spell checking in the chat box and in `/char`, persona and `/lore` windows. Misspelled words get a red underline. Words of one or two letters are checked too (`a`, `I`, `of`, `up` are accepted). The word being typed isn't marked until the cursor leaves it. The word list is English and built in: American, British, Canadian, Australian and South African spellings all pass, plus common roleplay/chat words (`yandere`, `waifu`, `tiefling`, `smirked`, `ooc`, `npc`, ...). **Extra words** go in `~/.config/tarpi/dictionary.txt` (one per line, `#` comments). Character and persona names are always accepted. With it on, **Tab** on a marked word opens up to six suggestions (Tab / Down next, Shift+Tab / Up previous, Enter accepts, Esc hides, click accepts). Details: `src/spell.rs`.
- **Unknown options are refused:** keys tarpi does not know — at any level, e.g. a typo like `editor.vim.enable` (with a did-you-mean suggestion) or a removed/moved key like a top-level `vim:` — fail `/config` saves (the header shows the problem live) and refuse startup loading with the same error. `chars_per_token` must be a positive number.
- **`editor.vim.enabled: false`**: removes modes and the mode tag; the box is plain text editing (Left/Right move the cursor when there's a draft, Home/End and Alt+Left/Right jump, Up/Down move through multi-line drafts or walk history on a one-line draft).
- **`editor.vim.normal_mode_keys`**: any sequence of 2+ characters, e.g. `jk`, typed quickly (about 0.6 s) in INSERT; the keys are removed.
- **`editor.vim.leader`**: `<leader>` key (default `space`; a non-alphanumeric character such as `,` or `\`, or the word `space`).
- **`keybinds:`**: remap any chat shortcut. Each action takes one key (`send: ctrl+enter`) or a list (`edit_last: [ctrl+p, alt+p]`); `none` disables it and any action left out keeps its built-in default. Chords are case-insensitive: `ctrl`, `alt`, `shift` plus `enter`, `esc`, `tab`, `backtab`, arrows, `home`, `end`, `pgup`, `pgdn`, `backspace`, `delete`, `insert`, `f1`–`f24`, `space`, `plus`, or a single character. Invalid actions/keys and conflicting keys are refused when `/config` saves, with a suggested action for typos. As soon as two actions that can fire in the same context share a key, the `/config` header shows the conflict as `keybind conflict: \`Ctrl+C\` -> \`stop\` / \`quit_or_clear\``; saving reports `not saved: keybind conflict: ...` without verbose details in the footer. `?` / F1 shows the configured keys. The full default list (also in the block above) is written to `config.yaml` by the first run. See [Keybinds](#keybinds) for every action.

#### Keybinds

Each keybind is named after what it does. Keys are resolved by context when actions share a key: `send` accepts an open menu, `stop` closes one, `complete`/`menu_next`/`menu_prev` drive the command, path and spelling menus, and `history_*`, `cursor_*`, `menu_*` and `swipe_*` apply in their own situations. The same actions also drive the help and `/search` windows. Aliases and typos: action names are case-insensitive and `-` is accepted in place of `_`.

| Action | Default | What it does |
| --- | --- | --- |
| `send` | `enter` | Send the message, save an edit, or accept the highlighted menu entry. |
| `newline` | `shift+enter` | Insert a new line in the composer. |
| `stop` | `esc` | Stop generating, cancel an edit, leave VISUAL mode, or close a menu / help / search. |
| `quit_or_clear` | `ctrl+c` | Clear a non-empty box or command line; quit when empty. |
| `delete_or_quit` | `ctrl+d` | Delete at the cursor; quit when the box is empty. |
| `continue` | `ctrl+k` | Continue the last reply. |
| `regenerate` | `ctrl+r` | Regenerate the last reply. |
| `edit_last` | `ctrl+p` | Edit the character's last reply. |
| `edit_user` | `ctrl+o` | Edit your own last message. |
| `save_card` | `ctrl+s` | Save an edited greeting to the character card. |
| `help` | `f1` | Open the searchable help reference. |
| `swipe_prev` / `swipe_next` | `left` / `right` | Previous / next swipe or greeting, with an empty box. |
| `branch_prev` / `branch_next` | `ctrl+left` / `ctrl+right` | Previous / next summary branch, with an empty box. |
| `page_up` / `page_down` | `pageup` / `pagedown` | Scroll the chat up / down. |
| `history_prev` / `history_next` | `up` / `down` | Walk message and command history in the input box. |
| `complete` | `tab` | Open or advance command completion / spelling suggestions. |
| `menu_next` / `menu_prev` | `down` / `up, backtab` | Next / previous menu or suggestion entry. |
| `line_start` / `line_end` | `home, ctrl+a` / `end, ctrl+e` | Start / end of the current line. |
| `word_left` / `word_right` | `alt+left` / `alt+right` | Move one word left / right. |
| `cursor_left` / `cursor_right` | `left` / `right` | Move the cursor left / right. |
| `cursor_up` / `cursor_down` | `up` / `down` | Move the cursor up / down in a multi-line draft or NORMAL/VISUAL mode. |
| `backspace` / `delete` | `backspace` / `delete` | Delete before / at the cursor. |
| `clear_line` | `ctrl+u` | Clear the current draft or command line. |
| `delete_word` | `ctrl+w` | Delete the word before the cursor. |
| `half_page_up` / `half_page_down` | `ctrl+u` / `ctrl+d` | Move half a box up / down in NORMAL/VISUAL mode. |
- **`msg_seperator`** (`msg_separator` works too): the row between messages. `enabled: true` draws a faint line of `char` (default `╌`); `false` leaves an empty row. No line under the very last message. `char` must be exactly one visible character, in quotes. Changes apply to the open chat at once. An existing `config.yaml` is not rewritten; add the section by hand.
- **`tools:`** — model tool calling on Chat completions connections. `enabled: false` (default) sends no tools and keeps request bodies identical to a build without tool calling; `/tools on` overrides it for one chat (`/tools off` / `/tools default`). When enabled, the built-in tools (`roll_dice`, `random_choice`, `tarot_draw`, `search_chat`, `search_lorebook`, `character_info`, `get_time`, `ask`) are offered and calls run locally. `ask` pauses the reply and replaces the input box with a titled question and choices; Up/Down + Enter (or a click) answers, `allow_custom: true` adds a typed custom-answer row, and Esc cancels the tool turn without sending a result. `max_rounds` (default `4`, range 1–16) caps tool → model follow-up rounds per user turn. `max_result_chars` (default `8000`, range 256–100000) caps one tool result; oversized results become valid JSON with `truncated: true` and a preview. `hide: false` (default) shows compact muted tool call/result rows in the transcript; `hide: true` hides those rows from the UI only — calls still execute. Tool calls/results are **turn-local**: they exist only while the tool loop runs (and for display in that session), are never saved in the chat file and are never replayed on later turns; only the final prose is saved. Regenerating/swiping keeps the old reply until the new prose is committed. A backend that rejects tools with 400/422, or a connection kind that cannot carry them, surfaces an explicit error suggesting `/tools off` instead of silent fallback. Tool execution runs on the Tool worker lane with the schema size reserved in the trimming budget. Details and limits: [Limitations](#limitations).
- **`mouse.open_keyboard_on_tap: false`**: tarpi no longer switches mouse reporting off when tapping the box (on a phone).
- **`mouse.tap_to_move_cursor: false`**: taps don't move the cursor.

`tarpi import-st` is the only command that contacts a SillyTavern server; it needs no login (accounts and basic auth are not supported). `tarpi m2v convert` never touches the network.

---

## Limitations

- **Backends:** llama.cpp, any OpenAI-compatible `/v1/completions` server (OpenRouter included), a `/v1/chat/completions` server, and Ollama's `/api/generate`. On a chat completions connection *Instruct mode* does not apply (the server applies the model's chat template; the context template still does). No other server is contacted except `tarpi serve` (for `connect`), a SillyTavern server (for `import-st`), and links given to `/import`.
- **Sync:** `connect` syncs whole files; no merging inside a chat. The link is encrypted by default, but without a token a server can't be told from an impostor. An open chat is not reloaded when another device changes it.
- **Lorebooks** honor SillyTavern World Info features (see [Lorebooks](#lorebooks)): plain-text and regex keys, secondary keys and logic, whole-word matching, per-entry scan depth, probability, sticky / cooldown / delay, inclusion groups, bounded recursion, generation triggers, character / tag / persona filters, `ignoreBudget` and `vectorized` (via tarpi's own embedding connection). All of them are editable in the `/lore` entry form and preserved through book files and import/export. Optional embedding connections (Api HTTP endpoints or Local Model2Vec `.m2v` files) add semantic matching (set up in `/embedding` or `/embed`). Vector memory can use the same or its own selected connection or fall back to a simple word match (see [Vector memory](#vector-memory)). No group chats.
- **Tool calling** is for Chat completions connections (generic Chat, OpenAI Chat, Anthropic, Gemini). Tarpi offers eight built-in tools — `roll_dice` (dice notation), `random_choice` (pick from a list), `tarot_draw` (78-card tarot spread), `search_chat`, `search_lorebook`, `character_info` (read card fields), `get_time`, and `ask` (ask the user a question with choices and an optional custom answer; replaces the input box until answered) — runs the model's tool calls locally, keeps the assistant tool call and each `tool` result **turn-local**, and asks the model to continue with the results. Only the final prose is stored and replayed; tool traces are never written to the chat file. `search_lorebook` searches the card's lorebook plus active `/lore` books and respects disabled books/entries. `tools.enabled` defaults to `false`; `/tools on|off` selects per chat, and `tools.enabled: true` changes the default. `tools.max_rounds` (1–16, default 4) bounds tool → model rounds per user turn (after the last tool round tarpi asks once more without tools; if the model still asks for tools the round stops with a clear error); `tools.max_result_chars` (default 8000) caps results; `tools.hide: true` hides tool rows in the transcript while still running them. Dice, choices and tarot draws use the OS secure random source (unbiased rejection sampling), so the dice are not tied to a predictable clock-seeded PRNG. Text completions and Cohere do not support tools and report an explicit pre-send error instead of silently ignoring them. A backend that rejects tools with 400/422 surfaces the error (suggesting `/tools off`) and is not retried silently. Set it in `config.yaml`:
  ```yaml
  tools:
    enabled: false
    max_rounds: 4
    max_result_chars: 8000
    hide: false
  ```
- **RP presets** use the selected numeric per-character `prompt_order` group when a character carries a SillyTavern character id (`import-st` records the server list index in `data.extensions.tarpi_character_id`), otherwise the global/default order; `/presets` can switch and edit each order group. Media inlining supports local/data images by default and remote URLs with `request_images` on chat-completion connections (not text completion / Cohere), with limit 8 images / 5 MB each / 16 MB total. Block injection triggers support the full SillyTavern set and are editable in `/presets`. Applying a preset's samplers touches only the active connection.
- **Token counts** used to trim history are an estimate (`chars_per_token`). The totals in the status row are exact once the connection's tokenizer has answered; without a tokenizer route (OpenRouter, Ollama, OpenAI) they are the `usage` reported with each reply, exact until the chat changes.
- **Unfinished prose** is closed while streaming: an open `*narration`, `**bold` or `"speech` is shown with its closing marker added, and the model's own closer takes its place. Nothing is added for a trailing `*`, `2 * 3`, bullets, a `*` inside a word, or past a blank line. When a reply ends with markers still open, they are closed in the saved text too (Ctrl+K takes them off before continuing).
- **Markdown** is minimal: `*narration*` bold grey, `**bold**` bold, `"quoted speech"` yellow, `` `code` `` a slightly lighter background, and images (`![alt](src)` / `<img>`) render as pictures where the terminal protocol allows or as half-block cells. Styles end at a blank line; a `*` with no partner (`2 * 3`, a `* ` bullet, an unclosed one) is a plain asterisk.
- **Colours** come from your terminal's theme (see [Prose colours](#prose-colours)).
- **Mouse capture** is on (for the Send button, click-to-edit and folding thinking blocks). Dragging in a text editor selects its text (VISUAL mode when vim is on) and copies it on release; hold Shift to select transcript text with the terminal's own selection.

---

## Build

```
curl -fsSL https://raw.githubusercontent.com/qxb3/tarpi/main/install.sh | sh
```

The installer downloads the release binary for Linux x86_64 / aarch64 / armv7 or Termux, checks its checksum and installs to `~/.local/bin`, falling back to a source build where no binary exists. Options after `sh -s --`: `--method binary|source|aur`, `--version vX.Y.Z`, `--prefix DIR`.

Arch Linux: `yay -S tarpi-bin` (prebuilt) or `yay -S tarpi` (from source).

By hand, with cargo (Rust toolchain from [rustup.rs](https://rustup.rs); first build takes a few minutes):

```
cargo build --release
cp target/release/tarpi ~/.local/bin/
```

---

## How it works

tarpi builds the prompt itself and sends it straight to your model. Nothing goes through any other server.

Everything is its own: cards in `characters/`, personas in `persona/`, system prompts in `system-prompt.jsonl`, RP presets in `presets/`, formatting in `formatting.yaml`, connections in `api.yaml`, chats in `chats/`. **Before every reply tarpi re-reads those files**, so changes to a template, persona, system prompt or sampler apply to the next message.

1. Settings are built in memory from those files; no server is asked.
2. The card and chat are read from, and saved to, tarpi's own folders.
3. `src/textgen.rs` renders the context template (story string), instruct template, example dialogue and stop strings — and, for a Chat completions connection, the same content as chat messages. `src/conn/` sends the prompt (or messages) with the connection's samplers to the backend.
4. The stream is shown live and the chat is saved back to its `.jsonl` file.

Saves are serialized per file and never silently overwrite a file changed underneath tarpi (a hand edit or another terminal). Async work runs on a single tokio runtime with bounded lanes; `tools/async_audit.py` checks that production code stays within the reviewed blocking allowlist.
