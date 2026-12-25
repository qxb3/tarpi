```
 █   ▀▀▀█ █▀▀▀ █▀▀█ ▀
▀█▀  █▀▀█ █    █  █ █
 ▀▀  ▀▀▀▀ ▀    █▀▀▀ ▀
```

**Roleplay from the command line.**

```
Tarpi/Tarpi01                                              ●

 Tarpi
   *Spins around in the chair.* "Finally. I was about to
   start narrating my own life."

 User
   *Drops a bag on the desk.* "Can you help me plan a week
   of dinners?"

 Tarpi
   *Cracks knuckles.* "Fine. But you're eating a vegetable.
   Monday: pasta. Yes, tomatoes count."

┌──────────────────────────────────────────────────────────┐
│❚                                                         │
└─ INSERT ───────────────────────────────────────── Send ↵ ┘
                                    3 messages · ~412 tokens
```

tarpi is a terminal chat client for character cards — the PNG/JSON files
you get from chub.ai and similar sites. It builds the prompt itself and
sends it straight to your model. You bring the model: llama.cpp, Ollama,
LM Studio, OpenRouter, or any OpenAI-compatible server, local or hosted.

## install

```
curl -fsSL https://raw.githubusercontent.com/qxb3/tarpi/main/install.sh | sh
```

Linux (x86_64, aarch64, armv7) and Termux. The script downloads the
release binary, verifies its checksum and installs it to `~/.local/bin`;
where there is no release binary it builds from source. Options go after
`sh -s --`:

| option | meaning |
| --- | --- |
| `--method binary\|source\|aur` | skip detection |
| `--version v0.23.0` | install a specific release |
| `--prefix DIR` | install somewhere else |

Arch Linux: `yay -S tarpi-bin` (prebuilt) or `yay -S tarpi` (from source).
The two conflict, so switching replaces one with the other.

From source, with a Rust toolchain from [rustup.rs](https://rustup.rs):

```
cargo build --release
cp target/release/tarpi ~/.local/bin/
```

## quick start

1. Start a model server. With llama.cpp: `llama-server -m model.gguf`
   (listens on `http://127.0.0.1:8080`).
2. Run `tarpi` and pick a character. A default `Tarpi` card is there.
3. Type `/api`: `t` tests the connection, `s` saves, `q` goes back.
4. Say something.

To add your own card:

```
/import ~/Downloads/card.png            # file
/import https://chub.ai/characters/...  # chub.ai, characterhub.org, pygmalion.chat
/import {"name": "Tarpi", ...}          # pasted JSON
```

Press Tab after `/import ` to browse folders. `/chars` switches characters.

## commands

Type `/` in the box for a menu. `/help` (or F1) lists every command and key.

| command | what it does |
| --- | --- |
| `/api` | backend address, model, samplers |
| `/models` | switch the active connection's model (saved at once; if it declares reasoning levels, a modal picks the reasoning level first) |
| `/import <card>` | add a card, lorebook or preset |
| `/chars` | switch character (`d` deletes) |
| `/chats` | open, create or delete chats |
| `/persona` | who you are in the chat |
| `/system` | system prompt |
| `/presets` | RP presets (SillyTavern Chat Completion presets) |
| `/lore` | lorebooks |
| `/embedding` (`/embed`) | embedding connections (Api or Local) for lorebooks and vector memory |
| `/memory` | vector memory |
| `/note` | this chat's Author's Note |
| `/tools [on\|off\|default]` | model tools on/off for this chat |
| `/formatting` | context and instruct templates |
| `/prompt` | the exact prompt of the next reply |
| `/config` | edit `config.yaml` |
| `/char`, `/char-img` | view/edit this card, show its picture |
| `/regen [nudge]` | rewrite the last reply, optionally steered |
| `/swipe [nudge]` | new swipe of the last reply |
| `/next [nudge]` (`/n`) | ask the character to reply without a message, optionally steered (like an empty send) |
| `/continue` | keep writing the last reply |
| `/undo [n]` | delete the last message, or the last n |
| `/summarize` | summary of the chat as a new branch |
| `/summarize-prompt` (`/summ-prompt`) | edit the prompt `/summarize` sends |
| `/deletebranch` | delete the branch that is showing |
| `/new`, `/newchat` | new chat / replace this chat |
| `/one-shot` | lock this chat permanently |
| `/quit` | exit |

## keys

| key | what it does |
| --- | --- |
| Enter | send |
| Shift+Enter | new line (needs a terminal with the kitty keyboard protocol) |
| Esc | stop generating, cancel an edit, close a menu |
| Ctrl+R | regenerate |
| Ctrl+K | continue |
| Left / Right | previous / next swipe (empty box) |
| Ctrl+Left / Right | previous / next summary branch |
| PgUp / PgDn, wheel | scroll |
| F1 | help |
| Ctrl+C / Ctrl+D | Ctrl+C clears a non-empty draft, otherwise quits; Ctrl+D quits when empty |

These are the default keys; every chat shortcut can be remapped under
`keybinds:` in `/config` (see `docs/REFERENCE.md`). Press `?` / F1 to see the
keys currently in use.

Vim modes are on: type `qq` in INSERT to reach NORMAL. Turn them off with
`editor: {vim: {enabled: false}}` in `/config`.

## command line

```
tarpi                  # choose a character, then chat
tarpi tarpi            # continue Tarpi's latest chat
tarpi tarpi 3          # chat 3 (or by name: Tarpi03)
tarpi tarpi -n         # new chat
tarpi -l               # list characters (tarpi tarpi -l: its chats)
tarpi import-st <url>  # copy characters, personas, prompts and presets from SillyTavern
tarpi serve            # share your data with other devices (s)
tarpi connect [token]  # use another machine's data (c)
```

## backends

Set one up in `/api`: `n` creates a connection, `t` tests it, `s` saves.

| kind | endpoint | use for |
| --- | --- | --- |
| Generic text completion (`openai`) | `/v1/completions` | custom/local text-completion endpoints; the server applies its model template |
| Generic chat completion (`chat`) | `/v1/chat/completions` | custom/local or hosted chat endpoints; the server applies the model's chat template |
| Provider catalog | native or OpenAI Chat | 54 built-in profiles: OpenAI Cloud, Anthropic, Gemini, xAI, Mistral, Cohere, DeepSeek, Alibaba, Moonshot/Kimi, Z.AI, MiniMax, Baidu, Tencent, Volcengine, Azure, Bedrock, Vertex, Databricks, Together, Fireworks, Groq, Cerebras, SambaNova, DeepInfra, Nebius, Novita, SiliconFlow, NVIDIA NIM, Hyperbolic, Featherless, Perplexity Orchestrator, OpenRouter Chat, NanoGPT, Requesty, Hugging Face, Vercel AI Gateway, Venice, Chutes, AI/ML API, CometAPI, Cloudflare Workers AI, BeaverNet, SandBase, Refuseless and 10 local servers (Ollama chat-compat, llama.cpp server, vLLM, SGLang, LM Studio, KoboldCpp, TabbyAPI, LocalAI, MLX-LM, Docker Model Runner) |

The catalog picker in `/api` (`n`) is full-screen like the model picker and has a plain grouped list like `/formatting`: a **Generic endpoints** group (generic text completion and generic chat completion) followed by spacer-separated **Frontier cloud APIs**, **Cloud inference**, **Gateways and routers** and **Local / self-hosted** groups with headers instead of inline `[category]` tags. The filter line is always visible at the top (`Filter: beaver`, count line `1 of 56 providers`) with the terminal cursor after the typed text, like the model picker; type to filter by provider name, kind id or group, Ctrl+U clears it, Enter picks and Esc cancels. Provider profiles map the canonical *Reasoning effort* value to the provider's own request fields, read provider-reported reasoning traces, and report exact token usage when the backend sends it (authoritative `total_tokens`, split streamed usage merged into one report, reasoning/cache breakdown). Local count routes default on; hosted preflight counting is opt-in per connection. Hosted catalog-profile connections show their fixed provider address grayed out and locked (pressing Enter does nothing, no `(locked)` label); only the two generic completion kinds, the **Local / self-hosted** profiles, and profiles whose default URL contains a placeholder to fill in (Azure resource, Vertex project/location, Databricks workspace, Cloudflare account) have an editable address (their catalog URL is just the default — point them at any host/port). If a **Generic chat completion** connection's Address is set to a URL matching a supported catalog profile, it automatically associates with that profile (changing its kind and keeping model/params). Existing schema-less/older `api.yaml` files are migrated once on load (old `chat` URLs matching a catalog profile → that profile, `openrouter` → `openrouter_chat`, `llamacpp` → `llamacpp_server`, `ollama` → `ollama_chat`) and save back; only generic text/chat completion and catalog kinds are selectable going forward.

## data

Everything is a plain file in `~/.config/tarpi/`:

```
config.yaml            settings (/config)
api.yaml               backend connections
formatting.yaml        context and instruct templates
system-prompt.jsonl    system prompts
vector-memory.yaml     vector memory settings (/memory)
summarize-prompt.yaml  the prompt /summarize sends (/summarize-prompt)
persona/               personas
characters/            Name.png / Name.json
lorebooks/             lorebooks
embeddings.yaml        embedding connections (/embedding)
presets/               RP presets
chats/<Name>/*.jsonl   one folder per character
```

Copy the folder to back it up.

## local embeddings (Model2Vec)

`/embedding` manages embedding **connections** in a top **Connections** group
(`+ new connection` followed by the saved connections; press `e` on a selected
connection to edit it): **Api** (OpenAI-compatible `/v1/embeddings` endpoint)
or **Local** (a user-supplied Model2Vec `.m2v` file; tarpi never downloads
models). Below it, the **Lorebooks** and **Vector memory** groups each pick one
added connection with a `< >` selector.
Local runs pure Rust, including on ARMv7 Linux and Termux ARMv7, and needs no
embedding service (AVX2+FMA on x86_64, NEON on aarch64, scalar fallback on
32-bit ARMv7).

Make a `.m2v` from a local Model2Vec model directory (`model.safetensors` +
`tokenizer.json`, downloaded by you) with:

```
tarpi m2v convert <model-dir> <output.m2v> [--verify] [--split-camel] [--force]
```

If you cloned a Hugging Face model repo with plain `git clone`, make sure
`model.safetensors` is the real weights file, not a tiny Git LFS pointer
(about 130 bytes). Fetch it without git-lfs on Termux, e.g.
`curl -L -o blink-8M/model.safetensors https://huggingface.co/minishlab/blink-8M/resolve/main/model.safetensors`;
the converter also detects LFS pointers and tells you how to fix them.

Then in `/embedding`: press `n` → **Local**, set **Model file** to the `.m2v`
path, and choose that connection for Lorebooks and/or Vector memory with
`< >`. Supported local dimensions: 256, 384, 512; `.m2v` v1 requires a
WordPiece tokenizer with ≤ 65,535 vocabulary rows and pools up to 512 tokens
per input. The converter memory-maps the source safetensors and quantizes row
by row, rejects unsupported dtypes/dimensions/tokenizer/config combinations,
and with `--verify` checks both token IDs and source-vector cosine parity.
Model files are local to each device and are not synced by `serve` / `connect`.

Recommended models (model cards/licenses are on the linked pages; tarpi does
not fetch them):

- **Laptop/desktop (x86_64, aarch64):**
  [potion-retrieval-32M](https://huggingface.co/minishlab/potion-retrieval-32M)
  (512-d, high-recall retrieval, ~32 MB `.m2v`),
  [potion-base-32M](https://huggingface.co/minishlab/potion-base-32M)
  (512-d general, ~32 MB `.m2v`),
  [blink-code-16M](https://huggingface.co/minishlab/blink-code-16M)
  (256-d code/technical text; also pre-packed as `blink-code-16m-256.m2v`
  17.9 MB in
  [dataDaemon/m2v-models](https://huggingface.co/dataDaemon/m2v-models)),
  [potion-base-8M](https://huggingface.co/minishlab/potion-base-8M)
  (256-d balanced, ~9 MB `.m2v`).
- **ARM / Termux (ARMv7 and ARM64 phones, low RAM):** prefer the pre-packed
  `blink-8m-256.m2v` (8.6 MB, 256-d, ~12 MB RSS, sub-millisecond embeddings
  on 32-bit ARMv7) from
  [dataDaemon/m2v-models](https://huggingface.co/dataDaemon/m2v-models);
  source [minishlab/blink-8M](https://huggingface.co/minishlab/blink-8M).
  `blink-code-16m-256.m2v` (17.9 MB) is the next-smallest pre-packed option.
  Convert large 124 MB f32 512-d models on a computer and copy the `.m2v` to
  the phone.

## sync between devices

One machine keeps the data; the others connect to it.

```
# on the machine that keeps the data
tarpi serve

# on another device: put  sync: {serve_url: 192.168.1.20:7878}  in config.yaml, then
tarpi connect <token>
```

`serve` prints the token; the client remembers it after the first
`connect <token>`. The link is encrypted by default (`sync: encrypted: true`;
set it the same on both devices). With `encrypted: false` it is plain TCP —
use it only on a network you trust. The newer copy of a file wins and the
older is kept as `<file>.conflict-<time>`.

What is shared is the server's choice, via `sync: items:` in its
`config.yaml` (`chat`, `api`, `formatting`, `system`, `config`, `preset`;
default `chat`, `api`, `system`). A client cannot ask for more.
`tarpi connect --migrate` copies the data into this device's own
`~/.config/tarpi/` instead of syncing, then exits. `--local-api` keeps this
device's own `api.yaml`.

## troubleshooting

| problem | fix |
| --- | --- |
| `no API connection` | `/api`, set the address, `s` |
| connection red in the top bar | backend unreachable; `t` in `/api` |
| error mentioning chat completions | use a **Chat completions** connection |
| replies cut short or forgetful | raise *Context size* in `/api` (`c` copies the server's) |
| `command not found: tarpi` | `~/.local/bin` is not on PATH |
| `encryption settings do not match` | set `sync: encrypted` the same on both machines and restart `serve` |
| can't select text with the mouse | drag in a text box to select (copies on release; VISUAL mode when vim is on); hold Shift for transcript text |
| Shift+Enter does nothing | terminal lacks the kitty keyboard protocol |

## limits

- No group chats. On a Chat completions connection the server applies the
  model's chat template, so tarpi's instruct template is unused (the
  context template still applies).
- Tool calling is limited to Chat completions connections (generic Chat,
  OpenAI Chat, Anthropic, Gemini) and tarpi's built-in tools
  (`roll_dice`, `random_choice`, `tarot_draw`, `search_chat`,
  `search_lorebook`, `character_info`, `get_time`, `ask`).
  `search_lorebook` covers the card's lorebook and active `/lore` books
  and skips disabled books/entries. `ask` replaces the input box with the
  model's question and choices (plus an optional custom answer) and waits
  for you; Esc cancels it. Tools are **off by default**; select
  them per chat with `/tools on` (or set `tools.enabled: true` in
  `config.yaml`). Calls/results are turn-local: only the final prose is
  saved and replayed. Text completions and Cohere report an explicit error
  when tools are on instead of ignoring them. Change the loop cap, result
  cap, or hide tool rows with `tools.max_rounds`, `tools.max_result_chars`
  and `tools.hide`.
- Lorebooks honor SillyTavern World Info matching: plain-text, regex and
  secondary keys, whole-word matching, per-entry scan depth, probability,
  sticky / cooldown / delay timing, inclusion groups, bounded recursion,
  generation triggers, character / tag / persona filters, `ignoreBudget` and
  `vectorized` (via tarpi's own embedding connection). Optional embedding
  connections (Api HTTP endpoints or Local Model2Vec `.m2v` files) can add
  semantic matches (set up in `/embedding` or `/embed`). Vector memory picks
  its own connection with a `< >` selector, with offline word matching as its
  fallback.
- RP presets support per-character `prompt_order` groups, optional media
  inlining (`media_inlining`/`request_images`: local/data images and, when
  enabled, remote URLs become OpenAI/Anthropic/Gemini image parts), and
  SillyTavern block injection triggers (`normal`, `continue`, `impersonate`,
  `swipe`, `regenerate`, `quiet`).
- Token counts used for trimming are estimates until the backend reports
  exact numbers or a count route answers. Usage without a `total_tokens`
  field is prompt + completion (plus reasoning only where the provider
  reports it outside completion, such as xAI's Chat Completions).

## license

MIT. The full manual is [docs/REFERENCE.md](docs/REFERENCE.md).
