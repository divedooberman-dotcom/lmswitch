//! `lmswitch --selftest`: run the real models + the real decision rule on a fixed list of
//! words, without touching the keyboard. Handy after retraining or editing `config.toml`.

use crate::config::Config;
use crate::decision::{decide, Scorer};
use crate::exceptions::Exceptions;
use crate::keymap::{map, strokes_for, Layout};

/// (what appears on screen, layout it was typed in, should the daemon switch it?)
const CASES: &[(&str, Layout, bool)] = &[
    // typed on the wrong layout -> must switch
    ("ghbdtn", Layout::En, true),    // привет
    ("руддщ", Layout::Ru, true),     // hello
    ("ntrcn", Layout::En, true),     // текст
    ("cgfcb,j", Layout::En, true),   // спасибо
    ("вщслук", Layout::Ru, true),    // docker
    ("тпштч", Layout::Ru, true),     // nginx
    ("нфьд", Layout::Ru, true),      // yaml
    ("ыгвщ", Layout::Ru, true),      // sudo
    // typed on the right layout -> must be left alone
    ("hello", Layout::En, false),
    ("привет", Layout::Ru, false),
    ("docker", Layout::En, false),
    ("nginx", Layout::En, false),
    ("yaml", Layout::En, false),
    ("it's", Layout::En, false),     // contractions are English even though ` ' ` is the Russian э key
    ("sudo", Layout::En, false),
    ("спасибо", Layout::Ru, false),
    // never switched: code-like tokens
    ("password123", Layout::En, false),
    ("xK9fQ2", Layout::En, false),
];

pub struct Report {
    pub lines: Vec<String>,
    pub failures: usize,
}

pub fn run(cfg: &Config, scorer: &dyn Scorer, exceptions: &Exceptions) -> Report {
    let mut lines = Vec::new();
    let mut failures = 0;
    for &(text, layout, want) in CASES {
        let Some(strokes) = strokes_for(text, layout) else {
            lines.push(format!("?? cannot map {text:?} on {}", layout.name()));
            failures += 1;
            continue;
        };
        let d = decide(scorer, cfg, exceptions, &strokes, layout);
        let got = d.is_switch();
        let ok = got == want;
        if !ok {
            failures += 1;
        }
        let shown = if got { format!("-> {}", map(&strokes, layout.other())) } else { "keep".to_string() };
        lines.push(format!(
            "{} {:<12} on {}  {:<14} {}",
            if ok { "ok  " } else { "FAIL" },
            text,
            layout.name(),
            shown,
            d.describe()
        ));
    }
    Report { lines, failures }
}
