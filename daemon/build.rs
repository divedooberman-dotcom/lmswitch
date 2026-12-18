//! Detects whether the trained model files exist so the daemon can embed them
//! (`include_bytes!`) and ship as one self-contained .exe. If they are missing the crate
//! still builds; the daemon then loads `models/en.bin` + `models/ru.bin` from disk.
use std::path::Path;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_models)");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../models/en.bin");
    println!("cargo:rerun-if-changed=../models/ru.bin");
    if Path::new("../models/en.bin").exists() && Path::new("../models/ru.bin").exists() {
        println!("cargo:rustc-cfg=has_models");
    }
}
