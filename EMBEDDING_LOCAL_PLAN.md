# Local Embedding Connections & `.m2v` Converter Plan

## Goal

Replace the flat, HTTP-only embedding settings with a connection-based setup:

- Multiple saved **embedding connections**, each of type **Api** or **Local**.
- **Lorebooks** and **Vector memory** each pick one connection with a `< >` selector.
- No tabs: one full-width form stacked top-to-bottom — a top **Connections**
  group (`+ new connection` + existing connections; press `e` on a selected
  connection to edit it in a modal; the edit hint only shows while a
  connection row is selected), then spaced **Lorebooks** and **Vector memory**
  groups. (UI revised after live use: the original left-side connection
  sidebar and inline connection settings were removed.)
- Add a **Local** backend using pure-Rust Model2Vec (`m2v`), so users who do not
  want to run or pay for an embedding service get local semantic matching on every
  supported target, including ARMv7 Linux and Termux ARMv7.
- **No built-in model downloads or model URLs.** Getting the model is the user's
  responsibility; they point a Local connection at a local `.m2v` file. If they have
  Model2Vec tensor files (`model.safetensors` + `tokenizer.json`), a subcommand
  converts them to the packed `.m2v` binary format.

Non-goals:

- No ONNX Runtime integration (benchmarked on real ARMv7 Termux hardware: ORT works
  but costs a 25 MB native runtime per target + 22–87 MB model + release/CI plumbing;
  Model2Vec was ~0.008 ms/query, ~0.12 ms/lore chunk, ~12–20 MB RSS).
- No downloader, Hugging Face client, or hosted-model fetcher in tarpi.
- No change to the matching algorithms, thresholds, chunking, LRU cache behavior,
  or the offline keyword/word fallback.

## Decisions / constraints

- **Local runtime:** `m2v` crate (pure Rust, `mmap`, NEON/AVX2 kernels, int8 rows).
  It adds ~0.4 MB to the binary in benchmark builds and has no native dependency
  or release-workflow change.
- **Supported local dimensions:** `256`, `384`, `512` (dispatch to
  `Embedder::<256>`, `Embedder::<384>`, `Embedder::<512>` based on the `.m2v`
  header). Reject other dimensions with a clear error in the Local connection.
- **Local model input:** a path to a `.m2v` file supplied by the user (absolute,
  `./relative`, or `~/...`; expand `~`). `OpenOptions { verify_checksum: true,
  max_tokens: 256 }`; validation errors are shown in the UI/status line.
- **Converter subcommand:** `tarpi m2v convert <model-dir> <output.m2v>` converts a
  local Model2Vec model directory into `.m2v` v1. It never touches the network.
- **Existing HTTP behavior stays default-compatible:** old `embeddings.yaml` files
  migrate to an Api connection and selectors; HTTP endpoints, auth, prefixes,
  input type, calibration, caching, and fallbacks remain the same.
- **`serve` / `connect`:** `embeddings.yaml` remains in the shared `system` sync
  set; `.m2v` model files and paths are local to each device. A synced Local
  connection on another device shows a missing-file error and falls back until
  the user fixes the path there.

## Research / benchmark status (done)

- [x] Benchmarked ORT + MiniLM vs `m2v` Model2Vec on real ARMv7 Termux hardware
      (32-bit `armeabi-v7a`, 8× Cortex-A55): `m2v` 8.6 MB model = 0.008 ms query,
      0.12 ms lore chunk, 1.4 s for 10k docs, ~12 MB RSS; 17.9 MB `.m2v` and 32 MB
      int8/512-d models remain sub-ms with RSS tracking model size.
- [x] Decided against embedding ONNX Runtime; chose `m2v` + user-supplied model
      files + converter subcommand.

## 1. Data model and migration (`src/embeddings.rs`, config)

### 1.1 New schema

```yaml
version: 2
connections:
  - id: "c1"              # stable reference id
    name: "OpenAI"        # display name, unique in UI
    kind: "api"           # "api" | "local"
    url: "https://api.openai.com/v1"
    api_key: ""
    model: "text-embedding-3-small"
  - id: "c2"
    name: "Local"
    kind: "local"
    model_path: "~/.local/share/tarpi/models/blink-8m-256.m2v"
lorebooks:
  enabled: false
  connection: "c1"        # id or empty
  query_mode: latest
  prefix_mode: auto
  query_prefix: ""
  entry_prefix: ""
  input_type: auto
  min_score: 35
  margin: 0
  results: 3
  timeout_ms: 5000
memory:
  enabled: true
  connection: "c1"
  timeout_ms: 5000
```

- Add `EmbeddingConnection`, `ConnectionKind` (`Api`, `Local`), and `ConnectionRef`
  types with serde defaults. Generate a short unique `id` when a connection is added
  (`uuid` is already a dependency; keep ids stable across renames).
- Keep `enabled`, `memory_enabled`, `query_mode`, `prefix_mode`, `query_prefix`,
  `entry_prefix`, `input_type`, `min_score`, `margin`, `results`, `timeout_ms`,
  and `memory_timeout_ms` semantics unchanged; move them into `lorebooks`/`memory`
  subconfigs.
- Remove `memory_use_lorebook` and the duplicated `memory_url`/`memory_api_key`/
  `memory_model`/`memory_timeout_ms` connection fields; Vector memory now selects
  its own connection. Keep `memory.timeout_ms` independent.
- Rewrite `RoleSpec`/`effective_prefixes`/`role_input_type_for`/`role_prefix_for`
  helpers to take the resolved connection (kind, URL/model) for the target scope.
  Auto prefixes and `input_type` are resolved per selected connection's model/URL;
  explicit Custom prefixes apply to whichever connection is selected. Local ignores
  `input_type` and network timeout.

### 1.2 Migration from current `embeddings.yaml`

- [x] Detect legacy flat files (no `connections` key) in `parse_config`.
- [x] Create one Api connection from legacy `url`/`api_key`/`model` when non-empty
      (named `"API"`), and reuse it for both scopes.
- [x] If `memory_use_lorebook == false` and legacy memory URL/model differ or are
      non-empty, create a second Api connection for Vector memory and select it for
      `memory.connection`.
- [x] Map `enabled` → `lorebooks.enabled`, `memory_enabled` → `memory.enabled`;
      default both selectors to the migrated connection (or empty when no connection).
- [x] Save only the new format after the next settings change; keep loading legacy
      files indefinitely and tolerate missing fields/unknown fields.
- [x] Update `ready()`, `configured()`, `memory_ready()`, `lorebook_indicator()`
      and remove `sync_memory_connection()`; resolve connection completeness by kind:
      Api needs URL + model, Local needs a non-empty path (file validity is checked
      when loading/testing).
- [x] Update `EmbeddingTestResult` if needed to report the backend kind/name in the
      calibration header (e.g. `local · 512 dimensions`), while keeping existing
      fields/tests compatible.

## 2. UI (`src/embedtui.rs`)

### 2.1 Layout

One full-width scrollable form with three stacked groups: **Connections**
(`+ new connection`, existing connection rows; `e` opens an Edit connection
modal), **Lorebooks**, **Vector memory**. No left sidebar, no tabs, and no
inline settings section in Connections. Header shows `Embeddings` plus a
compact status for lorebooks/vector memory.

```text
 Embeddings                                      lorebooks: on · memory: word matching

 Connections        Connection · Local
 * API                Name        Local
   Local              Type        Local (m2v, no network)
   + new              Model file  ~/.local/share/tarpi/models/blink-8m-256.m2v   [ready · 256d · 8.6 MiB]

                    Lorebooks
                      Enabled            [x] on
                      Connection         < Local >
                      Query              < Latest message >
                      Prefixes           < Auto >
                      Query prefix       (none)
                      Entry prefix       (none)
                      Input type         Auto (not used by Local)
                      Min score (%)      < 35% >
                      Relative margin    < 0% >
                      Max extra entries  < 3 per book >
                      Timeout (ms)       < not used by Local >

                    Vector memory
                      Use embeddings     [x] on
                      Connection         < API >
                      Timeout (ms)       < 5000 ms >

 ↑↓ select  ←→ change  Enter edit/action  Tab list  n new  d delete  t test  q quit
```

- **Left list:** saved connections with type indication (e.g. `Local`/`API` tag or
  marker in the row), `+ new` row at the bottom, `*` on the connection currently
  selected in the sidebar, and optional markers for connections referenced by
  Lorebooks/Vector memory. `n` opens a kind-picker modal (`Api` / `Local`) and adds a
  unique default-named connection (`API`, `API 2`, `Local`, `Local 2`). `d` asks for
  confirmation and deletes; if a scope referenced it, point that scope to the first
  remaining connection or empty when none remain. Selecting a sidebar connection
  changes which connection's details are shown/edited in the right form (like
  `/api`).
- **Right pane groups, spaced with blank lines:**
  1. **Connection · `<selected sidebar name>`** — `Name`, and kind-specific rows:
     - Api: `URL`, `API key`, `Model`.
     - Local: `Model file` (text edit path; `~` expansion; no manual URL/model name),
       plus read-only status row (`missing`, `invalid: ...`, `ready · 256d · 8.6 MiB`,
       or `unsupported dimensions`). Help line shows the converter hint:
       `Make a .m2v with: tarpi m2v convert <model-dir> <out.m2v>`.
  2. **Lorebooks** — `Enabled`, `Connection < name >`, `Query`, `Prefixes`,
     `Query prefix`, `Entry prefix`, `Input type`, `Min score (%)`,
     `Relative margin (%)`, `Max extra entries`, `Timeout (ms)`.
  3. **Vector memory** — `Use embeddings`, `Connection < name >`, `Timeout (ms)`, and
     the short explanatory lines about `/memory` tuning and word-matching fallback.
     Results/Skip/Match/Depth/Role/Template remain in `/memory`.
- **`< >` connection selectors:** new field kind `ConnectionSelector { scope }`.
  - Left/Right cycles through `config.connections` in list order, wrapping; displays
    `name (Api)` / `name (Local)` or `(none)` muted when the list is empty.
  - Never opens a text editor and never allows free-form input; Enter on the
    selector does not edit (optional: Enter/click arrows cycles like Left/Right).
  - If the selected connection id no longer exists, resolve to the first connection
    (or empty when none) when loading/rendering.
  - Save immediately to `embeddings.yaml` like the current screen; show the existing
    status message (`embedding settings saved` / error).
- **Kind-specific field availability:**
  - For a Local connection selected in a scope, `Timeout` and `Input type` render
    muted/read-only as not used; prefixes can stay Auto (no model-family prefix for
    Local) or Custom; threshold/margin/results/query and memory flags apply normally.
  - For Api, existing URL normalization, bearer key masking, model text edit, and
    timeout validation (100–120000 ms) stay as today.
- **Calibration (`t`):** tests the connection selected by the group containing the
  current form row (Lorebooks group → lorebook connection; Vector memory group →
  memory connection; sidebar focus → selected sidebar connection using the
  lorebooks query). Local test validates/loads the path live and shows dimensions,
  elapsed time, top entry scores, and errors (`file not found`, `invalid .m2v`,
  `checksum mismatch`, `unsupported dimensions`) instead of hanging on HTTP.
- [x] Rework `Field`/`FIELDS`/`MEMORY_FIELDS` into row kinds covering connection
      detail fields and scope fields; keep `field_label`, `field_help`, `field_value`,
      `field_line`, `field_locked` in sync.
- [x] Add sidebar state (`cur`, `focus_list`, `list_rect`, row hit areas), modal
      kind picker and delete confirm, mouse click/hover handling matching `/api`.
- [x] Add `ConnectionSelector` rendering with inline `< value >` arrows and cycling.
- [x] Add Local model-file path editor and validation/status row; no download action.
- [x] Update help/footer strings, empty-state message (`no connections yet: press n
      to add one`), and too-small/narrow layout handling.
- [x] Rework `/embedding` embedtui tests for the new layout: no tabs, both groups
      visible together, sidebar add/delete/kind picker, selector cycles only added
      connections, no manual selector editing, migration-driven selections, locked
      Local rows, `t` routing for Local/Api errors, immediate saves.

## 3. Local backend (`src/localembed.rs`)

- [x] Add module `localembed`:
  - Resolve `model_path` (`~`, relative/absolute), validate existence/readability,
    and open the `.m2v` with `OpenOptions { verify_checksum: true, max_tokens: 256 }`.
  - Read header dims (open header or try dims `256`, `384`, `512`; return a clear
    `unsupported dimensions: N` error for others).
  - Cache loaded embedders per `(canonical path, mtime, len)` in a process-wide map
    (`Mutex`/`OnceLock`; embedder must be cheap to share; avoid holding locks across
    `.await`). Reload if the file changes; surface load/checksum errors.
  - `embed_texts(path, texts) -> Result<Vec<Vec<f32>>, String>`: run lookups into
    stack arrays (`[f32; D]`), return owned vectors; m2v already L2-normalizes.
    Keep it synchronous/CPU-bound but quick; use `spawn_blocking` for large batches
    if needed.
  - `validate(path) -> Result<ModelInfo, String>` returning `{ dims, size, ready }`
    for UI status and calibration.
- [x] Use `m2v = "0.10"` in `Cargo.toml`; verify all release targets (Linux x86_64,
      aarch64, armv7; Android/Termux armv7/aarch64/x86_64) still build unchanged.
- [x] Add unit tests: valid fixture `.m2v`, missing file, corrupt/checksum mismatch,
      dimension dispatch/unsupported dims, cache invalidation on path change, output
      is normalized and deterministic.

## 4. Converter subcommand (`tarpi m2v convert`)

Add a subcommand (clap `Commands::M2v(Rest)` with module-owned `--help`, matching
`serve`/`connect` style) implemented in `src/m2vpack.rs`:

```text
tarpi m2v convert <model-dir> <output.m2v> [--split-camel] [--verify] [--force]
```

Input is a user-downloaded local Model2Vec directory (`model.safetensors`,
`tokenizer.json`, optional `config.json`); optional flags can point at explicit
tensor/tokenizer paths if useful. No network access in this command.

- [x] Add dependencies: `safetensors` (parse `model.safetensors`), `crc32fast`
      (payload checksum), reuse `m2v::format` types/constants (`Header`, `VocabSlot`,
      `fnv1a_64`, `MAGIC`, `VERSION_V1`, `FLAG_*`).
- [x] **Tensor loading:** find the 2-D embeddings tensor (`embeddings`, fallback `0`
      or `embedding.weight`); require shape `[vocab_size, dims]`, contiguous rows;
      support F32 (primary) and I8/F16 with clear errors for unsupported dtypes or
      extra `weights`/`mapping` tensors that v1 cannot represent.
- [x] **Tokenizer loading:** parse `tokenizer.json`; require a standard WordPiece
      `model.vocab` map (id 0..vocab_size contiguous, `vocab_size <= 65535`), reject
      unsupported tokenizers/pre-tokenizers/normalizers with actionable errors.
      Set `FLAG_LOWERCASE` from `BertNormalizer.lowercase`, `FLAG_WORDPIECE`, and
      `FLAG_SPLIT_CAMEL` only with `--split-camel`; resolve `unk_id` from
      `model.unk_token` (`u32::MAX` if absent); validate token byte lengths fit u16.
- [x] **Quantization:** deterministic symmetric per-row int8 quantization
      (`scale = max_abs(row) / 127`, zero rows → scale 1, round to nearest i8),
      write `row_scales` and i8 weights, no column scales (`FLAG_HAS_COL_SCALES`
      clear). Document that output is normalized cosine-parity close to source f32
      (expected >0.999 on normal rows).
- [x] **Writer:** emit `.m2v` v1 exactly per `m2v` SPEC: 64-byte header, pow2
      `table_cap` ≥ 2×vocab_size (load ≤ 50%), open-addressed vocab slots using
      `fnv1a_64` (0→1), UTF-8 token arena with offsets/lengths, 4-byte aligned
      scales, 32-byte aligned weights, CRC32 over bytes `[64..len]`; write to temp
      file + atomic rename (respect `--force`), print summary (`dims`, vocab,
      size, CRC32, output path).
- [x] **`--verify`:** reopen the produced file with `m2v::Embedder` (matching dims),
      embed sample vocabulary/token sequences, compare L2-normalized cosine against
      a simple f32 source-table mean-pool reference; fail non-zero if parity is below
      threshold (~0.99); also verifies header/layout/checksum.
- [x] **Errors/tests:** missing files, malformed safetensors, non-2D/wrong dtype,
      vocab > 65535, out-of-range token ids, non-WordPiece tokenizer, bad output path,
      `--force` behavior; tiny synthetic safetensors fixture test + round-trip verify
      + header invariants. Cross-compile `cargo check` for armv7 Linux/Android.
- [x] Update `src/main.rs` help text and `cmds`/README docs with usage and a note
      that users obtain the Model2Vec model files themselves (e.g. `model.safetensors`
      + `tokenizer.json` from a Model2Vec release) and convert locally.

## 5. Backend routing, cache, prompt paths

- [x] Refactor `RoleSpec` into a resolved backend spec:
      - Api: existing endpoint URL, API key, timeout, input_type, HTTP batching.
      - Local: model path + dims/model id; no URL/key/timeout/input_type; prefix
        applies if Custom, Auto resolves to empty for Local.
  - Resolve scope (`EmbedTarget::Lorebooks`/`Memory`) via its `connection` id from
    the new config; missing selection or missing/invalid Local path returns a clear
    `Err(String)` so existing keyword/word fallback runs.
- [x] `embed_cached` unchanged in structure but dispatches on backend; cache scope
      key now hashes backend kind + connection id/path/model + role + prefix +
      input_type (include dims/model identity), so Local and Api/vector spaces never
      collide and switching connections invalidates naturally. Keep LRU/`Arc<[f32]>`.
- [x] `embed_texts_spec`/`embed_texts_role` split into HTTP vs Local paths; Local
      returns normalized vectors (m2v output) and batch text loops work; keep
      existing `BATCH_SIZE` behavior for HTTP and add no network timeout for Local.
- [x] `calibrate`: resolve the target group's selected connection; for Local validate
      model + model dimension and score active entries using local vectors; error
      messages show path/model/file problems clearly. Always compute live (no cache)
      as today.
- [x] `prepare`/`prepare_memory`: use per-scope resolved connection; keep all
      threshold/margin/chunking/fallback logic unchanged. Ensure mixed configs work
      (e.g. Lorebooks on Local, Vector memory on Api, and vice versa).
- [x] Update `/lore`, `/memory`, `/prompt`, status messages/docs: indicators show
      `embeddings on` / `setup incomplete` based on kind-specific readiness; setup
      incomplete for Local when path empty or invalid (file validity can be reported
      when used/calibrated; don't spam filesystem checks unnecessarily).
- [x] Add tests: mixed scope connections, Local missing path fallback to keyword/word,
      Local vs Api cache key separation, selector changes invalidate cache scope, old
      config migration behavior, calibration Local error and ok path.

## 6. Docs and help

- [x] Update `README.md`: `/embedding` description, `embeddings.yaml` line, feature
      blurb (API or local Model2Vec connections; models are user-supplied).
- [x] Update `docs/REFERENCE.md` embedding setup / lorebook / memory / connect-sync
      sections (replace tab/URL/shared-connection text with connection list, Api/Local
      kinds, `< >` selectors, Local path + fallback, converter subcommand, note model
      files not synced).
- [x] Update command help in `src/main.rs` and `src/cmds.rs` (`/embedding` short
      description: embedding connections for lorebooks and vector memory).
- [x] Document converter workflow and supported Model2Vec/tokenizer constraints;
      note `.m2v` v1 vocab ≤ 65535 and supported local dims 256/384/512.

## 7. Verification / release checks

- [x] `cargo test` (all new + existing tests).
- [x] `cargo clippy` / formatting as used by repo.
- [x] `cargo build --release` for host; cross-check `armv7-unknown-linux-gnueabihf`
      and `armv7-linux-androideabi` (host NDK, no dependency breakage) and existing
      release workflow targets untouched.
- [x] Manual smoke: legacy `embeddings.yaml` loads/migrates; add Api + Local
      connections; add kind picker/delete confirm; selectors cycle and save; missing
      Local file falls back; converted `blink-8m-256.m2v` works via Local; `t`
      calibration shows dimensions/scores; `/lore`, `/memory`, `/prompt` still work.
- [x] Manual on real ARMv7 Termux device: build host-side binary, push, convert a
      Model2Vec model with `tarpi m2v convert`, load/embed via a Local connection,
      confirm sub-ms embeddings and low RSS.

## 8. Docs: recommended models and converter usage (append to README / `docs/REFERENCE.md`)

Add a short "Local embeddings (Model2Vec)" docs subsection. State that **tarpi does
not download models**: the user fetches a model or pre-packed `.m2v` themselves,
points a Local connection at it, and uses the converter when starting from raw
Model2Vec tensor files. Check each model card's license before redistribution.

### Recommended models

**Laptop / desktop (x86_64, aarch64; ample RAM and disk):**

- [potion-retrieval-32M](https://huggingface.co/minishlab/potion-retrieval-32M) —
  512-d, high-recall retrieval; ~124 MB f32 source → ~32 MB `.m2v` with the
  converter. Good pick for large lorebooks and vector memory.
- [potion-base-32M](https://huggingface.co/minishlab/potion-base-32M) — 512-d,
  general-purpose 32M model; ~124 MB f32 source → ~32 MB `.m2v`.
- [blink-code-16M](https://huggingface.co/minishlab/blink-code-16M) — 256-d,
  code/technical-text oriented; also available pre-packed as
  `blink-code-16m-256.m2v` (17.9 MB) in
  [dataDaemon/m2v-models](https://huggingface.co/dataDaemon/m2v-models).
- [potion-base-8M](https://huggingface.co/minishlab/potion-base-8M) — 256-d,
  ~30 MB f32 source → ~9 MB `.m2v`; balanced general model.

**ARM / Termux (ARMv7 and ARM64 phones, low RAM):**

- Prefer the ready-to-run **`blink-8m-256.m2v`** (8.6 MB, 256-d, ~12 MB RSS,
  sub-millisecond embeddings even on 32-bit ARMv7) from
  [dataDaemon/m2v-models](https://huggingface.co/dataDaemon/m2v-models). Its raw
  source is [minishlab/blink-8M](https://huggingface.co/minishlab/blink-8M)
  (256-d, ~31 MB f32) if you want to convert it yourself.
- If it fits on the device, `blink-code-16m-256.m2v` (17.9 MB) is the next-smallest
  pre-packed option; avoid converting 124 MB f32 512-d models on-device unless you
  have RAM/swap headroom — convert those on a laptop and copy the `.m2v` to the
  phone.

### How to use the subcommand

1. Download the Model2Vec files yourself (no network access in tarpi):

   ```sh
   # Example: raw Model2Vec model directory from Hugging Face (user-initiated)
   # Put config.json, tokenizer.json and model.safetensors into a folder.
   ```

2. Convert the local directory to `.m2v` v1 (run on a computer recommended for
   large models; works on Termux too):

   ```sh
   tarpi m2v convert ~/Downloads/potion-retrieval-32M ~/models/potion-retrieval-32M.m2v --verify
   ```

   Options: `--verify` reopens the result with `m2v` and checks cosine parity
   against the source f32 table; `--split-camel` enables camelCase splitting for
   code-oriented tokenizers; `--force` overwrites an existing output file.
   The command prints dimensions, vocabulary size, file size, CRC32 and `--verify`
   parity.

3. Skip the converter if using a pre-packed `.m2v` (copy/download it wherever you
   keep models), then in tarpi open `/embedding`:

   - press `n` on the **Connections** sidebar, choose **Local**,
   - set **Model file** to the `.m2v` path (e.g.
     `~/models/potion-retrieval-32M.m2v` or
     `~/models/blink-8m-256.m2v`),
   - use the **Lorebooks** / **Vector memory** `< >` selectors to pick that Local
     connection (or point one scope at an Api connection), and
   - press `t` to verify the file loads and see dimensions/scores.

   Supported local dimensions are 256, 384 and 512; `.m2v` v1 requires a WordPiece
   tokenizer with vocabulary ≤ 65,535 rows. Model files are not synced by
   `serve`/`connect` — each device needs its own local copy/path.
