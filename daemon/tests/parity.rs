//! Milestone-3 check: the pure-Rust int8 engine must reproduce PyTorch.
//!
//! `train/make_reference.py` runs PyTorch (float32 math) on the *dequantised weights read back
//! from the very .bin files* and records, for ~200 strings per language, the token ids and the
//! summed log-likelihood. Here the Rust engine - integer weights, its own RMSNorm / RoPE /
//! attention / SwiGLU code, incremental KV cache - has to produce the same ids and the same sums.
//!
//! Regenerate after retraining:  python train/make_reference.py

use std::path::PathBuf;

use lmswitch::model::Model;

/// Allowed |Rust - PyTorch| for one string's summed log-likelihood, in nats. Both sides do
/// f32 arithmetic in a different order, so exact equality is not expected; the worst string
/// out of ~490 differs by ~5e-5 nats (the 60-letter "zzz…" one), so this leaves a 10x margin.
const TOLERANCE: f64 = 5e-4;

fn models_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("models")
}

#[test]
fn rust_engine_matches_pytorch() {
    let dir = models_dir();
    if !dir.join("en.bin").exists() || !dir.join("ru.bin").exists() {
        eprintln!("SKIPPED: no trained models in {} (run train/train.py first)", dir.display());
        return;
    }
    let ref_path = dir.join("reference.json");
    let text = std::fs::read_to_string(&ref_path)
        .unwrap_or_else(|e| panic!("{}: {e}\nrun: python train/make_reference.py", ref_path.display()));
    let reference: serde_json::Value = serde_json::from_str(&text).expect("reference.json is valid JSON");

    for lang in ["en", "ru"] {
        let bytes = std::fs::read(dir.join(format!("{lang}.bin"))).unwrap();
        let model = Model::from_bytes(&bytes).unwrap_or_else(|e| panic!("{lang}.bin: {e}"));
        let block = &reference[lang];

        let py_offset = block["ll_offset"].as_f64().unwrap();
        assert!(
            (f64::from(model.ll_offset()) - py_offset).abs() < 1e-6,
            "{lang}: ll_offset {} (Rust header) vs {py_offset} (Python)",
            model.ll_offset()
        );

        let items = block["items"].as_array().expect("items array");
        assert!(items.len() > 100, "{lang}: reference set suspiciously small ({})", items.len());
        let (mut worst, mut worst_text) = (0f64, String::new());
        for item in items {
            let t = item["text"].as_str().unwrap();
            let py_ids: Vec<u16> = item["ids"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u16).collect();
            let py_sum = item["sum"].as_f64().unwrap();
            let py_n = item["n"].as_u64().unwrap() as usize;

            // 1. tokenisation (case folding, ё, OOV -> <unk>, truncation) must be identical
            assert_eq!(model.encode(t), py_ids, "{lang}: token ids differ for {t:?}");

            // 2. scores
            let s = model.log_likelihood(t);
            assert_eq!(s.n, py_n, "{lang}: scored-token count differs for {t:?}");
            let diff = (s.sum - py_sum).abs();
            if diff > worst {
                worst = diff;
                worst_text = t.to_string();
            }
            assert!(
                diff <= TOLERANCE,
                "{lang}: {t:?}: Rust sum {:.6} vs PyTorch {py_sum:.6} (diff {diff:.2e} > {TOLERANCE:.0e})",
                s.sum
            );
        }
        println!("{lang}: {} strings, worst |Rust - PyTorch| = {worst:.2e} nats (on {worst_text:?})", items.len());
    }
}
