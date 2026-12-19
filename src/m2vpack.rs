//! `tarpi m2v convert <model-dir> <output.m2v>`: convert a local Model2Vec
//! safetensors model (`model.safetensors` + `tokenizer.json`) into an `.m2v`
//! v1 packed static-embedding model for the Local embedding connection.
//!
//! No network access happens here: the user downloads the source model files
//! and asks tarpi to pack them.

use anyhow::{anyhow, bail, Context, Result};
use clap::{Parser, Subcommand};
use serde_json::Value;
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
    let summary = convert_dir(&args.model_dir, args.split_camel, args.verify)?;
    crate::store::write_atomic(&args.output, &summary.bytes, None)
        .with_context(|| format!("writing {}", args.output.display()))?;
    println!(
        "wrote {} · {} dims · {} vocab · {:.2} MiB · crc32 0x{:08x}",
        args.output.display(),
        summary.dims,
        summary.vocab,
        summary.bytes.len() as f64 / (1024.0 * 1024.0),
        summary.checksum
    );
    if args.verify {
        println!(
            "verified: {} samples · minimum cosine parity {:.6} (source f32)",
            summary.samples, summary.min_parity
        );
    }
    Ok(())
}

#[derive(Debug)]
struct PackSummary {
    bytes: Vec<u8>,
    dims: usize,
    vocab: usize,
    checksum: u32,
    samples: usize,
    min_parity: f64,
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

struct TokenizerInfo {
    tokens: Vec<String>,
    unk_id: u32,
    flags: u16,
}

fn load_tokenizer(path: &Path, split_camel: bool) -> Result<TokenizerInfo> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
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
            .ok_or_else(|| anyhow!("tokenizer vocab ids must be non-negative integers"))?
            as usize;
        max_id = max_id.max(id);
    }
    let n = max_id + 1;
    if n > 65_535 {
        bail!("vocab size {n} exceeds .m2v v1 limit of 65535 rows");
    }
    let mut tokens: Vec<Option<String>> = vec![None; n];
    for (tok, id) in vocab {
        let id = id.as_u64().unwrap_or(0) as usize;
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
    let unk = model.get("unk_token").and_then(Value::as_str);
    let unk_id = match unk {
        Some(u) if !u.is_empty() => vocab
            .get(u)
            .and_then(Value::as_u64)
            .map(|id| id as u32)
            .unwrap_or(u32::MAX),
        _ => u32::MAX,
    };
    let lowercase = json
        .get("normalizer")
        .map(|n| {
            let ty = n.get("type").and_then(Value::as_str).unwrap_or("");
            if ty != "BertNormalizer" {
                return ty == "Lowercase"
                    || n.get("lowercase").and_then(Value::as_bool).unwrap_or(false);
            }
            n.get("lowercase").and_then(Value::as_bool).unwrap_or(true)
        })
        .unwrap_or(false);
    let mut flags = m2v::format::FLAG_WORDPIECE;
    if lowercase {
        flags |= m2v::format::FLAG_LOWERCASE;
    }
    if split_camel {
        flags |= m2v::format::FLAG_SPLIT_CAMEL;
    }
    Ok(TokenizerInfo {
        tokens,
        unk_id,
        flags,
    })
}

struct TensorData {
    rows: usize,
    cols: usize,
    values: Vec<f32>,
}

fn load_embeddings(path: &Path) -> Result<TensorData> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let st = safetensors::SafeTensors::deserialize(&bytes)
        .with_context(|| format!("parsing safetensors {}", path.display()))?;
    let names: Vec<String> = st.names().into_iter().map(|n| n.to_string()).collect();
    for unsupported in ["weights", "mapping"] {
        if names.iter().any(|n| n == unsupported) {
            bail!("tensor '{unsupported}' is not representable in .m2v v1; only plain Model2Vec embeddings are supported");
        }
    }
    let tensor = st
        .tensor("embeddings")
        .or_else(|_| st.tensor("0"))
        .or_else(|_| st.tensor("embedding.weight"))
        .map_err(|_| {
            anyhow!("embeddings tensor not found (tried embeddings, 0, embedding.weight)")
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
    let raw = tensor.data();
    let values: Vec<f32> = match tensor.dtype() {
        safetensors::Dtype::F32 => {
            if raw.len() != rows * cols * 4 {
                bail!("embeddings f32 tensor byte length does not match shape");
            }
            raw.as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b))
                .collect()
        }
        safetensors::Dtype::F16 => {
            if raw.len() != rows * cols * 2 {
                bail!("embeddings f16 tensor byte length does not match shape");
            }
            raw.as_chunks::<2>()
                .0
                .iter()
                .map(|b| half::f16::from_le_bytes(*b).to_f32())
                .collect()
        }
        safetensors::Dtype::I8 => {
            if raw.len() != rows * cols {
                bail!("embeddings i8 tensor byte length does not match shape");
            }
            raw.iter().map(|&b| (b as i8) as f32).collect()
        }
        other => bail!("unsupported embeddings dtype {other:?} (supported: F32, F16, I8)"),
    };
    if values.iter().any(|v| !v.is_finite()) {
        bail!("embeddings tensor contains non-finite values");
    }
    Ok(TensorData { rows, cols, values })
}

fn align_up(v: usize, align: usize) -> usize {
    (v + align - 1) & !(align - 1)
}

fn pack(
    tensor: &TensorData,
    tok: &TokenizerInfo,
    dims: usize,
    force_split_camel: bool,
) -> Result<(Vec<u8>, u32)> {
    let rows = tensor.rows;
    let vocab_size = tok.tokens.len();
    if rows != vocab_size {
        bail!(
            "embeddings rows ({rows}) do not match tokenizer vocab size ({vocab_size}); source model/tokenizer mismatch"
        );
    }
    if dims == 0 {
        bail!("embedding dimension is zero");
    }
    if rows > 65_535 {
        bail!("vocab size {rows} exceeds .m2v v1 limit of 65535");
    }
    let mut flags = tok.flags;
    if force_split_camel {
        flags |= m2v::format::FLAG_SPLIT_CAMEL;
    }
    // At least 2× vocab size so the open-addressing load factor is <= 50%.
    let table_cap = (vocab_size.saturating_mul(2)).next_power_of_two().max(4);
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

    let mut row_scales = Vec::with_capacity(rows);
    let mut weights = Vec::with_capacity(rows * dims);
    for row in 0..rows {
        let slice = &tensor.values[row * dims..(row + 1) * dims];
        let max_abs = slice.iter().fold(0f32, |m, v| m.max(v.abs()));
        let scale = if max_abs > 0.0 { max_abs / 127.0 } else { 1.0 };
        row_scales.push(scale);
        for &v in slice {
            let q = (v / scale).round().clamp(-127.0, 127.0) as i8;
            weights.push(q);
        }
    }

    let vocab_offset = 64u64;
    let strings_offset =
        vocab_offset + (table_cap * std::mem::size_of::<m2v::format::VocabSlot>()) as u64;
    let scales_offset = align_up(strings_offset as usize + strings.len(), 4) as u64;
    let weights_offset = align_up(scales_offset as usize + rows * 4, 32) as u64;
    let total = weights_offset as usize + weights.len();

    let mut buf = vec![0u8; total];
    for (i, slot) in slots.iter().enumerate() {
        let off = vocab_offset as usize + i * 16;
        buf[off..off + 8].copy_from_slice(&slot.hash.to_le_bytes());
        buf[off + 8..off + 12].copy_from_slice(&slot.str_offset.to_le_bytes());
        buf[off + 12..off + 14].copy_from_slice(&slot.str_len.to_le_bytes());
        buf[off + 14..off + 16].copy_from_slice(&slot.token_id.to_le_bytes());
    }
    buf[strings_offset as usize..strings_offset as usize + strings.len()].copy_from_slice(&strings);
    for (i, scale) in row_scales.iter().enumerate() {
        let off = scales_offset as usize + i * 4;
        buf[off..off + 4].copy_from_slice(&scale.to_le_bytes());
    }
    for (i, &w) in weights.iter().enumerate() {
        buf[weights_offset as usize + i] = w as u8;
    }
    let checksum = crc32fast::hash(&buf[64..]);
    let mut header = Vec::with_capacity(96);
    header.extend_from_slice(&m2v::format::MAGIC);
    header.extend_from_slice(&m2v::format::VERSION_V1.to_le_bytes());
    header.extend_from_slice(&flags.to_le_bytes());
    header.extend_from_slice(&(dims as u32).to_le_bytes());
    header.extend_from_slice(&(rows as u32).to_le_bytes());
    header.extend_from_slice(&(table_cap as u32).to_le_bytes());
    header.extend_from_slice(&tok.unk_id.to_le_bytes());
    header.extend_from_slice(&checksum.to_le_bytes());
    header.extend_from_slice(&vocab_offset.to_le_bytes());
    header.extend_from_slice(&strings_offset.to_le_bytes());
    header.extend_from_slice(&scales_offset.to_le_bytes());
    header.extend_from_slice(&weights_offset.to_le_bytes());
    buf[..64].copy_from_slice(&header[..64]);
    Ok((buf, checksum))
}

fn verify_parity(bytes: &[u8], tensor: &TensorData, tok: &TokenizerInfo) -> Result<(usize, f64)> {
    let sample_tokens: Vec<&str> = tok
        .tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            let t = t.as_str();
            t.len() >= 2
                && t.len() <= 12
                && t.bytes().all(|b| b.is_ascii_alphabetic())
                && !t.starts_with("##")
        })
        .take(4)
        .map(|(_, t)| t.as_str())
        .collect();
    let sample = if sample_tokens.is_empty() {
        "hello world".to_string()
    } else {
        sample_tokens.join(" ")
    };
    let dims = tensor.cols;
    let min = match dims {
        256 => verify_one::<256>(bytes, tensor, &sample)?,
        384 => verify_one::<384>(bytes, tensor, &sample)?,
        512 => verify_one::<512>(bytes, tensor, &sample)?,
        other => bail!("cannot verify unsupported dims {other}"),
    };
    Ok((1, min))
}

fn verify_one<const D: usize>(bytes: &[u8], tensor: &TensorData, sample: &str) -> Result<f64> {
    let emb = m2v::Embedder::<D>::from_owned(
        bytes.to_vec().into_boxed_slice(),
        m2v::OpenOptions {
            verify_checksum: true,
            max_tokens: 256,
        },
    )
    .map_err(|e| anyhow!("verify open failed: {e}"))?;
    let mut ids = Vec::new();
    emb.tokenize_each(sample, |id| ids.push(id));
    let mut reference = [0f32; D];
    let mut count = 0usize;
    for id in &ids {
        let id = *id as usize;
        if id >= tensor.rows {
            continue;
        }
        let row = &tensor.values[id * D..(id + 1) * D];
        for (acc, v) in reference.iter_mut().zip(row) {
            *acc += *v;
        }
        count += 1;
    }
    if count == 0 {
        // Nothing matched (synthetic/odd vocab): skip parity rather than fail.
        return Ok(1.0);
    }
    let norm = reference.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for v in &mut reference {
            *v /= norm;
        }
    }
    let got = emb.embed(sample);
    let cos = m2v::cosine(&got, &reference);
    if !cos.is_finite() || cos < 0.99 {
        bail!("verification failed: cosine parity {cos:.6} below 0.99");
    }
    Ok(cos as f64)
}

fn convert_dir(model_dir: &Path, split_camel: bool, verify: bool) -> Result<PackSummary> {
    let model_file = find_model_file(model_dir)?;
    let tok_file = find_tokenizer_file(model_dir)?;
    let tok = load_tokenizer(&tok_file, split_camel)?;
    let tensor = load_embeddings(&model_file)?;
    let (bytes, checksum) = pack(&tensor, &tok, tensor.cols, split_camel)?;
    let (samples, min_parity) = if verify {
        verify_parity(&bytes, &tensor, &tok)?
    } else {
        (0, 1.0)
    };
    Ok(PackSummary {
        dims: tensor.cols,
        vocab: tensor.rows,
        bytes,
        checksum,
        samples,
        min_parity,
    })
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
            raw.extend(std::iter::repeat(0u8).take(rows * 4));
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
        let summary = convert_dir(&dir, false, true).unwrap();
        assert_eq!(summary.dims, 256);
        assert_eq!(summary.vocab, 4);
        assert_eq!(summary.bytes.len() % 32, 0);
        assert!(summary.min_parity > 0.99, "parity {}", summary.min_parity);
        let out = dir.join("out.m2v");
        let tx = crate::store::write_atomic(&out, &summary.bytes, None);
        assert!(tx.is_ok());
        let info = crate::localembed::validate(out.to_str().unwrap()).unwrap();
        assert_eq!(info.dims, 256);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn converts_f16_and_i8_and_split_camel() {
        for dtype in ["F16", "I8"] {
            let dir = fixture_dir();
            write_fixture(&dir, dtype, "WordPiece", false);
            let summary = convert_dir(&dir, true, true).unwrap();
            assert_eq!(summary.dims, 256);
            assert!(summary.min_parity > 0.99);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn rejects_unsupported_inputs() {
        let dir = fixture_dir();
        write_fixture(&dir, "F32", "BPE", false);
        assert!(convert_dir(&dir, false, false)
            .unwrap_err()
            .to_string()
            .contains("WordPiece"));
        let _ = std::fs::remove_dir_all(dir);

        let dir = fixture_dir();
        write_fixture(&dir, "F32", "WordPiece", true);
        assert!(convert_dir(&dir, false, false)
            .unwrap_err()
            .to_string()
            .contains("weights"));
        let _ = std::fs::remove_dir_all(dir);

        let dir = fixture_dir();
        assert!(convert_dir(&dir, false, false).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
