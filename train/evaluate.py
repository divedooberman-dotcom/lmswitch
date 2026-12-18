"""Measure how well  Δ = LL(alt) - LL(current)  separates wrong-layout text from correct text.

For a word w of language L typed on the keys that spell it in L:
  * layout L active      ->  screen shows w            (correct; must NOT switch)
  * other layout active  ->  screen shows retype(w)    (wrong layout; SHOULD switch)
Both cases use the same keystrokes, so one signed score per word covers both:

    D(w) = LL_L(w) - LL_other(retype(w))        keep-case Δ = -D,  switch-case Δ = +D

For each direction (current layout EN or RU) we report, as a function of the threshold τ:
  FPR  = share of correctly typed words that would be switched (frequency-weighted: the number
         that matters when you type all day) and   recall = share of wrong-layout words rescued.
The recommended τ is the smallest one whose weighted FPR on the TUNE split is <= --target-fpr;
the numbers printed afterwards come from the untouched TEST split.

    python evaluate.py --models ../models [--write-meta]
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path

import numpy as np

import corpus
import keymap
import quant
from scoring import normalised

LANGS = ("en", "ru")
LEN_BUCKETS = [(3, 3), (4, 4), (5, 5), (6, 8), (9, 99)]
# Extra Δ a word of N letters must clear on top of the direction's base τ. KEEP IN SYNC with
# `length_margin` in daemon/src/decision.rs (the daemon applies exactly this rule).
# Shape taken from the per-length table at the bottom of the README ("tuning" section): short words
# have little evidence, so they must clear a much larger margin for the same false-switch rate.
DEFAULT_MARGINS = "3:2.5,4:1.6,5:1.3,6:0.6,7:0.6"


def parse_margins(spec: str) -> dict[int, float]:
    out = {}
    for part in spec.split(","):
        if part.strip():
            n, m = part.split(":")
            out[int(n)] = float(m)
    return out


def margins_for(lengths, table: dict[int, float]) -> np.ndarray:
    """Margin per token from its length N (keystrokes after trimming edge punctuation, exactly what the
    daemon measures): table[N], 0 beyond the table's largest N and for N below its smallest."""
    top = max(table) if table else 0
    return np.array([table.get(int(n), 0.0) if n <= top else 0.0 for n in lengths])


def load_models(models_dir: Path, offsets: bool = True) -> dict:
    out = {}
    for lang in LANGS:
        model, vocab, offset = quant.load_bin(models_dir / f"{lang}.bin")
        out[lang] = (model, vocab, offset if offsets else 0.0)
    return out


def alt_is_word(alt: str, min_letters: int = 3) -> bool:
    """Mirror of `token::is_plausible_word` in the daemon: would the other-layout reading of these
    keystrokes be a word at all? Edge punctuation is trimmed; inside, only letters, ' and - may appear."""
    start = next((i for i, c in enumerate(alt) if c.isalpha()), len(alt))
    end = next((i for i in range(len(alt) - 1, -1, -1) if alt[i].isalpha()), -1) + 1
    core = alt[start:end]
    if sum(c.isalpha() for c in core) < min_letters:
        return False
    return all(c.isalpha() or c in "'-" for c in core)


def decorate(word: str, rng: np.random.Generator) -> str:
    """Same punctuation habits as the training tokens (typable in both layouts)."""
    r = rng.random()
    lead = trail = ""
    if r < corpus.P_LEAD:
        lead, trail = ('"', '"') if rng.random() < 0.5 else ("(", ")")
        if rng.random() < 0.5:
            trail = ""
    if not trail and rng.random() < corpus.P_TRAIL:
        trail = corpus._TRAIL[int(rng.choice(len(corpus._TRAIL), p=corpus._TRAIL_P))]
    return lead + word + trail


def d_scores(models: dict, lang: str, typed: list[str]) -> np.ndarray:
    """D = (LL_L(w) - off_L) - (LL_other(retype(w)) - off_other) for every typed token."""
    other = keymap.other(lang)
    shown = [keymap.retype(w, lang) or "" for w in typed]
    m, v, off = models[lang]
    mo, vo, offo = models[other]
    return normalised(m, v, typed, off) - normalised(mo, vo, shown, offo)


def eval_set(words: corpus.Words, bucket_ids, rng, power: float = 1.0) -> tuple[list[str], list[str], np.ndarray]:
    """Held-out words of the given bucket(s), as typed tokens, with weight count**power."""
    ids = {bucket_ids} if isinstance(bucket_ids, int) else set(bucket_ids)
    keep = [i for i, w in enumerate(words.words) if corpus.bucket(w) in ids and len(w) >= 3]
    plain = [words.words[i] for i in keep]
    typed = [decorate(w, rng) for w in plain]
    return plain, typed, words.counts[keep] ** power


def sweep(d_keep, w_keep, d_switch, w_switch, grid, m_keep=0.0, m_switch=0.0):
    """For each τ: weighted FPR (keep words with -D > τ+margin) and weighted recall (switch words with D > τ+margin)."""
    fpr = np.array([(w_keep * (-d_keep > t + m_keep)).sum() / w_keep.sum() for t in grid])
    rec = np.array([(w_switch * (d_switch > t + m_switch)).sum() / w_switch.sum() for t in grid])
    return fpr, rec


def pick(grid, fpr, target):
    ok = np.where(fpr <= target)[0]
    return float(grid[ok[0]]) if len(ok) else float(grid[-1])


def main() -> None:
    here = Path(__file__).resolve().parent
    default_data = here.parent.parent / "Punto Switcher" / "data"
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--models", default=str(here.parent / "models"))
    ap.add_argument("--wordlist-en", default=str(default_data / "en_full.txt"))
    ap.add_argument("--wordlist-ru", default=str(default_data / "ru_full.txt"))
    ap.add_argument("--synthetic", action="store_true")
    ap.add_argument("--target-fpr", type=float, default=0.0005, help="weighted false-switch rate to tune for")
    ap.add_argument("--eval-min-count", type=int, default=3)
    ap.add_argument("--write-meta", action="store_true", help="write models/meta.json with the thresholds")
    ap.add_argument("--seed", type=int, default=5)
    ap.add_argument("--weight-power", type=float, default=0.5,
                    help="a word counts count**p in the rates (1 = raw frequency, dominated by a handful of "
                         "words that happen to be held out; 0.5 = same weighting as in training)")
    ap.add_argument("--calibration", choices=["centered", "raw", "auto"], default="centered",
                    help="'centered' = scores minus the ll_offset stored in the .bin (what the daemon does); "
                         "'raw' needs `python quant.py zero-offsets`; 'auto' picks the better one")
    ap.add_argument("--margins", default=DEFAULT_MARGINS,
                    help='length margins "len:extra,..." (must match decision.rs; "" = none)')
    args = ap.parse_args()
    table = parse_margins(args.margins)
    models_dir = Path(args.models)
    rng = np.random.default_rng(args.seed)
    grid = np.round(np.arange(-1.0, 8.0, 0.05), 3)

    # ---- corpora for evaluation (min_count low on purpose: includes names, typos, slang) --------
    data = {}
    for lang in LANGS:
        if args.synthetic:
            from train import synthetic_words
            data[lang] = synthetic_words(lang)
        else:
            data[lang] = corpus.load_wordlist(getattr(args, f"wordlist_{lang}"), lang,
                                              min_count=args.eval_min_count, max_words=600_000)
            if lang == "en":
                data[lang] = corpus.with_extra(data[lang], corpus.load_counted("contractions_en.txt"))

    results = {}
    for calib in ("centered", "raw"):
        models = load_models(models_dir, offsets=(calib == "centered"))
        per = {}
        for lang in LANGS:
            sets = {}
            # τ is tuned on TUNE+VAL (10% of words, never trained on); TEST (5%) is only reported
            for split, b in (("tune", (corpus.BUCKET_TUNE, corpus.BUCKET_VAL)), ("test", corpus.BUCKET_TEST)):
                plain, typed, counts = eval_set(data[lang], b, rng, args.weight_power)
                d = d_scores(models, lang, typed)
                lens = np.array([keymap.token_len(t, lang) for t in typed])
                guard = np.array([alt_is_word(keymap.retype(t, lang) or "") for t in typed])
                d_keep = np.where(guard, d, np.inf)  # -d_keep = -inf  ->  never switched
                sets[split] = (lens, d, counts, d_keep)
            per[lang] = sets
        results[calib] = (models, per)

    # direction "cur=EN" : keep-words are EN, switch-words are RU ; "cur=RU": the opposite
    def direction(per, cur: str, split: str):
        other = keymap.other(cur)
        pk, _, wk, dk = per[cur][split]      # keep-case uses the guarded scores
        ps, ds, ws, _ = per[other][split]    # switch-case: the intended word is real, no guard
        return (np.asarray(dk), wk.astype(float), np.asarray(ds), ws.astype(float), pk, ps)

    def margins(pk, ps):
        return margins_for(pk, table), margins_for(ps, table)

    chosen = {}
    summary = {}
    for calib, (models, per) in results.items():
        thr = {}
        rows = {}
        for cur in LANGS:
            dk, wk, ds, ws, pk, ps = direction(per, cur, "tune")
            mk, ms = margins(pk, ps)
            fpr, rec = sweep(dk, wk, ds, ws, grid, mk, ms)
            t = pick(grid, fpr, args.target_fpr)
            thr[cur] = t
            tdk, twk, tds, tws, tpk, tps = direction(per, cur, "test")
            tmk, tms = margins(tpk, tps)
            tfpr, trec = sweep(tdk, twk, tds, tws, np.array([t]), tmk, tms)
            # unweighted (per word type) numbers too: the long tail is where mistakes concentrate
            u_fpr = float((-tdk > t + tmk).mean())
            u_rec = float((tds > t + tms).mean())
            rows[cur] = {"tau": t, "test_fpr_weighted": float(tfpr[0]), "test_recall_weighted": float(trec[0]),
                         "test_fpr_unweighted": u_fpr, "test_recall_unweighted": u_rec}
        summary[calib] = {"thresholds": thr, "rows": rows}
    # pick the calibration with the better mean weighted recall at the target FPR
    best = max(summary, key=lambda c: np.mean([summary[c]["rows"][l]["test_recall_weighted"] for l in LANGS]))
    if args.calibration != "auto":
        best = args.calibration

    print(f"\n=== calibration comparison (target weighted FPR {args.target_fpr:.2%}, weights count^{args.weight_power}) ===")
    for calib in summary:
        for cur in LANGS:
            r = summary[calib]["rows"][cur]
            print(f"  {calib:9s} cur={cur.upper()}  τ={r['tau']:5.2f}   TEST weighted FPR {r['test_fpr_weighted']:.3%}"
                  f"  recall {r['test_recall_weighted']:.2%}   | per-word-type FPR {r['test_fpr_unweighted']:.2%}"
                  f"  recall {r['test_recall_unweighted']:.2%}")
    print(f"  -> using '{best}' calibration ({'the offsets stored in the .bin' if best == 'centered' else 'needs zero-offsets'})")

    models, per = results[best]
    thr = summary[best]["thresholds"]

    print("\n=== TEST split by word length (tuned τ + length margins) ===")
    print("  cur   len    n_keep  FPR(w)   n_switch  recall(w)")
    for cur in LANGS:
        dk, wk, ds, ws, pk, ps = direction(per, cur, "test")
        lk, ls = np.asarray(pk), np.asarray(ps)
        for lo, hi in LEN_BUCKETS:
            mk, ms = (lk >= lo) & (lk <= hi), (ls >= lo) & (ls <= hi)
            if not mk.any() or not ms.any():
                continue
            fpr = (wk[mk] * (-dk[mk] > thr[cur] + margins_for(lk[mk], table))).sum() / wk[mk].sum()
            rec = (ws[ms] * (ds[ms] > thr[cur] + margins_for(ls[ms], table))).sum() / ws[ms].sum()
            print(f"  {cur.upper()}  {lo:>2}-{hi:<3} {mk.sum():8d}  {fpr:7.3%}  {ms.sum():8d}  {rec:8.2%}")

    print("\n=== threshold sweep on TEST (base τ + length margins) (cur=EN | cur=RU)  [weighted FPR / recall] ===")
    for t in (0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 4.0):
        cells = []
        for cur in LANGS:
            dk, wk, ds, ws, pk, ps = direction(per, cur, "test")
            mk, ms = margins(pk, ps)
            f, r = sweep(dk, wk, ds, ws, np.array([t]), mk, ms)
            cells.append(f"FPR {f[0]:7.3%} rec {r[0]:6.2%}")
        print(f"  τ={t:4.1f}   EN: {cells[0]}   |   RU: {cells[1]}")

    # ---- hand-made sanity list -----------------------------------------------------------------
    print("\n=== hand-made cases (Δ = LL(alt) - LL(current), using the tuned per-direction τ) ===")
    miss = []
    total = ok = 0
    path = here / "eval_data" / "handmade_pairs.tsv"
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        word, lang, how = line.split("\t")
        wrong = how == "wrong"
        cur = keymap.other(lang) if wrong else lang
        screen = keymap.retype(word, lang) if wrong else word
        alt = word if wrong else keymap.retype(word, lang)
        mc, vc, oc = models[cur]
        ma, va, oa = models[keymap.other(cur)]
        delta = float(normalised(ma, va, [alt], oa)[0] - normalised(mc, vc, [screen], oc)[0])
        n = keymap.token_len(word, lang)
        need = thr[cur] + float(margins_for([n], table)[0])
        switched = delta > need and n >= 3 and alt_is_word(alt)
        total += 1
        if switched == wrong:
            ok += 1
        else:
            miss.append((word, lang, how, screen, delta, need))
    print(f"  {ok}/{total} handled correctly")
    for word, lang, how, screen, delta, t in miss:
        kind = "MISSED SWITCH" if how == "wrong" else "FALSE SWITCH "
        print(f"    {kind}  {word!r:14} ({lang}, {how})  screen={screen!r:14}  Δ={delta:+.2f}  τ={t:.2f}")

    # ---- spec examples -------------------------------------------------------------------------
    print("\n=== spec examples ===")
    for screen, cur in [("ghbdtn", "en"), ("руддщ", "ru"), ("docker", "en"), ("nginx", "en"),
                        ("yaml", "en"), ("sudo", "en"), ("вщслук", "ru"), ("тпштч", "ru")]:
        mc, vc, oc = models[cur]
        ma, va, oa = models[keymap.other(cur)]
        keys = keymap.keys_for(screen, cur)
        alt = keymap.render(keys, keymap.other(cur))
        lc = float(normalised(mc, vc, [screen], oc)[0])
        la = float(normalised(ma, va, [alt], oa)[0])
        print(f"  on screen {screen!r:10} ({cur.upper()})  alt {alt!r:10}  LL(cur)={lc:+.2f}  LL(alt)={la:+.2f}"
              f"  Δ={la - lc:+.2f}  -> {'SWITCH' if la - lc > thr[cur] + float(margins_for([keymap.token_len(screen, cur)], table)[0]) and alt_is_word(alt) else 'keep'}")

    if args.write_meta:
        meta = {
            "score": "LL = (sum log p(chars) + log p(<eos>)) / (n_chars + 1) - ll_offset;  delta = LL_alt - LL_cur",
            "calibration": best,
            "target_weighted_fpr": args.target_fpr,
            "length_margin": {str(k): v for k, v in table.items()},
            "thresholds": {"en_to_ru": thr["en"], "ru_to_en": thr["ru"], "recommended_single": max(thr.values())},
            "test_metrics": summary[best]["rows"],
            "models": {l: json.loads((models_dir / f"{l}.json").read_text(encoding="utf-8"))
                       for l in LANGS if (models_dir / f"{l}.json").exists()},
        }
        (models_dir / "meta.json").write_text(json.dumps(meta, indent=2, ensure_ascii=False), encoding="utf-8")
        print(f"\nwrote {models_dir / 'meta.json'}")
        if best == "raw":
            print("NOTE: 'raw' calibration won - run `python quant.py zero-offsets` before export.")


if __name__ == "__main__":
    main()
