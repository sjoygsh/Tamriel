//! Optional, offline sentence embeddings (all-MiniLM-L6-v2, ONNX) as a relevance
//! feature. `prepare` downloads the model once; ranking never goes online.

use crate::config::Config;
use crate::{nexus_api, util, Res};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tract_onnx::prelude::*;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

const REPO: &str = "sentence-transformers/all-MiniLM-L6-v2";
const REVISION: &str = "1110a243fdf4706b3f48f1d95db1a4f5529b4d41";
const MAX_TOKENS: usize = 256;

type Plan = Arc<TypedRunnableModel>;

struct Model {
    folder: PathBuf,
    network: InferenceModel,
    vocab: HashMap<String, i64>,
    /// Ready-to-run networks by input length.
    plans: HashMap<usize, Plan>,
    known: HashMap<String, Arc<Vec<f32>>>,
}

static MODEL: Mutex<Option<Model>> = Mutex::new(None);

fn folder(cfg: &Config) -> PathBuf {
    let set = cfg.text("semantic_model_dir");
    if set.is_empty() { cfg.file("semantic-model") } else { set.into() }
}

fn load(folder: &Path) -> Res<Model> {
    let tokenizer: Value = serde_json::from_slice(&std::fs::read(folder.join("tokenizer.json")).map_err(util::err)?)
        .map_err(util::err)?;
    let vocab: HashMap<String, i64> = tokenizer["model"]["vocab"].as_object().ok_or("the tokenizer has no vocabulary")?
        .iter().filter_map(|(word, id)| Some((word.clone(), id.as_i64()?))).collect();
    if ["[CLS]", "[SEP]", "[UNK]"].iter().any(|t| !vocab.contains_key(*t)) {
        return Err("unsupported tokenizer".into());
    }
    let network = tract_onnx::onnx().model_for_path(folder.join("model.onnx")).map_err(|e| format!("{e:#}"))?;
    Ok(Model { folder: folder.into(), network, vocab, plans: HashMap::new(), known: HashMap::new() })
}

/// Run `f` with the prepared model; None when there is none.
fn with_model<T>(cfg: &Config, f: impl FnOnce(&mut Model) -> Res<T>) -> Option<Res<T>> {
    let folder = folder(cfg);
    if std::env::var("ND_DISABLE_SEMANTIC").is_ok_and(|v| v == "1") || !folder.join("model.onnx").is_file()
        || !folder.join("tokenizer.json").is_file() {
        return None;
    }
    let mut slot = MODEL.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_none_or(|m| m.folder != folder) {
        match load(&folder) {
            Ok(model) => *slot = Some(model),
            Err(e) => return Some(Err(e)),
        }
    }
    slot.as_mut().map(f)
}

/// BERT's uncased WordPiece: lowercase, no accents, punctuation on its own.
fn tokens(vocab: &HashMap<String, i64>, text: &str) -> Vec<i64> {
    let lone = |c: char| c.is_ascii_punctuation() || crate::re!(r"^\p{P}$").is_match(c.encode_utf8(&mut [0; 4]))
        || matches!(c as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x20000..=0x2CEAF | 0xF900..=0xFAFF | 0x2F800..=0x2FA1F);
    let mut spaced = String::new();
    for c in text.nfd().filter(|c| !is_combining_mark(*c)).flat_map(char::to_lowercase) {
        if c.is_whitespace() {
            spaced.push(' ');
        } else if lone(c) {
            spaced.extend([' ', c, ' ']);
        } else if !c.is_control() && c != '\u{fffd}' && !crate::re!(r"^\p{C}$").is_match(c.encode_utf8(&mut [0; 4])) {
            spaced.push(c);
        }
    }
    let mut out = vec![vocab["[CLS]"]];
    for word in spaced.split_whitespace() {
        let chars: Vec<char> = word.chars().collect();
        let (mut pieces, mut start) = (Vec::new(), 0);
        while start < chars.len() && chars.len() <= 100 {
            let found = (start + 1..=chars.len()).rev().find_map(|end| {
                let piece: String = chars[start..end].iter().collect();
                let id = vocab.get(&if start > 0 { format!("##{piece}") } else { piece })?;
                Some((*id, end))
            });
            let Some((id, end)) = found else { break };
            pieces.push(id);
            start = end;
        }
        if start < chars.len() {
            pieces = vec![vocab["[UNK]"]]; // a word is known whole or not at all
        }
        out.extend(pieces);
    }
    out.truncate(MAX_TOKENS - 1);
    out.push(vocab["[SEP]"]);
    out
}

impl Model {
    /// The network for inputs of `len` tokens.
    fn plan(&mut self, len: usize) -> TractResult<Plan> {
        if let Some(plan) = self.plans.get(&len) {
            return Ok(plan.clone());
        }
        let mut network = self.network.clone();
        for i in 0..network.input_outlets()?.len() {
            network = network.with_input_fact(i, InferenceFact::dt_shape(i64::datum_type(), tvec!(1, len)))?;
        }
        let plan = network.into_optimized()?.into_runnable()?;
        self.plans.insert(len, plan.clone());
        Ok(plan)
    }

    fn embed(&mut self, text: &str) -> Res<Arc<Vec<f32>>> {
        if let Some(known) = self.known.get(text) {
            return Ok(known.clone());
        }
        let ids = tokens(&self.vocab, text);
        let vector = Arc::new(self.run(&ids).map_err(|e| format!("{e:#}"))?);
        if self.known.len() >= 1024 {
            self.known.clear();
        }
        self.known.insert(text.into(), vector.clone());
        Ok(vector)
    }

    fn run(&mut self, ids: &[i64]) -> TractResult<Vec<f32>> {
        // Padded to a few fixed lengths, so a few networks serve every text.
        let len = ids.len().next_power_of_two().clamp(16, MAX_TOKENS);
        let names: Vec<String> = self.network.input_outlets()?.iter()
            .map(|o| self.network.node(o.node).name.clone()).collect();
        let inputs: TractResult<TVec<TValue>> = names.iter().map(|name| {
            let row: Vec<i64> = (0..len).map(|i| match name.as_str() {
                "input_ids" => ids.get(i).copied().unwrap_or(0),
                "attention_mask" => i64::from(i < ids.len()),
                _ => 0,
            }).collect();
            Ok(Tensor::from_shape(&[1, len], &row)?.into_tvalue())
        }).collect();
        let output = self.plan(len)?.run(inputs?)?.remove(0);
        let output = output.to_plain_array_view::<f32>()?;
        let width = output.shape()[2];
        let mut mean = vec![0f32; width];
        for i in 0..ids.len() {
            for (j, sum) in mean.iter_mut().enumerate() {
                *sum += output[[0, i, j]];
            }
        }
        let norm = mean.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-9);
        Ok(mean.into_iter().map(|v| v / norm).collect())
    }
}

/// How close in meaning a line is to a mod's title and summary, 0 to 1; 0 when
/// no model is prepared.
pub fn similarity(cfg: &Config, query: &str, title: &str, summary: &str) -> f64 {
    if query.trim().is_empty() || title.trim().is_empty() {
        return 0.0;
    }
    with_model(cfg, |model| {
        let a = model.embed(&util::first_chars(query, 2000))?;
        let b = model.embed(&util::first_chars(&format!("{title}. {summary}"), 4000))?;
        Ok(a.iter().zip(b.iter()).map(|(x, y)| x * y).sum::<f32>().clamp(0.0, 1.0).into())
    }).and_then(Result::ok).unwrap_or(0.0)
}

pub fn status(cfg: &Config) -> Value {
    let error = match with_model(cfg, |_| Ok(())) {
        Some(Ok(())) => None,
        Some(Err(e)) => Some(e),
        None => Some(String::new()),
    };
    json!({"available": error.is_none(), "folder": folder(cfg), "error": error.unwrap_or_default()})
}

/// Download the model (about 90 MB) into the data folder.
pub fn prepare(cfg: &Config) -> Res<()> {
    let folder = folder(cfg);
    std::fs::create_dir_all(&folder).map_err(util::err)?;
    for (remote, local) in [("onnx/model.onnx", "model.onnx"), ("tokenizer.json", "tokenizer.json"), ("README.md", "MODEL_CARD.md")] {
        nexus_api::fetch_to(&format!("https://huggingface.co/{REPO}/resolve/{REVISION}/{remote}"), &folder.join(local))?;
    }
    let source = json!({"repo": REPO, "revision": REVISION, "license": "Apache-2.0"});
    std::fs::write(folder.join("source.json"), format!("{source:#}")).map_err(util::err)
}
