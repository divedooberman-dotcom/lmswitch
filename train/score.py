"""CLI scorer: what would the switcher decide for these tokens?

    python score.py ghbdtn руддщ docker "привет," --models ../models
    python score.py --layout ru вщслук

Each argument is read as *what is on screen*. Its layout is guessed from the script (Cyrillic ->
RU, otherwise EN) unless --layout says otherwise. The keystrokes behind it are replayed through
the other layout to get the alternative reading, both are scored with the int8 models (the very
.bin files the daemon loads, dequantised in PyTorch) and the same rule as the daemon is applied:
Δ > τ(direction) + length_margin(letters), and the alternative must read as a word. (The daemon's extra
guards - exceptions list, digits/symbols/camelCase "code-like" tokens - only ever *prevent* switches;
`lmscore` / `lmswitch --selftest` apply all of them.)
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

import keymap
import quant
from evaluate import alt_is_word, margins_for, parse_margins, DEFAULT_MARGINS
from scoring import normalised

CYR = re.compile("[а-яА-ЯёЁ]")


def main() -> None:
    here = Path(__file__).resolve().parent
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("tokens", nargs="+")
    ap.add_argument("--models", default=str(here.parent / "models"))
    ap.add_argument("--layout", choices=["en", "ru"], help="layout the token was typed in (default: guess)")
    ap.add_argument("--threshold", type=float, help="override τ (default: tuned value from meta.json)")
    args = ap.parse_args()
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")

    models_dir = Path(args.models)
    models = {l: quant.load_bin(models_dir / f"{l}.bin") for l in ("en", "ru")}
    meta = {}
    if (models_dir / "meta.json").exists():
        meta = json.loads((models_dir / "meta.json").read_text(encoding="utf-8"))
    th = meta.get("thresholds", {})
    taus = {"en": th.get("en_to_ru", 1.0), "ru": th.get("ru_to_en", 1.0)}
    table = {int(k): v for k, v in meta["length_margin"].items()} if "length_margin" in meta else parse_margins(DEFAULT_MARGINS)

    print(f"{'on screen':<18}{'layout':<7}{'alt reading':<18}{'LL(cur)':>9}{'LL(alt)':>9}{'Δ':>8}{'needs':>7}  decision")
    for tok in args.tokens:
        cur = args.layout or ("ru" if CYR.search(tok) else "en")
        keys = keymap.keys_for(tok, cur)
        if keys is None:
            print(f"{tok:<18}{cur:<7}(contains characters that no {cur.upper()} key produces)")
            continue
        alt = keymap.render(keys, keymap.other(cur))
        mc, vc, oc = models[cur]
        ma, va, oa = models[keymap.other(cur)]
        lc = float(normalised(mc, vc, [tok], oc)[0])
        la = float(normalised(ma, va, [alt], oa)[0])
        n = keymap.core_len(keys)
        tau = (args.threshold if args.threshold is not None else taus[cur]) + float(margins_for([n], table)[0])
        delta = la - lc
        if n < 3:
            verdict = "keep (too short)"
        elif not alt_is_word(alt):
            verdict = "keep (other layout would not give a word)"
        else:
            verdict = f"SWITCH -> {alt}" if delta > tau else "keep"
        print(f"{tok:<18}{cur.upper():<7}{alt:<18}{lc:9.3f}{la:9.3f}{delta:8.3f}{tau:7.2f}  {verdict}")


if __name__ == "__main__":
    main()
