//! Pure-Rust inference over the packed int8 character language models.
//!
//! The file format is documented in `train/quant.py`. Weights stay `i8` in memory (about
//! 30 KB per language); activations are `f32`, so each matrix–vector product is
//! `scale[row] * Σ q[row,j] as f32 * x[j]` – "weight-only int8", no ML runtime, no allocation
//! in the inner loops.
//!
//! The scoring contract (must match `train/scoring.py` exactly):
//!
//! ```text
//! tokens = [<bos>] + chars + [<eos>]        chars: lower-cased, ё→е if the model folds it,
//!                                           unknown → <unk>, at most max_len-2 of them
//! sum    = Σ_{t=1..} log p(tokens[t] | tokens[..t])        (the characters AND the <eos>)
//! n      = chars + 1
//! score  = sum / n - ll_offset
//! ```

use std::fmt;

const MAGIC: &[u8; 4] = b"LMSW";
const VERSION: u16 = 1;
const FLAG_FOLD_YO: u16 = 1;
const ID_BOS: u16 = 1;
const ID_EOS: u16 = 2;
const ID_UNK: u16 = 3;

#[derive(Debug, PartialEq, Eq)]
pub enum ModelError {
    Truncated,
    BadMagic,
    BadVersion(u16),
    BadChecksum,
    BadDims(&'static str),
    BadVocab,
    TrailingBytes(usize),
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ModelError::Truncated => write!(f, "model file is truncated"),
            ModelError::BadMagic => write!(f, "not an LMSW model file"),
            ModelError::BadVersion(v) => write!(f, "unsupported model version {v}"),
            ModelError::BadChecksum => write!(f, "model checksum mismatch (corrupt file)"),
            ModelError::BadDims(w) => write!(f, "implausible model dimensions: {w}"),
            ModelError::BadVocab => write!(f, "malformed vocabulary"),
            ModelError::TrailingBytes(n) => write!(f, "{n} unexpected trailing bytes"),
        }
    }
}

impl std::error::Error for ModelError {}

/// FNV-1a, the checksum the exporter appends.
pub fn fnv1a32(data: &[u8]) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for &b in data {
        h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    h
}

/// IEEE-754 half → single.
pub fn f16_to_f32(h: u16) -> f32 {
    let s = u32::from(h >> 15) << 31;
    let e = u32::from((h >> 10) & 0x1F);
    let m = u32::from(h & 0x3FF);
    let bits = if e == 0 {
        if m == 0 {
            s
        } else {
            // subnormal half: normalise it
            let (mut e2, mut m2) = (127 - 15 + 1, m);
            while m2 & 0x400 == 0 {
                m2 <<= 1;
                e2 -= 1;
            }
            s | (e2 << 23) | ((m2 & 0x3FF) << 13)
        }
    } else if e == 31 {
        s | (0xFF << 23) | (m << 13)
    } else {
        s | ((e + 127 - 15) << 23) | (m << 13)
    };
    f32::from_bits(bits)
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ModelError> {
        let end = self.pos.checked_add(n).ok_or(ModelError::Truncated)?;
        let s = self.data.get(self.pos..end).ok_or(ModelError::Truncated)?;
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, ModelError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, ModelError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn f32(&mut self) -> Result<f32, ModelError> {
        let b = self.take(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

/// Row-major `[rows, cols]` int8 matrix with one scale per row.
struct QMat {
    rows: usize,
    cols: usize,
    scale: Vec<f32>,
    q: Vec<i8>,
}

impl QMat {
    fn read(r: &mut Reader<'_>, rows: usize, cols: usize) -> Result<QMat, ModelError> {
        let sbytes = r.take(rows * 2)?;
        let scale = sbytes.chunks_exact(2).map(|c| f16_to_f32(u16::from_le_bytes([c[0], c[1]]))).collect();
        let q = r.take(rows * cols)?.iter().map(|&b| b as i8).collect();
        Ok(QMat { rows, cols, scale, q })
    }

    /// out[r] = scale[r] * Σ_j q[r,j] * x[j]
    #[inline]
    fn matvec(&self, x: &[f32], out: &mut [f32]) {
        debug_assert_eq!(x.len(), self.cols);
        for (r, o) in out.iter_mut().enumerate().take(self.rows) {
            let row = &self.q[r * self.cols..(r + 1) * self.cols];
            let mut acc = 0.0f32;
            for (w, v) in row.iter().zip(x) {
                acc += f32::from(*w) * v;
            }
            *o = acc * self.scale[r];
        }
    }

    /// Dequantised row (embedding lookup).
    fn row_into(&self, r: usize, out: &mut [f32]) {
        let row = &self.q[r * self.cols..(r + 1) * self.cols];
        for (o, w) in out.iter_mut().zip(row) {
            *o = f32::from(*w) * self.scale[r];
        }
    }
}

struct Layer {
    attn_norm: Vec<f32>,
    wq: QMat,
    wk: QMat,
    wv: QMat,
    wo: QMat,
    mlp_norm: Vec<f32>,
    w_gate: QMat,
    w_up: QMat,
    w_down: QMat,
}

/// Result of scoring one string.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Score {
    /// Σ log-probabilities of the characters and the closing `<eos>`.
    pub sum: f64,
    /// Number of scored tokens (characters + 1).
    pub n: usize,
}

impl Score {
    pub fn mean(&self) -> f32 {
        (self.sum / self.n.max(1) as f64) as f32
    }
}

pub struct Model {
    lang: String,
    fold_yo: bool,
    ll_offset: f32,
    vocab: usize,
    hidden: usize,
    heads: usize,
    kv_heads: usize,
    head_dim: usize,
    inter: usize,
    max_len: usize,
    rms_eps: f32,
    /// (character, id), sorted by character for binary search.
    chars: Vec<(char, u16)>,
    embed: QMat,
    layers: Vec<Layer>,
    final_norm: Vec<f32>,
    /// RoPE tables, `[position][i]` for `i < head_dim/2`.
    cos: Vec<f32>,
    sin: Vec<f32>,
}

impl fmt::Debug for Model {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Model({}, vocab {}, {} layers, {} bytes of weights)", self.lang, self.vocab,
               self.layers.len(), self.weight_bytes())
    }
}

impl Model {
    pub fn from_bytes(data: &[u8]) -> Result<Model, ModelError> {
        if data.len() < 8 {
            return Err(ModelError::Truncated);
        }
        let (body, tail) = data.split_at(data.len() - 4);
        if data[..4] != MAGIC[..] {
            return Err(ModelError::BadMagic);
        }
        if fnv1a32(body) != u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]) {
            return Err(ModelError::BadChecksum);
        }
        let mut r = Reader { data: body, pos: 4 };
        let version = r.u16()?;
        if version != VERSION {
            return Err(ModelError::BadVersion(version));
        }
        let flags = r.u16()?;
        let lang_raw = r.take(4)?;
        let lang = String::from_utf8_lossy(lang_raw).trim_end_matches('\0').to_string();
        let vocab = usize::from(r.u16()?);
        let hidden = usize::from(r.u16()?);
        let n_layers = usize::from(r.u16()?);
        let heads = usize::from(r.u16()?);
        let kv_heads = usize::from(r.u16()?);
        let head_dim = usize::from(r.u16()?);
        let inter = usize::from(r.u16()?);
        let max_len = usize::from(r.u16()?);
        let rope_theta = r.f32()?;
        let rms_eps = r.f32()?;
        let ll_offset = r.f32()?;
        for expected in [0u16, ID_BOS, ID_EOS, ID_UNK] {
            if r.u16()? != expected {
                return Err(ModelError::BadVocab);
            }
        }
        if !(5..=1024).contains(&vocab) {
            return Err(ModelError::BadDims("vocab"));
        }
        if hidden == 0 || hidden > 1024 || n_layers == 0 || n_layers > 64 || inter == 0 || inter > 8192 {
            return Err(ModelError::BadDims("hidden/layers/inter"));
        }
        if heads == 0 || kv_heads == 0 || heads % kv_heads != 0 || head_dim == 0 || head_dim % 2 != 0 {
            return Err(ModelError::BadDims("heads"));
        }
        if !(4..=512).contains(&max_len) {
            return Err(ModelError::BadDims("max_len"));
        }
        if !(rope_theta.is_finite() && rope_theta > 0.0 && rms_eps.is_finite() && ll_offset.is_finite()) {
            return Err(ModelError::BadDims("float parameters"));
        }

        let mut chars = Vec::new();
        for id in 0..vocab {
            let n = usize::from(r.u8()?);
            let s = std::str::from_utf8(r.take(n)?).map_err(|_| ModelError::BadVocab)?;
            if id >= 4 {
                let mut it = s.chars();
                match (it.next(), it.next()) {
                    (Some(c), None) => chars.push((c, id as u16)),
                    _ => return Err(ModelError::BadVocab),
                }
            }
        }
        chars.sort_unstable();

        let q_rows = heads * head_dim;
        let kv_rows = kv_heads * head_dim;
        let embed = QMat::read(&mut r, vocab, hidden)?;
        let norm = |r: &mut Reader<'_>| -> Result<Vec<f32>, ModelError> {
            Ok(r.take(hidden * 4)?.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
        };
        let mut layers = Vec::with_capacity(n_layers);
        for _ in 0..n_layers {
            layers.push(Layer {
                attn_norm: norm(&mut r)?,
                wq: QMat::read(&mut r, q_rows, hidden)?,
                wk: QMat::read(&mut r, kv_rows, hidden)?,
                wv: QMat::read(&mut r, kv_rows, hidden)?,
                wo: QMat::read(&mut r, hidden, q_rows)?,
                mlp_norm: norm(&mut r)?,
                w_gate: QMat::read(&mut r, inter, hidden)?,
                w_up: QMat::read(&mut r, inter, hidden)?,
                w_down: QMat::read(&mut r, hidden, inter)?,
            });
        }
        let final_norm = norm(&mut r)?;
        if r.pos != body.len() {
            return Err(ModelError::TrailingBytes(body.len() - r.pos));
        }

        // RoPE tables (HF convention: dimension i pairs with i + head_dim/2).
        let half = head_dim / 2;
        let positions = max_len + 4;
        let mut cos = Vec::with_capacity(positions * half);
        let mut sin = Vec::with_capacity(positions * half);
        for pos in 0..positions {
            for i in 0..half {
                let inv_freq = 1.0f64 / f64::from(rope_theta).powf((2 * i) as f64 / head_dim as f64);
                let a = pos as f64 * inv_freq;
                cos.push(a.cos() as f32);
                sin.push(a.sin() as f32);
            }
        }

        Ok(Model {
            lang,
            fold_yo: flags & FLAG_FOLD_YO != 0,
            ll_offset,
            vocab,
            hidden,
            heads,
            kv_heads,
            head_dim,
            inter,
            max_len,
            rms_eps,
            chars,
            embed,
            layers,
            final_norm,
            cos,
            sin,
        })
    }

    pub fn lang(&self) -> &str {
        &self.lang
    }

    pub fn ll_offset(&self) -> f32 {
        self.ll_offset
    }

    /// Bytes of int8 weights held in memory (what the .bin stores, minus header and scales).
    pub fn weight_bytes(&self) -> usize {
        let mut n = self.embed.q.len();
        for l in &self.layers {
            n += l.wq.q.len() + l.wk.q.len() + l.wv.q.len() + l.wo.q.len()
                + l.w_gate.q.len() + l.w_up.q.len() + l.w_down.q.len();
        }
        n
    }

    /// `[bos] chars... [eos]` as token ids (same rules as `train/vocab.py`).
    pub fn encode(&self, text: &str) -> Vec<u16> {
        let max_chars = self.max_len - 2;
        let mut ids = Vec::with_capacity(text.len() + 2);
        ids.push(ID_BOS);
        for c in text.chars().flat_map(char::to_lowercase).take(max_chars) {
            let c = if self.fold_yo && c == 'ё' { 'е' } else { c };
            let id = match self.chars.binary_search_by(|&(k, _)| k.cmp(&c)) {
                Ok(i) => self.chars[i].1,
                Err(_) => ID_UNK,
            };
            ids.push(id);
        }
        ids.push(ID_EOS);
        ids
    }

    /// Run the network over `ids`, calling `sink(position, logits)` for every position that
    /// has a following token (i.e. all but the last).
    fn run(&self, ids: &[u16], mut sink: impl FnMut(usize, &[f32])) {
        let (h, hd, nh, nkv) = (self.hidden, self.head_dim, self.heads, self.kv_heads);
        let (q_dim, kv_dim) = (nh * hd, nkv * hd);
        let half = hd / 2;
        let rep = nh / nkv;
        let steps = ids.len().saturating_sub(1);
        let n_layers = self.layers.len();
        // KV cache: [layer][position][kv_dim]
        let mut k_cache = vec![0.0f32; n_layers * steps * kv_dim];
        let mut v_cache = vec![0.0f32; n_layers * steps * kv_dim];

        let mut x = vec![0.0f32; h];
        let mut xn = vec![0.0f32; h];
        let mut q = vec![0.0f32; q_dim];
        let mut k = vec![0.0f32; kv_dim];
        let mut v = vec![0.0f32; kv_dim];
        let mut attn = vec![0.0f32; q_dim];
        let mut proj = vec![0.0f32; h];
        let mut gate = vec![0.0f32; self.inter];
        let mut up = vec![0.0f32; self.inter];
        let mut scores = vec![0.0f32; steps.max(1)];
        let mut logits = vec![0.0f32; self.vocab];
        let scale = 1.0 / (hd as f32).sqrt();

        for t in 0..steps {
            self.embed.row_into(usize::from(ids[t]), &mut x);
            let (cos, sin) = (&self.cos[t * half..(t + 1) * half], &self.sin[t * half..(t + 1) * half]);
            for (li, layer) in self.layers.iter().enumerate() {
                rms_norm(&x, &layer.attn_norm, self.rms_eps, &mut xn);
                layer.wq.matvec(&xn, &mut q);
                layer.wk.matvec(&xn, &mut k);
                layer.wv.matvec(&xn, &mut v);
                for head in q.chunks_exact_mut(hd) {
                    rope(head, cos, sin, half);
                }
                for head in k.chunks_exact_mut(hd) {
                    rope(head, cos, sin, half);
                }
                let base = (li * steps + t) * kv_dim;
                k_cache[base..base + kv_dim].copy_from_slice(&k);
                v_cache[base..base + kv_dim].copy_from_slice(&v);

                for head in 0..nh {
                    let kvh = head / rep;
                    let qh = &q[head * hd..(head + 1) * hd];
                    let mut max = f32::NEG_INFINITY;
                    for j in 0..=t {
                        let kj = &k_cache[(li * steps + j) * kv_dim + kvh * hd..][..hd];
                        let s = qh.iter().zip(kj).map(|(a, b)| a * b).sum::<f32>() * scale;
                        scores[j] = s;
                        max = max.max(s);
                    }
                    let mut denom = 0.0f32;
                    for s in &mut scores[..=t] {
                        *s = (*s - max).exp();
                        denom += *s;
                    }
                    let out = &mut attn[head * hd..(head + 1) * hd];
                    out.fill(0.0);
                    for j in 0..=t {
                        let p = scores[j] / denom;
                        let vj = &v_cache[(li * steps + j) * kv_dim + kvh * hd..][..hd];
                        for (o, vv) in out.iter_mut().zip(vj) {
                            *o += p * vv;
                        }
                    }
                }
                layer.wo.matvec(&attn, &mut proj);
                for (xi, p) in x.iter_mut().zip(&proj) {
                    *xi += p;
                }

                rms_norm(&x, &layer.mlp_norm, self.rms_eps, &mut xn);
                layer.w_gate.matvec(&xn, &mut gate);
                layer.w_up.matvec(&xn, &mut up);
                for (g, u) in gate.iter_mut().zip(&up) {
                    *g = (*g / (1.0 + (-*g).exp())) * u; // silu(gate) * up
                }
                layer.w_down.matvec(&gate, &mut proj);
                for (xi, p) in x.iter_mut().zip(&proj) {
                    *xi += p;
                }
            }
            rms_norm(&x, &self.final_norm, self.rms_eps, &mut xn);
            self.embed.matvec(&xn, &mut logits); // tied head
            sink(t, &logits);
        }
    }

    /// Raw `(sum, n)` for a string, no offset applied.
    pub fn log_likelihood(&self, text: &str) -> Score {
        let ids = self.encode(text);
        self.log_likelihood_ids(&ids)
    }

    pub fn log_likelihood_ids(&self, ids: &[u16]) -> Score {
        let mut sum = 0.0f64;
        self.run(ids, |t, logits| {
            let max = logits.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
            let lse = max + logits.iter().map(|l| (l - max).exp()).sum::<f32>().ln();
            sum += f64::from(logits[usize::from(ids[t + 1])] - lse);
        });
        Score { sum, n: ids.len() - 1 }
    }

    /// The per-token score the decision rule uses: `sum / n - ll_offset`.
    pub fn score(&self, text: &str) -> f32 {
        self.log_likelihood(text).mean() - self.ll_offset
    }
}

fn rms_norm(x: &[f32], w: &[f32], eps: f32, out: &mut [f32]) {
    let mean_sq = x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32;
    let inv = 1.0 / (mean_sq + eps).sqrt();
    for ((o, v), g) in out.iter_mut().zip(x).zip(w) {
        *o = v * inv * g;
    }
}

/// Rotate `(x[i], x[i+half])` by the position's angle `i`.
fn rope(head: &mut [f32], cos: &[f32], sin: &[f32], half: usize) {
    for i in 0..half {
        let (a, b) = (head[i], head[i + half]);
        head[i] = a * cos[i] - b * sin[i];
        head[i + half] = b * cos[i] + a * sin[i];
    }
}

/// The two language models together.
pub struct Engine {
    pub en: Model,
    pub ru: Model,
}

impl Engine {
    pub fn from_bytes(en: &[u8], ru: &[u8]) -> Result<Engine, ModelError> {
        Ok(Engine { en: Model::from_bytes(en)?, ru: Model::from_bytes(ru)? })
    }

    pub fn model(&self, layout: crate::keymap::Layout) -> &Model {
        match layout {
            crate::keymap::Layout::En => &self.en,
            crate::keymap::Layout::Ru => &self.ru,
        }
    }

    /// Calibrated per-token score of `text` read as `layout`.
    pub fn score(&self, layout: crate::keymap::Layout, text: &str) -> f32 {
        self.model(layout).score(text)
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! A tiny random model in the real file format, so tests need no trained artifacts.
    use super::*;

    pub struct Rng(pub u64);
    impl Rng {
        pub fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        pub fn i8(&mut self) -> i8 {
            ((self.next() % 255) as i64 - 127) as i8
        }
    }

    pub fn f16_bits(x: f32) -> u16 {
        // only used for small positive scales: round-to-nearest-even is not needed here
        let bits = x.to_bits();
        let e = ((bits >> 23) & 0xFF) as i32 - 127 + 15;
        let m = (bits >> 13) & 0x3FF;
        ((e as u32) << 10 | m) as u16
    }

    pub fn tiny_blob(seed: u64, fold_yo: bool) -> Vec<u8> {
        let (vocab, hidden, layers, heads, kv_heads, head_dim, inter, max_len) = (12u16, 8u16, 2u16, 2u16, 1u16, 4u16, 16u16, 16u16);
        let mut rng = Rng(seed | 1);
        let mut b = Vec::new();
        b.extend_from_slice(MAGIC);
        b.extend_from_slice(&VERSION.to_le_bytes());
        b.extend_from_slice(&(if fold_yo { FLAG_FOLD_YO } else { 0 }).to_le_bytes());
        b.extend_from_slice(b"xx\0\0");
        for v in [vocab, hidden, layers, heads, kv_heads, head_dim, inter, max_len] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        for f in [10000.0f32, 1e-5, 0.25] {
            b.extend_from_slice(&f.to_le_bytes());
        }
        for id in [0u16, 1, 2, 3] {
            b.extend_from_slice(&id.to_le_bytes());
        }
        let toks = ["<pad>", "<bos>", "<eos>", "<unk>", "a", "b", "c", "d", "е", "f", "-", ","];
        for t in toks {
            b.push(t.len() as u8);
            b.extend_from_slice(t.as_bytes());
        }
        let mut mat = |b: &mut Vec<u8>, rows: usize, cols: usize| {
            for _ in 0..rows {
                b.extend_from_slice(&f16_bits(0.02 + (rng.next() % 100) as f32 * 1e-4).to_le_bytes());
            }
            for _ in 0..rows * cols {
                b.push(rng.i8() as u8);
            }
        };
        let norm = |b: &mut Vec<u8>| {
            for i in 0..hidden {
                b.extend_from_slice(&(1.0f32 + i as f32 * 0.01).to_le_bytes());
            }
        };
        let (h, qr, kvr, it) = (hidden as usize, (heads * head_dim) as usize, (kv_heads * head_dim) as usize, inter as usize);
        mat(&mut b, vocab as usize, h);
        for _ in 0..layers {
            norm(&mut b);
            mat(&mut b, qr, h);
            mat(&mut b, kvr, h);
            mat(&mut b, kvr, h);
            mat(&mut b, h, qr);
            norm(&mut b);
            mat(&mut b, it, h);
            mat(&mut b, it, h);
            mat(&mut b, h, it);
        }
        norm(&mut b);
        let sum = fnv1a32(&b);
        b.extend_from_slice(&sum.to_le_bytes());
        b
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    #[test]
    fn f16_conversion_matches_known_values() {
        assert_eq!(f16_to_f32(0x0000), 0.0);
        assert_eq!(f16_to_f32(0x3C00), 1.0);
        assert_eq!(f16_to_f32(0xC000), -2.0);
        assert_eq!(f16_to_f32(0x3555), 0.333_251_95);
        assert_eq!(f16_to_f32(0x0001), 5.960_464_5e-8); // smallest subnormal
        assert_eq!(f16_to_f32(0x7BFF), 65504.0);
        assert!(f16_to_f32(0x7C00).is_infinite());
        assert!(f16_to_f32(0x7E00).is_nan());
    }

    #[test]
    fn loads_and_reports_header_fields() {
        let m = Model::from_bytes(&tiny_blob(7, true)).unwrap();
        assert_eq!(m.lang(), "xx");
        assert_eq!(m.ll_offset(), 0.25);
        assert!(m.weight_bytes() > 0);
    }

    #[test]
    fn rejects_corrupt_and_truncated_files() {
        let good = tiny_blob(7, true);
        assert!(Model::from_bytes(&good[..good.len() - 1]).is_err());
        assert!(Model::from_bytes(&good[..20]).is_err());
        assert_eq!(Model::from_bytes(&[]).unwrap_err(), ModelError::Truncated);
        let mut flipped = good.clone();
        flipped[100] ^= 0x40;
        assert_eq!(Model::from_bytes(&flipped).unwrap_err(), ModelError::BadChecksum);
        let mut bad_magic = good.clone();
        bad_magic[0] = b'X';
        assert_eq!(Model::from_bytes(&bad_magic).unwrap_err(), ModelError::BadMagic);
        let mut extra = good[..good.len() - 4].to_vec();
        extra.push(0);
        let sum = fnv1a32(&extra);
        extra.extend_from_slice(&sum.to_le_bytes());
        assert_eq!(Model::from_bytes(&extra).unwrap_err(), ModelError::TrailingBytes(1));
    }

    #[test]
    fn encode_lowercases_folds_yo_and_maps_unknowns() {
        let m = Model::from_bytes(&tiny_blob(7, true)).unwrap();
        assert_eq!(m.encode(""), vec![ID_BOS, ID_EOS]);
        assert_eq!(m.encode("AbC"), vec![ID_BOS, 4, 5, 6, ID_EOS]);
        assert_eq!(m.encode("Z?"), vec![ID_BOS, ID_UNK, ID_UNK, ID_EOS]);
        let unfolded = Model::from_bytes(&tiny_blob(7, false)).unwrap();
        // vocab holds 'е' (Cyrillic): 'ё' folds to it only when the flag is set
        assert_eq!(m.encode("ё"), vec![ID_BOS, 8, ID_EOS]);
        assert_eq!(unfolded.encode("ё"), vec![ID_BOS, ID_UNK, ID_EOS]);
        // truncation to max_len - 2 characters
        assert_eq!(m.encode(&"a".repeat(100)).len(), 16);
    }

    #[test]
    fn next_token_distribution_is_normalised_and_causal() {
        let m = Model::from_bytes(&tiny_blob(11, true)).unwrap();
        let ids = m.encode("abcdabc");
        let mut per_pos: Vec<Vec<f32>> = Vec::new();
        m.run(&ids, |_, l| per_pos.push(l.to_vec()));
        assert_eq!(per_pos.len(), ids.len() - 1);
        for logits in &per_pos {
            let max = logits.iter().cloned().fold(f32::MIN, f32::max);
            let z: f32 = logits.iter().map(|l| (l - max).exp()).sum();
            let total: f32 = logits.iter().map(|l| (l - max).exp() / z).sum();
            assert!((total - 1.0).abs() < 1e-5);
        }
        // causality: logits at position t must not depend on later tokens
        let mut other = ids.clone();
        let last = other.len() - 2;
        other[last] = 7;
        let mut per_pos2: Vec<Vec<f32>> = Vec::new();
        m.run(&other, |_, l| per_pos2.push(l.to_vec()));
        for t in 0..last {
            assert_eq!(per_pos[t], per_pos2[t], "position {t} leaked future context");
        }
    }

    #[test]
    fn score_is_mean_minus_offset_and_deterministic() {
        let m = Model::from_bytes(&tiny_blob(3, true)).unwrap();
        let a = m.log_likelihood("abc");
        assert_eq!(a.n, 4);
        assert!(a.sum < 0.0 && a.sum.is_finite());
        assert_eq!(a, m.log_likelihood("ABC"));
        assert!((m.score("abc") - (a.mean() - 0.25)).abs() < 1e-7);
        // a longer string has more tokens
        assert_eq!(m.log_likelihood("abcdabcd").n, 9);
    }
}
