//! `tarpi m2v convert <model-dir> <output.m2v>`: convert a local Model2Vec
//! safetensors model (`model.safetensors` + `tokenizer.json`) into an `.m2v`
//! v1 packed static-embedding model for the LocalM2v embedding connection.
//!
//! No network access happens here: the user downloads the source model files
//! and asks tarpi to pack them.

use anyhow::{anyhow, bail, Context, Result};
use clap::{Parser, Subcommand};
use memmap2::Mmap;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Parser, Debug)]
#[command(
    name = "tarpi m2v",
    about = "Convert Model2Vec safetensors into packed .m2v embedding models",
    after_help = "EXAMPLES:\n  tarpi m2v convert ~/Downloads/blink-8M ~/models/blink-8m-256.m2v --verify\n  tarpi m2v convert ./potion-retrieval-32M ./potion.m2v --force"
)]
struct M2vArgs {
    #[command(subcommand)]
    command: M2vCommand,
}

#[derive(Subcommand, Debug)]
enum M2vCommand {
    /// Convert a local model directory to .m2v v1 (model.safetensors + tokenizer.json)
    Convert(ConvertArgs),
}

#[derive(Parser, Debug)]
#[command(name = "tarpi m2v convert")]
struct ConvertArgs {
    /// Directory containing model.safetensors (or 0_StaticEmbedding/) and tokenizer.json
    model_dir: PathBuf,
    /// Output .m2v file path
    output: PathBuf,
    /// Enable camelCase/PascalCase splitting in the m2v tokenizer (code models)
    #[arg(long)]
    split_camel: bool,
    /// Reopen the produced file and check cosine parity against the f32 source
    #[arg(long)]
    verify: bool,
    /// Overwrite an existing output file
    #[arg(long)]
    force: bool,
}

pub async fn run() -> Result<()> {
    let cli = M2vArgs::parse_from(std::env::args().skip(1));
    match cli.command {
        M2vCommand::Convert(args) => convert_command(args),
    }
}

fn convert_command(args: ConvertArgs) -> Result<()> {
    if args.output.exists() && !args.force {
        bail!(
            "output already exists: {} (pass --force to overwrite)",
            args.output.display()
        );
    }
    if let Some(parent) = args.output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating output directory {}", parent.display()))?;
        }
    }
    let prep = prepare_pack(&args.model_dir, args.split_camel)?;
    for warning in &prep.tok.warnings {
        eprintln!("warning: {warning}");
    }
    write_output_atomic(&args.output, &prep.bytes, args.force)?;
    println!(
        "wrote {} · {} dims · {} vocab · {:.2} MiB · crc32 0x{:08x}",
        args.output.display(),
        prep.dims,
        prep.vocab,
        prep.bytes.len() as f64 / (1024.0 * 1024.0),
        prep.checksum
    );
    if args.verify {
        let (samples, min_parity) = verify_parity_file(&args.output, &prep.source, &prep.tok)?;
        println!(
            "verified: {} samples · minimum cosine parity {min_parity:.6} (source f32)",
            samples
        );
    }
    Ok(())
}

/// Publish a new output file without ever replacing an existing path. Used as
/// a fallback when `hard_link` is unavailable or denied (for example Termux /
/// Android app sandboxes deny `link()` with EACCES).
fn publish_without_overwrite(path: &Path, bytes: &[u8]) -> Result<()> {
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut f) => {
            let res = f.write_all(bytes).and_then(|_| f.sync_all());
            drop(f);
            if let Err(e) = res {
                let _ = std::fs::remove_file(path);
                return Err(e).with_context(|| format!("writing {}", path.display()));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            bail!(
                "output already exists: {} (pass --force to overwrite)",
                path.display()
            )
        }
        Err(e) => Err(e).with_context(|| format!("writing {}", path.display())),
    }
}

/// Write the packed model atomically. Without `--force`, publish via a hard
/// link from a unique temp file when supported, falling back to exclusive
/// create-new publication; either way an existing output cannot be silently
/// clobbered by a race. With `--force`, atomically replace it.
fn write_output_atomic(path: &Path, bytes: &[u8], force: bool) -> Result<()> {
    if force {
        return crate::store::write_atomic(path, bytes, None)
            .with_context(|| format!("writing {}", path.display()));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .with_context(|| format!("creating output directory {}", parent.display()))?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("model.m2v");
    let mut tmp = PathBuf::new();
    let mut file = None;
    for attempt in 0..100u32 {
        tmp = parent.join(format!(".{name}.{}.{attempt}.tmp", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(f) => {
                file = Some(f);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("creating temporary output for {}", path.display()))
            }
        }
    }
    let Some(mut f) = file else {
        bail!(
            "could not create temporary output next to {}",
            path.display()
        );
    };
    let write_res = (|| -> Result<()> {
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    drop(f);
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("writing {}", path.display()));
    }
    match std::fs::hard_link(&tmp, path) {
        Ok(()) => {
            let _ = std::fs::remove_file(&tmp);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = std::fs::remove_file(&tmp);
            bail!(
                "output already exists: {} (pass --force to overwrite)",
                path.display()
            );
        }
        Err(_) => {
            let _ = std::fs::remove_file(&tmp);
            publish_without_overwrite(path, bytes)
        }
    }
}

fn find_model_file(dir: &Path) -> Result<PathBuf> {
    let candidates = [
        dir.join("model.safetensors"),
        dir.join("0_StaticEmbedding").join("model.safetensors"),
    ];
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| anyhow!("model.safetensors not found in {}", dir.display()))
}

fn find_tokenizer_file(dir: &Path) -> Result<PathBuf> {
    let candidates = [
        dir.join("tokenizer.json"),
        dir.join("0_StaticEmbedding").join("tokenizer.json"),
    ];
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| anyhow!("tokenizer.json not found in {}", dir.display()))
}

#[derive(Debug)]
struct TokenizerInfo {
    tokens: Vec<String>,
    flags: u16,
    warnings: Vec<String>,
}

/// Detect a Git LFS pointer stub. Plain `git clone` of a Hugging Face repo
/// leaves LFS-tracked files as ~130-byte text pointers unless git-lfs is
/// installed and pulls them; parsing that as safetensors/JSON produces
/// confusing errors like `HeaderTooLarge`.
fn lfs_pointer_error(path: &Path, bytes: &[u8]) -> Option<anyhow::Error> {
    if bytes.len() > 4096 {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let first = text.lines().next()?;
    if first != "version https://git-lfs.github.com/spec/v1"
        && first != "version https://hawser.github.com/spec/v1"
    {
        return None;
    }
    let size = text.lines().find_map(|line| {
        line.strip_prefix("size ")
            .and_then(|s| s.trim().parse::<u64>().ok())
    });
    let detail = match size {
        Some(size) => format!(" ({} bytes, pointer says {size} bytes)", bytes.len()),
        None => format!(" ({} bytes)", bytes.len()),
    };
    Some(anyhow!(
        "{} is a Git LFS pointer, not the real model file{detail}. Fetch the actual file first: run `git lfs pull` in the model directory, or download it directly from the model's Hugging Face page with e.g. `curl -L -o {} https://huggingface.co/<owner>/<model>/resolve/main/{}`, then retry",
        path.display(),
        path.display(),
        path.file_name().and_then(|n| n.to_str()).unwrap_or("model.safetensors")
    ))
}

fn read_text_source(path: &Path, what: &str) -> Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if let Some(err) = lfs_pointer_error(path, &bytes) {
        return Err(err.context(format!("reading {what} {}", path.display())));
    }
    String::from_utf8(bytes)
        .map_err(|e| anyhow!("{what} {} is not valid UTF-8: {e}", path.display()))
}

fn load_tokenizer(path: &Path, split_camel: bool) -> Result<TokenizerInfo> {
    let text = read_text_source(path, "tokenizer")?;
    let json: Value =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    let model = json
        .get("model")
        .ok_or_else(|| anyhow!("tokenizer.json has no model section"))?;
    let kind = model.get("type").and_then(Value::as_str).unwrap_or("");
    if kind != "WordPiece" {
        bail!(
            "unsupported tokenizer model '{kind}': .m2v v1 requires a WordPiece tokenizer (Model2Vec style)"
        );
    }
    if let Some(prefix) = model
        .get("continuing_subword_prefix")
        .and_then(Value::as_str)
    {
        if prefix != "##" {
            bail!("unsupported WordPiece continuing_subword_prefix '{prefix}': .m2v v1 uses '##'");
        }
    }
    let max_chars = model
        .get("max_input_chars_per_word")
        .and_then(Value::as_u64)
        .unwrap_or(100);
    let vocab = model
        .get("vocab")
        .and_then(Value::as_object)
        .ok_or_else(|| anyhow!("tokenizer.json has no WordPiece vocab"))?;
    if vocab.is_empty() {
        bail!("tokenizer vocab is empty");
    }
    let mut max_id = 0usize;
    for v in vocab.values() {
        let id = v
            .as_u64()
            .ok_or_else(|| anyhow!("tokenizer vocab ids must be non-negative integers"))?;
        let id = usize::try_from(id)
            .map_err(|_| anyhow!("tokenizer vocab id does not fit this platform"))?;
        max_id = max_id.max(id);
    }
    let n = max_id
        .checked_add(1)
        .ok_or_else(|| anyhow!("tokenizer vocab id overflow"))?;
    if n > 65_535 {
        bail!("vocab size {n} exceeds .m2v v1 limit of 65535 rows");
    }
    let mut tokens: Vec<Option<String>> = vec![None; n];
    for (tok, id) in vocab {
        let id = id.as_u64().unwrap_or(0);
        let id = usize::try_from(id)
            .map_err(|_| anyhow!("tokenizer vocab id does not fit this platform"))?;
        if id >= tokens.len() {
            bail!("tokenizer vocab id {id} out of range");
        }
        if tok.len() > u16::MAX as usize {
            bail!("token '{tok}' is longer than the .m2v u16 token length limit");
        }
        if tokens[id].is_some() {
            bail!("duplicate token id {id} in tokenizer vocab");
        }
        tokens[id] = Some(tok.clone());
    }
    if let Some(missing) = tokens.iter().position(|t| t.is_none()) {
        bail!("tokenizer vocab ids are not contiguous (missing id {missing})");
    }
    let tokens: Vec<String> = tokens.into_iter().map(|t| t.unwrap()).collect();

    let mut warnings = Vec::new();
    if max_chars > 64 {
        warnings.push(format!(
            "WordPiece max_input_chars_per_word is {max_chars}; m2v handles words up to 64 bytes and skips longer ones"
        ));
    }
    let lowercase = match json.get("normalizer") {
        None | Some(Value::Null) => false,
        Some(Value::Object(n)) => {
            let ty = n.get("type").and_then(Value::as_str).unwrap_or("");
            match ty {
                "BertNormalizer" => {
                    if n.get("strip_accents").and_then(Value::as_bool) == Some(true) {
                        bail!(
                            "unsupported tokenizer normalizer: BertNormalizer strip_accents=true is not supported by the .m2v v1 WordPiece tokenizer"
                        );
                    }
                    let clean = n.get("clean_text").and_then(Value::as_bool).unwrap_or(true);
                    let chinese = n
                        .get("handle_chinese_chars")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let accents = n.get("strip_accents").and_then(Value::as_bool);
                    if clean || chinese || accents != Some(false) {
                        warnings.push(
                            "BertNormalizer is approximated by m2v's ASCII WordPiece tokenizer; accented, control or CJK text may tokenize differently from the source model".to_string(),
                        );
                    }
                    n.get("lowercase").and_then(Value::as_bool).unwrap_or(true)
                }
                "Lowercase" => true,
                other => bail!(
                    "unsupported tokenizer normalizer '{other}': .m2v v1 conversion supports BertNormalizer or Lowercase"
                ),
            }
        }
        Some(_) => bail!("unsupported tokenizer normalizer: expected an object"),
    };
    match json.get("pre_tokenizer") {
        None | Some(Value::Null) => {}
        Some(Value::Object(p)) => {
            let ty = p.get("type").and_then(Value::as_str).unwrap_or("");
            if ty != "BertPreTokenizer" {
                bail!(
                    "unsupported tokenizer pre_tokenizer '{ty}': .m2v v1 conversion supports BertPreTokenizer"
                );
            }
        }
        Some(_) => bail!("unsupported tokenizer pre_tokenizer: expected an object"),
    }
    let mut flags = m2v::format::FLAG_WORDPIECE;
    if lowercase {
        flags |= m2v::format::FLAG_LOWERCASE;
    }
    if split_camel {
        flags |= m2v::format::FLAG_SPLIT_CAMEL;
    }
    Ok(TokenizerInfo {
        tokens,
        flags,
        warnings,
    })
}

fn check_config(model_dir: &Path, tok_path: &Path, cols: usize) -> Result<()> {
    let tok_dir = tok_path.parent().unwrap_or(model_dir);
    let candidates = [
        model_dir.join("config.json"),
        model_dir.join("0_StaticEmbedding").join("config.json"),
        tok_dir.join("config.json"),
    ];
    let Some(path) = candidates.into_iter().find(|p| p.is_file()) else {
        return Ok(());
    };
    let text = read_text_source(&path, "config")?;
    let cfg: Value =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    if let Some(hidden) = cfg.get("hidden_dim").and_then(Value::as_u64) {
        if usize::try_from(hidden).ok() != Some(cols) {
            bail!("config.json hidden_dim ({hidden}) does not match embeddings columns ({cols})");
        }
    }
    if cfg.get("normalize").and_then(Value::as_bool) == Some(false) {
        bail!(
            "config.json normalize: false is not supported (.m2v output is always L2-normalized)"
        );
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceDtype {
    F32,
    F16,
}

#[derive(Debug)]
struct SourceModel {
    mmap: Mmap,
    dtype: SourceDtype,
    rows: usize,
    cols: usize,
    data_offset: usize,
}

impl SourceModel {
    fn elem_size(&self) -> usize {
        match self.dtype {
            SourceDtype::F32 => 4,
            SourceDtype::F16 => 2,
        }
    }

    fn row_bytes(&self, row: usize) -> Result<&[u8]> {
        let stride = self
            .cols
            .checked_mul(self.elem_size())
            .ok_or_else(|| anyhow!("embedding row size overflow"))?;
        let start = self
            .data_offset
            .checked_add(
                row.checked_mul(stride)
                    .ok_or_else(|| anyhow!("embedding row offset overflow"))?,
            )
            .ok_or_else(|| anyhow!("embedding row offset overflow"))?;
        let end = start
            .checked_add(stride)
            .ok_or_else(|| anyhow!("embedding row end overflow"))?;
        self.mmap
            .get(start..end)
            .ok_or_else(|| anyhow!("embedding row outside mapped file"))
    }

    fn value(&self, raw: &[u8], col: usize) -> f32 {
        match self.dtype {
            SourceDtype::F32 => {
                let o = col * 4;
                f32::from_le_bytes([raw[o], raw[o + 1], raw[o + 2], raw[o + 3]])
            }
            SourceDtype::F16 => {
                let o = col * 2;
                half::f16::from_le_bytes([raw[o], raw[o + 1]]).to_f32()
            }
        }
    }

    fn add_row_to<const D: usize>(&self, row: usize, out: &mut [f32; D]) -> Result<()> {
        if row >= self.rows {
            return Err(anyhow!("source row {row} out of range"));
        }
        let raw = self.row_bytes(row)?;
        for (i, acc) in out.iter_mut().enumerate().take(D) {
            *acc += self.value(raw, i);
        }
        Ok(())
    }
}

fn load_embeddings(path: &Path) -> Result<SourceModel> {
    use std::io::Read;
    let mut file =
        std::fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let len = file
        .metadata()
        .with_context(|| format!("reading {}", path.display()))?
        .len();
    if len == 0 {
        bail!("model.safetensors is empty");
    }
    if len <= 4096 {
        let mut head = vec![0u8; len as usize];
        file.read_exact(&mut head)
            .with_context(|| format!("reading {}", path.display()))?;
        if let Some(err) = lfs_pointer_error(path, &head) {
            return Err(err.context(format!("reading {}", path.display())));
        }
    }
    // Safety: the mapping is read-only and treated as immutable for the
    // lifetime of SourceModel.
    let mmap =
        unsafe { Mmap::map(&file) }.with_context(|| format!("mapping {}", path.display()))?;
    let (dtype, rows, cols, data_offset) = {
        let st = safetensors::SafeTensors::deserialize(&mmap)
            .with_context(|| format!("parsing safetensors {}", path.display()))?;
        let names: Vec<String> = st.names().into_iter().map(|n| n.to_string()).collect();
        for unsupported in ["weights", "mapping"] {
            if names.iter().any(|n| n == unsupported) {
                bail!(
                    "tensor '{unsupported}' is not representable in .m2v v1; only plain Model2Vec embeddings are supported"
                );
            }
        }
        let tensor = st
            .tensor("embeddings")
            .or_else(|_| st.tensor("0"))
            .or_else(|_| st.tensor("embedding.weight"))
            .map_err(|_| {
                let transformer_like = names.iter().any(|n| {
                    n.starts_with("embeddings.word_embeddings")
                        || n.starts_with("encoder.layer.")
                        || n.starts_with("bert.encoder.")
                        || n.starts_with("model.encoder.")
                });
                let hint = if transformer_like {
                    "; this looks like a full transformer model, not a static Model2Vec model — export it to ONNX and use a LocalOnnx connection instead"
                } else {
                    ""
                };
                anyhow!(
                    "embeddings tensor not found (tried embeddings, 0, embedding.weight){hint}"
                )
            })?;
        let shape = tensor.shape();
        if shape.len() != 2 {
            bail!("embeddings tensor must be 2-D, got shape {shape:?}");
        }
        let (rows, cols) = (shape[0], shape[1]);
        if rows == 0 || cols == 0 {
            bail!("embeddings tensor is empty: {shape:?}");
        }
        if rows > 65_535 {
            bail!("embedding rows {rows} exceed .m2v v1 limit of 65535");
        }
        let dtype = match tensor.dtype() {
            safetensors::Dtype::F32 => SourceDtype::F32,
            safetensors::Dtype::F16 => SourceDtype::F16,
            safetensors::Dtype::I8 => bail!(
                "I8 safetensors embeddings are not supported: source quantization scales are not representable; convert from F32/F16 weights instead"
            ),
            other => bail!("unsupported embeddings dtype {other:?} (supported: F32, F16)"),
        };
        let elem = match dtype {
            SourceDtype::F32 => 4usize,
            SourceDtype::F16 => 2usize,
        };
        let expected = rows
            .checked_mul(cols)
            .and_then(|v| v.checked_mul(elem))
            .ok_or_else(|| anyhow!("embeddings tensor shape overflows address space"))?;
        let data = tensor.data();
        if data.len() != expected {
            bail!("embeddings tensor byte length does not match shape");
        }
        let base = mmap.as_ptr() as usize;
        let ptr = data.as_ptr() as usize;
        let data_offset = ptr
            .checked_sub(base)
            .filter(|off| {
                off.checked_add(data.len())
                    .is_some_and(|end| end <= mmap.len())
            })
            .ok_or_else(|| anyhow!("embeddings tensor data is outside the mapped file"))?;
        (dtype, rows, cols, data_offset)
    };
    Ok(SourceModel {
        mmap,
        dtype,
        rows,
        cols,
        data_offset,
    })
}

fn align_up(v: usize, align: usize) -> Result<usize> {
    v.checked_add(align - 1)
        .map(|x| x & !(align - 1))
        .ok_or_else(|| anyhow!("model layout offset overflow"))
}

#[derive(Debug)]
struct PreparedPack {
    bytes: Vec<u8>,
    dims: usize,
    vocab: usize,
    checksum: u32,
    source: SourceModel,
    tok: TokenizerInfo,
}

fn pack(source: &SourceModel, tok: &TokenizerInfo) -> Result<(Vec<u8>, u32)> {
    let rows = source.rows;
    let dims = source.cols;
    let vocab_size = tok.tokens.len();
    if rows != vocab_size {
        bail!(
            "embeddings rows ({rows}) do not match tokenizer vocab size ({vocab_size}); source model/tokenizer mismatch"
        );
    }
    if rows > 65_535 {
        bail!("vocab size {rows} exceeds .m2v v1 limit of 65535");
    }
    if dims == 0 {
        bail!("embedding dimension is zero");
    }
    let dims_u32 =
        u32::try_from(dims).map_err(|_| anyhow!("unsupported embedding dimensions {dims}"))?;
    if !crate::localm2v::SUPPORTED_DIMS.contains(&dims_u32) {
        bail!("unsupported embedding dimensions {dims} (supported: 256, 384, 512)");
    }
    let table_cap = vocab_size
        .checked_mul(2)
        .ok_or_else(|| anyhow!("vocab size overflow"))?
        .next_power_of_two()
        .max(4);
    if table_cap > u32::MAX as usize {
        bail!("vocab hash table capacity overflow");
    }
    let mask = table_cap - 1;

    let mut strings = Vec::new();
    let mut slots = vec![
        m2v::format::VocabSlot {
            hash: 0,
            str_offset: 0,
            str_len: 0,
            token_id: 0
        };
        table_cap
    ];
    for (tid, tok) in tok.tokens.iter().enumerate() {
        let bytes = tok.as_bytes();
        let str_offset = u32::try_from(strings.len())
            .map_err(|_| anyhow!("token string arena exceeds 4 GiB"))?;
        let str_end = strings
            .len()
            .checked_add(bytes.len())
            .ok_or_else(|| anyhow!("token string arena overflow"))?;
        if u32::try_from(str_end).is_err() {
            bail!("token string arena exceeds 4 GiB");
        }
        strings.extend_from_slice(bytes);
        let hash = m2v::format::fnv1a_64(bytes);
        let mut idx = (hash as usize) & mask;
        while slots[idx].hash != 0 {
            idx = (idx + 1) & mask;
        }
        slots[idx] = m2v::format::VocabSlot {
            hash,
            str_offset,
            str_len: u16::try_from(bytes.len()).map_err(|_| anyhow!("token string too long"))?,
            token_id: u16::try_from(tid).map_err(|_| anyhow!("token id out of range"))?,
        };
    }

    let vocab_offset = 64usize;
    let table_bytes = table_cap
        .checked_mul(std::mem::size_of::<m2v::format::VocabSlot>())
        .ok_or_else(|| anyhow!("vocab table size overflow"))?;
    let strings_offset = vocab_offset
        .checked_add(table_bytes)
        .ok_or_else(|| anyhow!("model layout overflow"))?;
    let scales_offset = align_up(
        strings_offset
            .checked_add(strings.len())
            .ok_or_else(|| anyhow!("model layout overflow"))?,
        4,
    )?;
    let weights_offset = align_up(
        scales_offset
            .checked_add(
                rows.checked_mul(4)
                    .ok_or_else(|| anyhow!("scales size overflow"))?,
            )
            .ok_or_else(|| anyhow!("model layout overflow"))?,
        32,
    )?;
    let weights_len = rows
        .checked_mul(dims)
        .ok_or_else(|| anyhow!("weights size overflow"))?;
    let total = weights_offset
        .checked_add(weights_len)
        .ok_or_else(|| anyhow!("model layout overflow"))?;

    let mut buf = Vec::new();
    buf.try_reserve_exact(total)
        .map_err(|e| anyhow!("not enough memory for .m2v output ({total} bytes): {e}"))?;
    buf.resize(total, 0u8);

    for (i, slot) in slots.iter().enumerate() {
        let off = vocab_offset + i * 16;
        buf[off..off + 8].copy_from_slice(&slot.hash.to_le_bytes());
        buf[off + 8..off + 12].copy_from_slice(&slot.str_offset.to_le_bytes());
        buf[off + 12..off + 14].copy_from_slice(&slot.str_len.to_le_bytes());
        buf[off + 14..off + 16].copy_from_slice(&slot.token_id.to_le_bytes());
    }
    buf[strings_offset..strings_offset + strings.len()].copy_from_slice(&strings);

    for row in 0..rows {
        let raw = source.row_bytes(row)?;
        let mut max_abs = 0f32;
        for col in 0..dims {
            let v = source.value(raw, col);
            if !v.is_finite() {
                bail!("embeddings tensor contains a non-finite value (row {row}, column {col})");
            }
            max_abs = max_abs.max(v.abs());
        }
        let scale = if max_abs > 0.0 {
            let s = max_abs / 127.0;
            if !s.is_normal() {
                bail!("embedding row {row} is too small to quantize safely");
            }
            s
        } else {
            1.0
        };
        let scale_off = scales_offset + row * 4;
        buf[scale_off..scale_off + 4].copy_from_slice(&scale.to_le_bytes());
        let wbase = weights_offset + row * dims;
        for col in 0..dims {
            let v = source.value(raw, col);
            let q = (v / scale).round().clamp(-127.0, 127.0) as i8;
            buf[wbase + col] = q as u8;
        }
    }

    let checksum = crc32fast::hash(&buf[64..]);
    let mut header = [0u8; 64];
    header[0..8].copy_from_slice(&m2v::format::MAGIC);
    header[8..10].copy_from_slice(&m2v::format::VERSION_V1.to_le_bytes());
    header[10..12].copy_from_slice(&tok.flags.to_le_bytes());
    header[12..16].copy_from_slice(&(dims as u32).to_le_bytes());
    header[16..20].copy_from_slice(&(rows as u32).to_le_bytes());
    header[20..24].copy_from_slice(&(table_cap as u32).to_le_bytes());
    // Model2Vec drops unknown tokens from pooling; tell m2v to skip them too.
    header[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
    header[28..32].copy_from_slice(&checksum.to_le_bytes());
    header[32..40].copy_from_slice(&(vocab_offset as u64).to_le_bytes());
    header[40..48].copy_from_slice(&(strings_offset as u64).to_le_bytes());
    header[48..56].copy_from_slice(&(scales_offset as u64).to_le_bytes());
    header[56..64].copy_from_slice(&(weights_offset as u64).to_le_bytes());
    buf[..64].copy_from_slice(&header);
    Ok((buf, checksum))
}

fn prepare_pack(model_dir: &Path, split_camel: bool) -> Result<PreparedPack> {
    let model_file = find_model_file(model_dir)?;
    let tok_file = find_tokenizer_file(model_dir)?;
    let tok = load_tokenizer(&tok_file, split_camel)?;
    let source = load_embeddings(&model_file)?;
    if !u32::try_from(source.cols)
        .ok()
        .is_some_and(|dims| crate::localm2v::SUPPORTED_DIMS.contains(&dims))
    {
        bail!(
            "unsupported embedding dimensions {} (supported: 256, 384, 512)",
            source.cols
        );
    }
    check_config(model_dir, &tok_file, source.cols)?;
    if source.rows != tok.tokens.len() {
        bail!(
            "embeddings rows ({}) do not match tokenizer vocab size ({}); source model/tokenizer mismatch",
            source.rows,
            tok.tokens.len()
        );
    }
    let (bytes, checksum) = pack(&source, &tok)?;
    Ok(PreparedPack {
        bytes,
        dims: source.cols,
        vocab: source.rows,
        checksum,
        source,
        tok,
    })
}

fn build_samples(tok: &TokenizerInfo) -> Result<Vec<String>> {
    let lower = (tok.flags & m2v::format::FLAG_LOWERCASE) != 0;
    let usable = |t: &str| {
        t.len() >= 2
            && t.len() <= 12
            && t.bytes().all(|b| b.is_ascii_alphabetic())
            && !t.starts_with("##")
            && (!lower || t.bytes().all(|b| !b.is_ascii_uppercase()))
    };
    let words: Vec<&str> = tok
        .tokens
        .iter()
        .map(String::as_str)
        .filter(|t| usable(t))
        .take(8)
        .collect();
    if words.is_empty() {
        bail!(
            "cannot build verification samples: tokenizer vocab has no suitable alphabetic tokens"
        );
    }
    let first = words[0];
    let second = words.get(1).copied().unwrap_or(first);
    let mut samples = Vec::new();
    let base: Vec<&str> = words.iter().take(4).copied().collect();
    samples.push(base.join(" "));
    let upper: Vec<String> = base
        .iter()
        .map(|w| {
            if lower {
                w.to_ascii_uppercase()
            } else {
                (*w).to_string()
            }
        })
        .collect();
    samples.push(upper.join(" "));
    samples.push(format!("{first}, {second}!"));
    samples.push(format!("{first} ☃☃☃ {second}"));
    Ok(samples)
}

/// Reference token IDs for the verification samples: ASCII whitespace /
/// punctuation splitting, optional lowercasing, exact vocabulary lookup, and
/// skipping unknown tokens (Model2Vec drops UNK). The sample words are whole
/// vocab entries, so no WordPiece subword fallback is needed here.
fn expected_ids(tok: &TokenizerInfo, vocab: &HashMap<&str, u32>, text: &str) -> Vec<u32> {
    let lower = (tok.flags & m2v::format::FLAG_LOWERCASE) != 0;
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        if b.is_ascii_punctuation() {
            i += 1;
        } else {
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && !bytes[i].is_ascii_punctuation()
            {
                i += 1;
            }
        }
        let raw = &bytes[start..i];
        let lowered: Vec<u8> = if lower {
            raw.iter().map(u8::to_ascii_lowercase).collect()
        } else {
            raw.to_vec()
        };
        let Ok(piece) = std::str::from_utf8(&lowered) else {
            continue;
        };
        if let Some(&id) = vocab.get(piece) {
            out.push(id);
        }
    }
    out
}

fn verify_parity_file(
    path: &Path,
    source: &SourceModel,
    tok: &TokenizerInfo,
) -> Result<(usize, f64)> {
    let samples = build_samples(tok)?;
    match source.cols {
        256 => verify_one_file::<256>(path, source, tok, &samples),
        384 => verify_one_file::<384>(path, source, tok, &samples),
        512 => verify_one_file::<512>(path, source, tok, &samples),
        other => bail!("cannot verify unsupported dims {other}"),
    }
}

fn verify_one_file<const D: usize>(
    path: &Path,
    source: &SourceModel,
    tok: &TokenizerInfo,
    samples: &[String],
) -> Result<(usize, f64)> {
    let emb = m2v::Embedder::<D>::open(
        path,
        m2v::OpenOptions {
            verify_checksum: true,
            max_tokens: crate::localm2v::MAX_TOKENS,
        },
    )
    .map_err(|e| anyhow!("verify open failed: {e}"))?;
    let vocab: HashMap<&str, u32> = tok
        .tokens
        .iter()
        .enumerate()
        .map(|(i, t)| (t.as_str(), i as u32))
        .collect();
    let mut checked = 0usize;
    let mut total_tokens = 0usize;
    let mut min_parity = 1.0f64;
    for sample in samples {
        let mut got_ids = Vec::new();
        emb.tokenize_each(sample, |id| got_ids.push(id));
        let expected = expected_ids(tok, &vocab, sample);
        if expected.is_empty() {
            continue;
        }
        if got_ids != expected {
            bail!(
                "tokenizer parity failed for {sample:?}: m2v produced {got_ids:?}, expected {expected:?}"
            );
        }
        let mut reference = [0f32; D];
        for id in &expected {
            let row = *id as usize;
            source
                .add_row_to::<D>(row, &mut reference)
                .map_err(|e| anyhow!("sample row {row}: {e}"))?;
        }
        let norm = reference.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm <= 0.0 || !norm.is_finite() {
            bail!("source reference embedding is zero or invalid for {sample:?}");
        }
        for v in &mut reference {
            *v /= norm;
        }
        let got = emb.embed(sample);
        let cos = m2v::cosine(&got, &reference);
        if !cos.is_finite() || cos < 0.99 {
            bail!("verification failed for {sample:?}: cosine parity {cos:.6} below 0.99");
        }
        min_parity = min_parity.min(cos as f64);
        checked += 1;
        total_tokens += expected.len();
    }
    if checked == 0 || total_tokens == 0 {
        bail!("verification failed: no known sample tokens were checked");
    }
    Ok((checked, min_parity))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tarpi-m2vpack-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_fixture(dir: &Path, dtype: &str, tokenizer_model: &str, extra_tensor: bool) {
        let tokens = ["hello", "world", "foo", "bar"];
        let vocab: serde_json::Map<String, Value> = tokens
            .iter()
            .enumerate()
            .map(|(i, t)| (t.to_string(), Value::from(i)))
            .collect();
        let tok = serde_json::json!({
            "normalizer": {"type": "BertNormalizer", "lowercase": true},
            "pre_tokenizer": {"type": "BertPreTokenizer"},
            "model": {
                "type": tokenizer_model,
                "vocab": vocab,
                "unk_token": "[UNK]"
            }
        });
        std::fs::write(dir.join("tokenizer.json"), tok.to_string()).unwrap();

        let rows = 4usize;
        let cols = 256usize;
        let mut raw = Vec::new();
        for r in 0..rows {
            for c in 0..cols {
                let v = ((r + 1) as f32) * 0.01 + (c as f32) * 0.001;
                match dtype {
                    "F16" => raw.extend_from_slice(&half::f16::from_f32(v).to_le_bytes()),
                    "I8" => raw.push((r as i8).wrapping_add(1) as u8),
                    _ => raw.extend_from_slice(&v.to_le_bytes()),
                }
            }
        }
        let main_len = raw.len();
        let mut header = serde_json::Map::new();
        header.insert(
            "embeddings".into(),
            serde_json::json!({
                "dtype": dtype,
                "shape": [rows, cols],
                "data_offsets": [0, main_len]
            }),
        );
        if extra_tensor {
            header.insert(
                "weights".into(),
                serde_json::json!({"dtype":"F32","shape":[rows],"data_offsets":[main_len, main_len + rows*4]}),
            );
            raw.extend(std::iter::repeat_n(0u8, rows * 4));
        }
        let header_bytes = serde_json::to_vec(&Value::Object(header)).unwrap();
        let pad = (8 - (header_bytes.len() % 8)) % 8;
        let mut file = Vec::new();
        file.extend_from_slice(&((header_bytes.len() + pad) as u64).to_le_bytes());
        file.extend_from_slice(&header_bytes);
        file.extend_from_slice(&vec![b' '; pad]);
        file.extend_from_slice(&raw);
        std::fs::write(dir.join("model.safetensors"), file).unwrap();
    }

    #[test]
    fn packs_and_verifies_a_model() {
        let dir = fixture_dir();
        write_fixture(&dir, "F32", "WordPiece", false);
        let prep = prepare_pack(&dir, false).unwrap();
        assert_eq!(prep.dims, 256);
        assert_eq!(prep.vocab, 4);
        assert_eq!(prep.bytes.len() % 32, 0);
        let out = dir.join("out.m2v");
        write_output_atomic(&out, &prep.bytes, false).unwrap();
        let (samples, min) = verify_parity_file(&out, &prep.source, &prep.tok).unwrap();
        assert!(samples >= 3, "samples checked: {samples}");
        assert!(min > 0.99, "parity {min}");
        let info = crate::localm2v::validate(out.to_str().unwrap()).unwrap();
        assert_eq!(info.dims, 256);
        // Without --force a second write must refuse and keep the file.
        let err = write_output_atomic(&out, &prep.bytes, false).unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
        write_output_atomic(&out, &prep.bytes, true).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn exclusive_publish_fallback_never_overwrites() {
        let dir = fixture_dir();
        let out = dir.join("fallback.m2v");
        publish_without_overwrite(&out, b"first").unwrap();
        let err = publish_without_overwrite(&out, b"second").unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
        assert_eq!(std::fs::read(&out).unwrap(), b"first");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn converts_f16_and_split_camel_and_rejects_i8() {
        let dir = fixture_dir();
        write_fixture(&dir, "F16", "WordPiece", false);
        let prep = prepare_pack(&dir, true).unwrap();
        assert!(prep.tok.flags & m2v::format::FLAG_SPLIT_CAMEL != 0);
        assert_eq!(prep.dims, 256);
        let out = dir.join("out.m2v");
        write_output_atomic(&out, &prep.bytes, false).unwrap();
        let (_samples, min) = verify_parity_file(&out, &prep.source, &prep.tok).unwrap();
        assert!(min > 0.99);
        let _ = std::fs::remove_dir_all(dir);

        let dir = fixture_dir();
        write_fixture(&dir, "I8", "WordPiece", false);
        let err = prepare_pack(&dir, false).unwrap_err().to_string();
        assert!(
            err.contains("I8 safetensors embeddings are not supported"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_unsupported_inputs_and_configs() {
        let dir = fixture_dir();
        write_fixture(&dir, "F32", "BPE", false);
        assert!(prepare_pack(&dir, false)
            .unwrap_err()
            .to_string()
            .contains("WordPiece"));
        let _ = std::fs::remove_dir_all(dir);

        let dir = fixture_dir();
        write_fixture(&dir, "F32", "WordPiece", true);
        assert!(prepare_pack(&dir, false)
            .unwrap_err()
            .to_string()
            .contains("weights"));
        let _ = std::fs::remove_dir_all(dir);

        let dir = fixture_dir();
        write_fixture(&dir, "F32", "WordPiece", false);
        // Unsupported config normalize: false / hidden_dim mismatch.
        std::fs::write(dir.join("config.json"), r#"{"normalize": false}"#).unwrap();
        assert!(prepare_pack(&dir, false)
            .unwrap_err()
            .to_string()
            .contains("normalize"));
        std::fs::write(
            dir.join("config.json"),
            r#"{"normalize": true, "hidden_dim": 64}"#,
        )
        .unwrap();
        assert!(prepare_pack(&dir, false)
            .unwrap_err()
            .to_string()
            .contains("hidden_dim"));
        std::fs::remove_file(dir.join("config.json")).unwrap();
        // Unsupported normalizer / pre-tokenizer.
        let tok_text = std::fs::read_to_string(dir.join("tokenizer.json")).unwrap();
        let mut tok: Value = serde_json::from_str(&tok_text).unwrap();
        tok["pre_tokenizer"] = serde_json::json!({"type": "Whitespace"});
        std::fs::write(dir.join("tokenizer.json"), tok.to_string()).unwrap();
        assert!(prepare_pack(&dir, false)
            .unwrap_err()
            .to_string()
            .contains("pre_tokenizer"));
        let mut tok: Value = serde_json::from_str(&tok_text).unwrap();
        tok["normalizer"] = serde_json::json!({"type": "NFKC"});
        std::fs::write(dir.join("tokenizer.json"), tok.to_string()).unwrap();
        assert!(prepare_pack(&dir, false)
            .unwrap_err()
            .to_string()
            .contains("normalizer"));
        let mut tok: Value = serde_json::from_str(&tok_text).unwrap();
        tok["normalizer"] = serde_json::json!({"type": "BertNormalizer", "strip_accents": true});
        std::fs::write(dir.join("tokenizer.json"), tok.to_string()).unwrap();
        assert!(prepare_pack(&dir, false)
            .unwrap_err()
            .to_string()
            .contains("strip_accents"));
        let mut tok: Value = serde_json::from_str(&tok_text).unwrap();
        tok["model"]["continuing_subword_prefix"] = serde_json::json!("@@");
        std::fs::write(dir.join("tokenizer.json"), tok.to_string()).unwrap();
        assert!(prepare_pack(&dir, false)
            .unwrap_err()
            .to_string()
            .contains("continuing_subword_prefix"));
        let _ = std::fs::remove_dir_all(dir);

        let dir = fixture_dir();
        assert!(prepare_pack(&dir, false).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reports_git_lfs_pointer_stubs_clearly() {
        let dir = fixture_dir();
        let pointer = "version https://git-lfs.github.com/spec/v1\noid sha256:9fb42e7cbc2991e70d8b0e617d5cd51a6f8acbef733a1c7ef86b458917ea870c\nsize 30720088\n";
        std::fs::write(dir.join("model.safetensors"), pointer).unwrap();
        std::fs::write(
            dir.join("tokenizer.json"),
            "{\"normalizer\": {\"type\": \"BertNormalizer\"}, \"pre_tokenizer\": {\"type\": \"BertPreTokenizer\"}, \"model\": {\"type\": \"WordPiece\", \"vocab\": {\"hello\": 0}}}",
        )
        .unwrap();
        let err = format!("{:#}", prepare_pack(&dir, false).unwrap_err());
        assert!(err.contains("Git LFS pointer"), "{err}");
        assert!(err.contains("30720088"), "{err}");
        assert!(err.contains("git lfs pull"), "{err}");
        assert!(err.contains("curl -L"), "{err}");

        // A pointer tokenizer.json is caught before JSON parsing too.
        std::fs::write(dir.join("tokenizer.json"), pointer).unwrap();
        let err = format!("{:#}", prepare_pack(&dir, false).unwrap_err());
        assert!(err.contains("tokenizer"), "{err}");
        assert!(err.contains("Git LFS pointer"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn samples_cover_case_punctuation_and_oov_and_reject_unknown_dims() {
        let dir = fixture_dir();
        write_fixture(&dir, "F32", "WordPiece", false);
        let prep = prepare_pack(&dir, false).unwrap();
        let samples = build_samples(&prep.tok).unwrap();
        assert_eq!(samples.len(), 4);
        assert!(samples[1].contains("HELLO"));
        assert!(samples[2].contains(','));
        assert!(samples[3].contains('☃'));
        let vocab: HashMap<&str, u32> = prep
            .tok
            .tokens
            .iter()
            .enumerate()
            .map(|(i, t)| (t.as_str(), i as u32))
            .collect();
        assert_eq!(
            expected_ids(&prep.tok, &vocab, &samples[3]),
            vec![0, 1],
            "OOV symbol is skipped"
        );
        let unusable = TokenizerInfo {
            tokens: vec!["1".into(), "☃".into(), "##".into()],
            flags: m2v::format::FLAG_WORDPIECE,
            warnings: Vec::new(),
        };
        assert!(build_samples(&unusable)
            .unwrap_err()
            .to_string()
            .contains("no suitable alphabetic tokens"));
        let _ = std::fs::remove_dir_all(dir);

        // Reject unsupported dimensions during prepare.
        let dir = fixture_dir();
        write_fixture(&dir, "F32", "WordPiece", false);
        // Rewrite safetensors with a 128-column F32 tensor and matching vocab.
        let tokens = ["hello", "world", "foo", "bar"];
        let vocab: serde_json::Map<String, Value> = tokens
            .iter()
            .enumerate()
            .map(|(i, t)| (t.to_string(), Value::from(i)))
            .collect();
        let tok = serde_json::json!({
            "normalizer": {"type": "BertNormalizer", "lowercase": true},
            "pre_tokenizer": {"type": "BertPreTokenizer"},
            "model": {"type": "WordPiece", "vocab": vocab, "unk_token": "[UNK]"}
        });
        std::fs::write(dir.join("tokenizer.json"), tok.to_string()).unwrap();
        let raw = vec![0u8; 4 * 128 * 4];
        let header = serde_json::json!({
            "embeddings": {"dtype":"F32","shape":[4,128],"data_offsets":[0,raw.len()]}
        });
        let hb = serde_json::to_vec(&header).unwrap();
        let pad = (8 - (hb.len() % 8)) % 8;
        let mut file = Vec::new();
        file.extend_from_slice(&((hb.len() + pad) as u64).to_le_bytes());
        file.extend_from_slice(&hb);
        file.extend_from_slice(&vec![b' '; pad]);
        file.extend_from_slice(&raw);
        std::fs::write(dir.join("model.safetensors"), file).unwrap();
        assert!(prepare_pack(&dir, false)
            .unwrap_err()
            .to_string()
            .contains("unsupported embedding dimensions 128"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn transformer_safetensors_gets_localonnx_hint() {
        let dir = fixture_dir();
        let emb_len = 4 * 768 * 4;
        let raw = vec![0u8; emb_len + 4];
        let header = serde_json::json!({
            "embeddings.word_embeddings.weight": {
                "dtype": "F32",
                "shape": [4, 768],
                "data_offsets": [0, emb_len]
            },
            "encoder.layer.0.attention.qkv_proj.weight": {
                "dtype": "F32",
                "shape": [1],
                "data_offsets": [emb_len, raw.len()]
            }
        });
        let hb = serde_json::to_vec(&header).unwrap();
        let pad = (8 - (hb.len() % 8)) % 8;
        let mut file = Vec::new();
        file.extend_from_slice(&((hb.len() + pad) as u64).to_le_bytes());
        file.extend_from_slice(&hb);
        file.extend_from_slice(&vec![b' '; pad]);
        file.extend_from_slice(&raw);
        let model = dir.join("transformer.safetensors");
        std::fs::write(&model, file).unwrap();
        let err = load_embeddings(&model).unwrap_err().to_string();
        assert!(err.contains("embeddings tensor not found"), "{err}");
        assert!(err.contains("LocalOnnx"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
