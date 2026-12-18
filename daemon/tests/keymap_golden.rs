//! `keymap.tsv` (read by the Python training code) and `src/keymap.rs` (used by the daemon)
//! describe the same keyboards. This test fails if they ever drift apart.

use lmswitch::keymap::KEYS;
use std::collections::HashMap;

fn tsv_rows() -> Vec<(u8, [char; 2], [char; 2])> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../keymap.tsv");
    let text = std::fs::read_to_string(path).expect("keymap.tsv next to the daemon/ folder");
    let mut rows = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 5, "keymap.tsv line {}: expected 5 tab-separated columns", n + 1);
        let scan = u8::from_str_radix(cols[0].trim_start_matches("0x"), 16).unwrap();
        let ch = |i: usize| {
            let mut it = cols[i].chars();
            let c = it.next().unwrap_or_else(|| panic!("line {} col {i}: empty", n + 1));
            assert!(it.next().is_none(), "line {} col {i}: more than one char", n + 1);
            c
        };
        rows.push((scan, [ch(1), ch(2)], [ch(3), ch(4)]));
    }
    rows
}

#[test]
fn rust_table_matches_keymap_tsv() {
    let rows = tsv_rows();
    assert_eq!(rows.len(), KEYS.len(), "different number of keys");
    let by_scan: HashMap<u8, ([char; 2], [char; 2])> =
        rows.iter().map(|&(s, en, ru)| (s, (en, ru))).collect();
    for def in KEYS.iter() {
        let (en, ru) = by_scan
            .get(&def.scan)
            .unwrap_or_else(|| panic!("scancode {:#x} missing from keymap.tsv", def.scan));
        assert_eq!(&def.en, en, "EN mismatch at scancode {:#x}", def.scan);
        assert_eq!(&def.ru, ru, "RU mismatch at scancode {:#x}", def.scan);
    }
}
