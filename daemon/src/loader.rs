//! Finding and loading the two model files.

use std::path::{Path, PathBuf};

use crate::model::Engine;

fn read_pair(dir: &Path) -> Result<(Vec<u8>, Vec<u8>), String> {
    let read = |name: &str| {
        let p = dir.join(name);
        std::fs::read(&p).map_err(|e| format!("cannot read {}: {e}", p.display()))
    };
    Ok((read("en.bin")?, read("ru.bin")?))
}

/// Load the engine. Order: `configured` directory → models baked into the executable →
/// `models/` next to the executable → `models/` in the working directory.
/// Returns the engine and a short description of where it came from.
pub fn load_engine(configured: Option<&Path>) -> Result<(Engine, String), String> {
    if let Some(dir) = configured {
        let (en, ru) = read_pair(dir)?;
        let e = Engine::from_bytes(&en, &ru).map_err(|e| format!("{}: {e}", dir.display()))?;
        return Ok((e, format!("models from {}", dir.display())));
    }
    if crate::embedded::available() {
        let e = Engine::from_bytes(crate::embedded::EN, crate::embedded::RU).map_err(|e| format!("embedded models: {e}"))?;
        return Ok((e, "models embedded in the executable".to_string()));
    }
    let mut tried: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            tried.push(dir.join("models"));
        }
    }
    tried.push(PathBuf::from("models"));
    for dir in &tried {
        if dir.join("en.bin").exists() && dir.join("ru.bin").exists() {
            let (en, ru) = read_pair(dir)?;
            let e = Engine::from_bytes(&en, &ru).map_err(|e| format!("{}: {e}", dir.display()))?;
            return Ok((e, format!("models from {}", dir.display())));
        }
    }
    Err(format!(
        "no model files found (looked for en.bin + ru.bin in: {}). Train them with train/train.py, \
         or set paths.models_dir in config.toml.",
        tried.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
    ))
}
