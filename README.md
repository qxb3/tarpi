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

tarpi is a terminal chat client for character cards: the PNG and JSON files you download from sites like chub.ai. It builds the prompt itself and sends it straight to your model. You bring the model: llama.cpp, Ollama, LM Studio, OpenRouter, or any OpenAI-compatible server, local or hosted.

Everything tarpi needs is a plain file under its config folder: `~/.config/tarpi/` on Linux, macOS and Termux, and `%APPDATA%\tarpi\` on Windows (or `$XDG_CONFIG_HOME/tarpi` when `XDG_CONFIG_HOME` is set). Copy that folder to back up your characters, chats and settings.

## Contents

- [Install](#install)
- [Quick start](#quick-start)
- [Where to find things](#where-to-find-things)
- [Using tarpi](#using-tarpi)
- [Command line](#command-line)
- [Model backends](#model-backends)
- [Your data](#your-data)
- [Syncing between devices](#syncing-between-devices)
- [Troubleshooting](#troubleshooting)
- [Limits](#limits)
- [Development](#development)
- [License](#license)

## Install

### Linux, macOS and Termux

Run `install.sh`:

```
curl -fsSL https://raw.githubusercontent.com/qxb3/tarpi/main/install.sh | sh
```

`install.sh` downloads the release binary for your system and installs it to `~/.local/bin` (on Termux, `$PREFIX/bin`). Where no release binary exists, it builds from source. Prebuilt binaries are available for Linux on x86_64, aarch64 and armv7, and Termux. There is one Api-only `tarpi` binary. Optional local embedding runtimes (Tract, ONNX Runtime, LocalM2v) and model tools are installed as native plugins; see [Plugins](#plugins).

Options go after `sh -s --`:

| Option | Meaning |
| --- | --- |
| `--method binary\|source\|aur` | Choose the install method instead of detecting it |
| `--version vX.Y.Z` | Install a specific release |
| `--prefix DIR` | Install into a different directory |

```sh
# Default release build
curl -fsSL https://raw.githubusercontent.com/qxb3/tarpi/main/install.sh | sh

# Specific release into a custom directory
# Specific release into a custom directory
curl -fsSL https://raw.githubusercontent.com/qxb3/tarpi/main/install.sh | sh -s -- --version v0.26.0 --prefix "$HOME/.local/bin"
```

### Arch Linux (AUR)

tarpi is in the AUR as `tarpi` (builds from source) and `tarpi-bin` (prebuilt binary). Both conflict and provide `tarpi`. Source package needs `cargo`; binary package installs the release binary for `x86_64`, `aarch64`, and `armv7h`. Optional local embedding runtimes are separate plugins, not AUR package variants.

```sh
yay -S tarpi-bin     # prebuilt
yay -S tarpi         # build from source
```

### Windows

Run `install.bat` from PowerShell:

```powershell
Invoke-WebRequest "https://raw.githubusercontent.com/qxb3/tarpi/main/install.bat" -OutFile "$env:TEMP\install.bat"
& "$env:TEMP\install.bat"
```

It installs `tarpi.exe` to `%LOCALAPPDATA%\Programs\tarpi` and adds that folder to your user `PATH`. Prebuilt Windows binaries are available for x86_64. Pass arguments directly to `install.bat`:

```powershell
# Specific release
& "$env:TEMP\install.bat" --version v0.26.0

# Custom install directory, without changing PATH
& "$env:TEMP\install.bat" --prefix D:\tools\tarpi --no-path
```

| Option | Meaning |
| --- | --- |
| `--version vX.Y.Z` | Install a specific release instead of the latest |
| `--prefix DIR` | Install into a different directory instead of `%LOCALAPPDATA%\Programs\tarpi` |
| `--no-path` | Do not add the install directory to your user `PATH` |

To install on Windows without the script, download `tarpi-x86_64-pc-windows-gnu.exe` from the [latest release](https://github.com/qxb3/tarpi/releases/latest), rename it to `tarpi.exe`, and put it in `%LOCALAPPDATA%\Programs\tarpi` (or any folder on your `PATH`).

`TARPI_VERSION` and `TARPI_PREFIX` work as environment overrides for both `install.sh` and `install.bat`; `install.sh` also accepts `TARPI_METHOD`.

### Build from source

Install a Rust toolchain from [rustup.rs](https://rustup.rs) (on Windows, the MSVC toolchain), then run:

```sh
# Linux, macOS and Termux
cargo build --release
cp target/release/tarpi ~/.local/bin/
```

```powershell
# Windows
cargo build --release
New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\Programs\tarpi" | Out-Null
Copy-Item target\release\tarpi.exe "$env:LOCALAPPDATA\Programs\tarpi\tarpi.exe"
```

The base build has no local embedding runtimes and no built-in model tools. Install native plugins for those features; see [Plugins](#plugins).

## Quick start

1. Start a model server. With llama.cpp, run `llama-server -m model.gguf`; it listens on `http://127.0.0.1:8080`.
2. Run `tarpi` and choose a character. The first time, a default card called `Tarpi` is already there.
3. Type `/api`. Press `t` to test the connection, `s` to save, and `q` to go back.
4. Type a message and press Enter.

To add your own character:

```
/import ~/Downloads/card.png             # a card file
/import https://chub.ai/characters/...   # a link (chub.ai, characterhub.org, pygmalion.chat)
/import {"name": "Tarpi", ...}           # pasted JSON
```

After `/import `, press Tab to browse folders. `/chars` switches between characters.

## Where to find things

The full manual is [docs/REFERENCE.md](docs/REFERENCE.md). Use this table to jump to the part you need.

| I want to... | Read |
| --- | --- |
| Learn what words like *persona*, *swipe* or *lorebook* mean | [Glossary](docs/REFERENCE.md#glossary) |
| Start tarpi with a character or chat from the shell | [Starting tarpi](docs/REFERENCE.md#starting-tarpi) |
| Add, edit or delete a character | [Characters](docs/REFERENCE.md#characters) |
| Learn every chat command and its alias | [Chat commands](docs/REFERENCE.md#chat-commands) |
| Learn the keys, vim modes or find and replace | [Keys](docs/REFERENCE.md#keys) |
| Connect to a model server or hosted provider | [Model connections](docs/REFERENCE.md#model-connections) |
| Shape the prompt: templates, personas, system prompts, presets | [Prompt building](docs/REFERENCE.md#prompt-building) |
| Add lorebooks or semantic (embedding) matching | [Lorebooks and memory](docs/REFERENCE.md#lorebooks-and-memory) |
| Regenerate, steer, or summarize a chat | [Chats](docs/REFERENCE.md#chats) |
| Let the model call tools such as dice rolls | [Model tools](docs/REFERENCE.md#model-tools) |
| Sync characters and chats between devices | [Sync](docs/REFERENCE.md#sync) |
| Change settings in `config.yaml` | [Configuration](docs/REFERENCE.md#configuration) |
| Use tarpi on a phone or small terminal | [Small screens and phones](docs/REFERENCE.md#small-screens-and-phones) |

## Using tarpi

Type `/` in the message box to open a menu of commands. Press F1, or type `/help`, to see every command and key.

These are the commands you will use most:

| Command | What it does |
| --- | --- |
| `/api` | Set the model server's address, model and sampler settings |
| `/models` | Switch the model of the active connection |
| `/import <card>` | Add a character, lorebook or RP preset |
| `/chars`, `/chats` | Switch character, or open, create and delete chats |
| `/persona` | Choose who you are in the chat |
| `/regen`, `/swipe`, `/continue` | Rewrite, vary or extend the last reply |
| `/undo [n]` | Delete the last message, or the last n messages |
| `/search [text]` | Find text in this chat |
| `/prompt` | See the exact prompt the next reply will use |
| `/config` | Edit `config.yaml` |

The [chat commands](docs/REFERENCE.md#chat-commands) section lists all of them, with their short forms and arguments.

The everyday keys are Enter to send, Shift+Enter for a new line (this needs a terminal that supports the kitty keyboard protocol), Esc to stop a reply or close a menu, Ctrl+R to regenerate, Ctrl+T to cycle a typed `/regen`, `/swipe` or `/next` in the box, Ctrl+K to continue, and Ctrl+V to attach clipboard images/files or paste clipboard text. Dragging or pasting images and files prepares them as attachments in a strip at the top of the input box, sent with your next message. With the box empty, Left and Right step through swipes. Every chat shortcut can be remapped under `keybinds:` in `/config`.

Vim modes are on by default. Type `qq` in INSERT mode to reach NORMAL mode. To turn them off, set `editor: {vim: {enabled: false}}` in `/config`.

## Command line

```
tarpi                    # choose a character, then chat
tarpi tarpi              # continue Tarpi's latest chat
tarpi tarpi 3            # open chat 3 (or by name, such as Tarpi03)
tarpi tarpi -n           # start a new chat
tarpi -l                 # list characters (tarpi tarpi -l lists that character's chats)
tarpi import-st <url>    # copy characters, chats, personas, prompts and presets from SillyTavern
tarpi serve              # share your data with other devices (short: s)
tarpi connect [token]    # use another machine's data (short: c)
tarpi git-sync           # sync with a Git repository
```

Each command is explained in the [starting tarpi](docs/REFERENCE.md#starting-tarpi) and [syncing](docs/REFERENCE.md#sync) sections of the manual.

## Model backends

tarpi sends each reply straight to your model server over HTTP. Set up a connection in `/api`: `n` creates one, `t` tests it, and `s` saves it.

| Kind | Endpoint | Use it for |
| --- | --- | --- |
| Generic text completion | `/v1/completions` | Text-completion servers such as vLLM, KoboldCpp, TabbyAPI and text-generation-webui |
| Generic chat completion | `/v1/chat/completions` | Chat-only models on llama.cpp, LM Studio, vLLM or any OpenAI-compatible server |
| Provider catalog | The provider's native API, or OpenAI Chat | 54 ready-made profiles, selected by name |

The catalog covers hosted providers such as OpenAI, Anthropic, Gemini, Mistral, DeepSeek, xAI, Groq, Together, Fireworks and OpenRouter. It also covers local servers such as Ollama, llama.cpp, vLLM, LM Studio, KoboldCpp and Docker Model Runner. Choosing a profile fills in its address and request format. The [provider catalog](docs/REFERENCE.md#provider-catalog) section has the complete list.

## Your data

Everything lives in `~/.config/tarpi/` (`%APPDATA%\tarpi\` on Windows, or `$XDG_CONFIG_HOME/tarpi` when `XDG_CONFIG_HOME` is set):

```
config.yaml            settings (/config)
api.yaml               model connections (/api)
formatting.yaml        context and instruct templates (/formatting)
system-prompt.jsonl    system prompts (/system)
persona/               who you are in chats (/persona)
characters/            Name.png or Name.json
lorebooks/             lorebooks (/lore)
embeddings.yaml        embedding connections (/embedding)
vector-memory.yaml     vector memory settings (/memory)
summarize-prompt.yaml  the prompt /summarize sends (/summarize-prompt)
global-variables.json  global preset variables ($name)
presets/               RP presets (/presets)
chats/<Name>/*.jsonl   one folder of chats per character
plugins/               native plugins, registry, local data (never synced binaries/registry)
```

All of these are plain text files you can open and edit. The [data files](docs/REFERENCE.md#data-files) section explains each one.

## Plugins

tarpi supports native in-process Rust plugins: trusted code that can add UI layers and screens, commands, input/action hooks, prompt and generation hooks, tools, embedding runtimes, generation backends, sync providers/categories, CLI commands, and services.

```sh
tarpi plugin add qxb3/tarpi-plugins        # checklist: tool-call, git-sync, tract/onnx/m2v embed (source build default)
tarpi plugin add qxb3/tarpi-plugins --all  # install every official plugin from source (streams cargo build logs)
tarpi plugin add qxb3/tarpi-plugins --all --quiet  # same, but silent build
tarpi plugin add qxb3/tarpi-plugins --prebuilt --all  # opt-in prebuilt release archives (no cargo/rustc)
tarpi plugin add qxb3/tarpi-plugins:tarpi-git-sync --prebuilt  # one grouped member from release assets
tarpi plugin add ./tarpi-git-sync-v0.4.0-x86_64-unknown-linux-gnu.tar.gz --prebuilt  # offline archive
tarpi plugin list                          # includes ORIGIN/TARGET and prebuilt health
tarpi plugin list --json                   # additive origin/target/prebuilt metadata
tarpi plugin disable qxb3/tarpi-plugins/tarpi-tool-call
tarpi plugin disable --all
tarpi --disable-plugins ...    # one plugin-free run (no load/fetch); management still works
TARPI_DISABLE_PLUGINS=1 tarpi ...
```

Plugins are identified by repository URL or GitHub shorthand (`owner/repo`); grouped repositories list member paths in `tarpi-plugin.toml` and `plugin add` shows a CLI checklist. Source build is always the default; `--prebuilt` explicitly opts into release `.tar.gz` archives described by one combined `prebuilt.json` per GitHub Release (`v<version>` for single-plugin repos, `<member-dir>-v<version>` for grouped members). There is no `--source` flag and no automatic prebuilt fallback. Prebuilt installs verify the target triple, source commit, archive size/SHA-256, manifest/build metadata, descriptor, and declared `lib/` assets without needing a Rust toolchain; unsupported targets/missing entries list what is available. A local `.tar.gz` with `--prebuilt` installs offline with no clone or network.

Inside a chat, `/plugins` is the host-only manager (list with origin/target and prebuilt details, add form with Prebuilt toggle, remove, enable/disable, master switch, settings, keybinding capture, logs, build status). Plugins live in `$XDG_CONFIG_HOME/tarpi/plugins` (or the platform local config folder), never in the synced `remote/` copy; binaries, prebuilt archives, caches, and `registry.json` are never synced. Installing from source runs `cargo build` (including build scripts); installing or loading prebuilt binaries also executes native code with your full user privileges; there is no sandbox or permission prompt. Checksums/source-commit binding are integrity checks, not signatures—only install plugins and release archives you trust.

The base build's only embedding provider is `Api`; saved local connections remain in `embeddings.yaml` and report unavailable until their runtime plugin is enabled. The base build offers no model tools; install `tarpi-tool-call` to restore `roll_dice`, `random_choice`, `tarot_draw`, `search_chat`, `search_lorebook`, `character_info`, `get_time`, and `ask`. Git sync also requires the `tarpi-git-sync` plugin; `tarpi serve` / server `connect` stay built in and work with `--disable-plugins`.

Authoring and reference docs live in [docs/plugins/](docs/plugins/README.md). Hard rules are in [docs/plugins/AGENTS.md](docs/plugins/AGENTS.md). Plugin-specific usage, migration and testing docs live in each plugin repository (see [docs/plugins/README.md](docs/plugins/README.md#plugin-repository-docs)).

## Syncing between devices

One machine keeps the data, and the others connect to it:

```
# on the machine that keeps the data
tarpi serve

# on the other device, once, with the token that serve printed
tarpi connect <token>
```

The link is encrypted by default. tarpi can also sync through a Git repository such as GitHub, GitLab or Codeberg using the `tarpi-git-sync` plugin (provider `git`). Both options are covered in the [sync](docs/REFERENCE.md#sync) section.

## Troubleshooting

| Problem | Fix |
| --- | --- |
| `no API connection` | Open `/api`, set the address, then press `s` |
| Connection shown in red in the top bar | The backend can't be reached. Press `t` in `/api` to see why |
| Error mentioning chat completions | Use a **Chat completions** connection (generic chat or a catalog profile) |
| Replies are cut short or the model forgets things | Raise *Context size* in `/api`. Press `c` to copy the server's value |
| `command not found: tarpi` | `~/.local/bin` is not on your PATH |
| `encryption settings do not match` | Set `sync.server.encrypted` to the same value on both machines, then restart `serve` |
| Can't select text with the mouse | Drag inside a text box (this copies on release). Hold Shift for transcript text |
| Shift+Enter does nothing | Your terminal doesn't support the kitty keyboard protocol |

## Limits

tarpi has no group chats. Plugins are trusted native code with no sandbox; enable them only from sources you trust. Tool calling works only on chat-completion connections and needs a tool provider plugin. Local embedding runtimes need their provider plugin. Token counts used to trim history are estimates until the backend reports exact numbers. Sync copies whole files and does not merge changes inside a chat. The [limitations](docs/REFERENCE.md#limitations) section lists everything.

## Development

- `cargo test --workspace` runs the Rust test suite (host + plugin crates). Generated plugin references are checked by a drift test; `tests/plugin_e2e.sh` exercises install/CLI/sync with isolated XDG config; `scripts/plugin_bench.sh` records baseline numbers. CI builds one Api-only `tarpi` binary per supported target; optional runtimes live in plugin repos.
- [`tools/live-harness/`](tools/live-harness/README.md) drives the real binary in a pseudo-terminal against mock backends and checks the screen, the requests it sends and the files it writes.
- [`docs/LIVE_PROBES.md`](docs/LIVE_PROBES.md) describes optional probes that test each provider catalog profile against its real network endpoint.
- `release.sh` bumps the version, tags the release, waits for the release workflow, updates the AUR files, and pushes each AUR package over SSH.
- `dict/` holds the spell-checker word list, built by `tools/gen_dict.py`. `tools/async_audit.py` checks production code against the approved list of blocking calls.

## License

[MIT](https://github.com/qxb3/tarpi/blob/main/LICENSE)
