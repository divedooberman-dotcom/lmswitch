//! lmscore – "what would the daemon do with this word?", from the command line.
//!
//!     lmscore ghbdtn руддщ docker "привет,"
//!     lmscore --layout ru вщслук --models ../models
//!
//! Each argument is read as *what is on screen*. Its layout is guessed from the script
//! (Cyrillic → RU, otherwise EN) unless `--layout` says otherwise. It uses exactly the code
//! path of the daemon (same engine, same keymap, same decision rule), so it is also the
//! quickest way to compare the Rust scores with `train/score.py`.

use std::path::PathBuf;
use std::process::ExitCode;

use lmswitch::config::Config;
use lmswitch::decision::decide;
use lmswitch::exceptions::Exceptions;
use lmswitch::keymap::{map, strokes_for, Layout};
use lmswitch::loader::load_engine;

const HELP: &str = "\
lmscore - score words the way the lmswitch daemon does

USAGE
  lmscore [options] <token>...

OPTIONS
  --layout en|ru     layout the tokens were typed in (default: guess from the script)
  --models <dir>     directory with en.bin + ru.bin (default: embedded / ./models / ../models)
  --config <file>    config.toml for thresholds / min_length / exceptions (default: ./config.toml, ../config.toml)
  --threshold <x>    override the base threshold for both directions
  --min-length <n>   override min_length
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("lmscore: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut tokens: Vec<String> = Vec::new();
    let (mut layout, mut models, mut config) = (None::<Layout>, None::<PathBuf>, None::<PathBuf>);
    let (mut threshold, mut min_length) = (None::<f32>, None::<usize>);

    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "--layout" => {
                layout = Some(match value("--layout")?.to_ascii_lowercase().as_str() {
                    "en" => Layout::En,
                    "ru" => Layout::Ru,
                    other => return Err(format!("--layout must be en or ru, not {other:?}")),
                })
            }
            "--models" => models = Some(value("--models")?.into()),
            "--config" => config = Some(value("--config")?.into()),
            "--threshold" => threshold = Some(value("--threshold")?.parse().map_err(|e| format!("--threshold: {e}"))?),
            "--min-length" => min_length = Some(value("--min-length")?.parse().map_err(|e| format!("--min-length: {e}"))?),
            _ => tokens.push(a),
        }
    }
    if tokens.is_empty() {
        print!("{HELP}");
        return Err("give at least one token".into());
    }

    let cfg_path = config.or_else(|| ["config.toml", "../config.toml"].iter().map(PathBuf::from).find(|p| p.is_file()));
    let mut cfg = match &cfg_path {
        Some(p) => Config::load(p)?.0,
        None => Config::default(),
    };
    if let Some(t) = threshold {
        cfg.switch_threshold = t;
        cfg.threshold_en_to_ru = None;
        cfg.threshold_ru_to_en = None;
    }
    if let Some(n) = min_length {
        cfg.min_length = n;
    }
    let exceptions = Exceptions::load(&cfg.exceptions_file);

    let models = models.or_else(|| {
        if lmswitch::embedded::available() {
            None
        } else {
            ["models", "../models"].iter().map(PathBuf::from).find(|p| p.join("en.bin").is_file())
        }
    });
    let (engine, source) = load_engine(models.as_deref().or(cfg.models_dir.as_deref()))?;
    println!("# {source}; base thresholds en->ru {:.2}, ru->en {:.2}, min_length {}",
        cfg.threshold_for(Layout::En), cfg.threshold_for(Layout::Ru), cfg.min_length);
    println!("{:<18}{:<5}{:<18}{:>9}{:>9}{:>8}{:>8}  decision", "on screen", "lay", "alt reading", "LL(cur)", "LL(alt)", "Δ", "needs");

    for tok in &tokens {
        let cur = layout.unwrap_or_else(|| {
            if tok.chars().any(|c| ('а'..='я').contains(&c.to_lowercase().next().unwrap_or(c)) || c == 'ё' || c == 'Ё') {
                Layout::Ru
            } else {
                Layout::En
            }
        });
        let Some(strokes) = strokes_for(tok, cur) else {
            println!("{tok:<18}{:<5}(contains characters that no {} key produces)", cur.name(), cur.name());
            continue;
        };
        let alt = map(&strokes, cur.other());
        let d = decide(&engine, &cfg, &exceptions, &strokes, cur);
        let (lc, la, delta) = (d.ll_cur, d.ll_alt, d.delta);
        let verdict = if d.is_switch() { format!("SWITCH -> {alt}") } else { d.describe().rsplit("  ").next().unwrap_or("keep").to_string() };
        println!("{tok:<18}{:<5}{alt:<18}{lc:9.3}{la:9.3}{delta:8.3}{:8.2}  {verdict}", cur.name(), d.threshold);
    }
    Ok(())
}
