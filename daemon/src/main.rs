//! lmswitch – the daemon. See README.md.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("lmswitch only runs on Windows (the keyboard hook is Win32). Library tests run anywhere.");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    std::process::exit(app::real_main());
}

#[cfg(windows)]
mod app {
    use std::path::PathBuf;

    use lmswitch::config::Config;
    use lmswitch::exceptions::Exceptions;
    use lmswitch::loader::load_engine;
    use lmswitch::win::{self, console};

    const HELP: &str = "\
lmswitch - offline EN<->RU keyboard layout auto-switcher (two tiny int8 language models)

USAGE
  lmswitch.exe [--config <file>] [--debug]    run in the tray
  lmswitch.exe --selftest [--config <file>]   score a fixed word list with the real models, then exit
  lmswitch.exe --help | --version

OPTIONS
  --config <file>   config.toml to use (default: next to lmswitch.exe, the current folder, then a few folders above the exe)
  --debug           open the debug console at start (decision + score only, never the typed text)
";

    struct Args {
        config: Option<PathBuf>,
        debug: bool,
        selftest: bool,
        help: bool,
        version: bool,
    }

    fn parse_args() -> Result<Args, String> {
        let mut a = Args { config: None, debug: false, selftest: false, help: false, version: false };
        let mut it = std::env::args().skip(1);
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--config" | "-c" => a.config = Some(it.next().ok_or("--config needs a file name")?.into()),
                "--debug" => a.debug = true,
                "--selftest" => a.selftest = true,
                "--help" | "-h" | "/?" => a.help = true,
                "--version" | "-V" => a.version = true,
                other => return Err(format!("unknown argument {other:?} (try --help)")),
            }
        }
        Ok(a)
    }

    fn find_config(explicit: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
        if let Some(p) = explicit {
            return if p.is_file() { Ok(Some(p)) } else { Err(format!("config file not found: {}", p.display())) };
        }
        // 1. next to the exe  2. current folder  3. up to four folders above the exe, so a
        // `target\release\lmswitch.exe` built inside the repo finds the repo's config.toml.
        let mut candidates = Vec::new();
        if let Some(dir) = win::exe_dir() {
            candidates.push(dir.join("config.toml"));
            candidates.push(PathBuf::from("config.toml"));
            candidates.extend(dir.ancestors().skip(1).take(4).map(|d| d.join("config.toml")));
        } else {
            candidates.push(PathBuf::from("config.toml"));
        }
        Ok(candidates.into_iter().find(|p| p.is_file()))
    }

    fn fail(cli: bool, msg: &str) -> i32 {
        console::attach_parent();
        console::println(&format!("lmswitch: {msg}"));
        if !cli {
            win::message_box("lmswitch", msg);
        }
        1
    }

    pub fn real_main() -> i32 {
        let args = match parse_args() {
            Ok(a) => a,
            Err(e) => return fail(true, &e),
        };
        let cli = args.help || args.version || args.selftest;
        if cli {
            console::attach_parent();
        }
        if args.help {
            for l in HELP.lines() {
                console::println(l);
            }
            return 0;
        }
        if args.version {
            console::println(&format!("lmswitch {}", env!("CARGO_PKG_VERSION")));
            return 0;
        }

        let cfg_path = match find_config(args.config.clone()) {
            Ok(p) => p,
            Err(e) => return fail(cli, &e),
        };
        let (cfg, warnings) = match &cfg_path {
            Some(p) => match Config::load(p) {
                Ok(x) => x,
                Err(e) => return fail(cli, &e),
            },
            None => (Config::default(), vec!["no config.toml found - using built-in defaults".to_string()]),
        };
        let (engine, source) = match load_engine(cfg.models_dir.as_deref()) {
            Ok(x) => x,
            Err(e) => return fail(cli, &e),
        };

        if args.selftest {
            let exceptions = Exceptions::load(&cfg.exceptions_file);
            console::println(&format!("config: {}", cfg_path.as_ref().map_or("(defaults)".into(), |p| p.display().to_string())));
            console::println(&format!("models: {source}"));
            for w in &warnings {
                console::println(&format!("warning: {w}"));
            }
            let rep = lmswitch::selftest::run(&cfg, &engine, &exceptions);
            for l in &rep.lines {
                console::println(l);
            }
            console::println(&format!("{} case(s) failed", rep.failures));
            return i32::from(rep.failures > 0);
        }

        if !warnings.is_empty() && !cfg.debug && !args.debug {
            // Unknown keys are almost always typos - tell the user once, then carry on.
            win::message_box("lmswitch - config warnings", &warnings.join("\n"));
        }

        let opts = win::Options { cfg, cfg_path, engine, model_source: source, debug: args.debug };
        match win::run(opts) {
            Ok(()) => 0,
            Err(e) => fail(false, &e),
        }
    }
}
