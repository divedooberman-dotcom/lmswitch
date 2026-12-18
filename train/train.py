"""Train the EN and/or RU tiny character LM and export packed int8 weights.

    python train.py --lang both --wordlist-en <en_full.txt> --wordlist-ru <ru_full.txt> --out ../models
    python train.py --lang en --synthetic --steps 150 --out <tmp>          # pipeline smoke run

Outputs per language:  <out>/<lang>.bin   (int8 weights, what the daemon loads)
                       <out>/<lang>.pt    (float32 checkpoint, for further tuning)
                       <out>/<lang>.json  (training metadata and size/quantisation report)
"""
from __future__ import annotations

import argparse
import json
import math
import os
import time
from pathlib import Path

import numpy as np
import torch
import torch.nn.functional as F

import corpus
import quant
from model import Config, TinyLlama
from scoring import normalised
from vocab import PAD, Vocab


# ------------------------------------------------------------------------------------------
def synthetic_words(lang: str, n: int = 3000, seed: int = 0) -> corpus.Words:
    """Pronounceable pseudo-words with Zipfian counts: only for the smoke test."""
    rng = np.random.default_rng(seed)
    if lang == "en":
        cons, vows = list("bcdfghklmnprstvw"), list("aeiou")
    else:
        cons, vows = list("бвгдклмнпрстфхч"), list("аеиоуы")
    seen: dict[str, int] = {}
    ranks = 1
    while len(seen) < n:
        syl = int(rng.integers(1, 4))
        w = "".join(rng.choice(cons) + rng.choice(vows) + (rng.choice(cons) if rng.random() < 0.4 else "")
                    for _ in range(syl))
        if w not in seen:
            seen[w] = int(1_000_000 / ranks)
            ranks += 1
    return corpus.Words(list(seen), np.array(list(seen.values()), dtype=np.float64))


def default_config(lang: str, vocab_size: int, args) -> Config:
    inter = args.inter if args.inter else (48 if lang == "en" else 56)
    return Config(vocab_size=vocab_size, hidden=args.hidden, layers=args.layers, heads=args.heads,
                  kv_heads=args.kv_heads, head_dim=args.hidden // args.heads, inter=inter)


def length_blocks(lens: np.ndarray, batch: int, rng) -> np.ndarray:
    """Shuffled batches of similar-length rows: padding to the longest row of a random batch
    would otherwise waste ~2x compute.  The jitter re-mixes the blocks every epoch."""
    order = np.argsort(lens + rng.random(len(lens)) * 3.0)
    n = len(order) // batch
    blocks = order[: n * batch].reshape(n, batch)
    rng.shuffle(blocks)
    return blocks


def batches_loss(model, pool, lens, idx_batch):
    rows = pool[idx_batch]
    width = int(lens[idx_batch].max())
    ids = torch.from_numpy(rows[:, :width].astype(np.int64))
    logits = model(ids[:, :-1])
    return F.cross_entropy(logits.reshape(-1, logits.shape[-1]), ids[:, 1:].reshape(-1), ignore_index=PAD)


@torch.no_grad()
def eval_pool_loss(model, pool, lens, bs=4096) -> float:
    model.eval()
    tot, cnt = 0.0, 0
    for s in range(0, len(pool), bs):
        idx = np.arange(s, min(s + bs, len(pool)))
        rows = pool[idx]
        ids = torch.from_numpy(rows[:, : int(lens[idx].max())].astype(np.int64))
        logits = model(ids[:, :-1])
        loss = F.cross_entropy(logits.reshape(-1, logits.shape[-1]), ids[:, 1:].reshape(-1),
                               ignore_index=PAD, reduction="sum")
        tot += float(loss)
        cnt += int((ids[:, 1:] != PAD).sum())
    model.train()
    return tot / cnt


def train_language(lang: str, args) -> dict:
    t0 = time.time()
    torch.manual_seed(args.seed)
    fold = not args.keep_yo
    vocab = Vocab(lang, fold_yo=fold)

    # ---- data ---------------------------------------------------------------------------
    if args.synthetic:
        data = synthetic_words(lang)
    else:
        path = getattr(args, f"wordlist_{lang}")
        data = corpus.load_wordlist(path, lang, fold_yo=fold, min_count=args.min_count, max_words=args.max_words)
        if lang == "en":
            # the subtitle list is split at apostrophes ("don" + "'t"): put the contractions back
            data = corpus.with_extra(data, corpus.load_counted("contractions_en.txt"))
    terms = corpus.load_terms(f"it_terms_{lang}.txt", lang, fold)
    poss_p = corpus.P_POSS if lang == "en" else 0.0
    # jargon enters with the weight of a mid-frequency word so it is seen often enough to be learnt
    term_count = float(np.median(data.counts[: max(10, len(data) // 4)])) if len(data) else 1000.0
    have = set(data.words)
    words = data.words + [t for t in terms if t not in have]
    counts = np.concatenate([data.counts, np.full(len(words) - len(data.words), term_count)])
    for t in terms:  # make sure jargon is not under-weighted if the corpus already had it rarely
        if t in have:
            i = data.words.index(t)
            counts[i] = max(counts[i], term_count)

    buckets = np.array([corpus.bucket(w) for w in words])
    if args.train_all:
        # Final model: every word, held-out buckets included. (Thresholds were tuned on a model that
        # never saw those words, so they are conservative for ones it has now seen.)
        is_train = np.ones(len(words), dtype=bool)
    else:
        is_train = (buckets != corpus.BUCKET_TUNE) & (buckets != corpus.BUCKET_VAL) & (buckets != corpus.BUCKET_TEST)
    w_train = np.where(is_train)[0]
    w_val = np.where(buckets == corpus.BUCKET_VAL)[0]
    weights = counts ** args.alpha
    print(f"[{lang}] words: {len(words)} total, {len(w_train)} train, {len(w_val)} val "
          f"(+{len(terms)} jargon terms)", flush=True)

    pool, lens = corpus.build_pool([words[i] for i in w_train], weights[w_train], vocab, args.pool, args.seed,
                                   possessive_p=poss_p)
    vpool, vlens = corpus.build_pool([words[i] for i in w_val], weights[w_val], vocab, min(40000, args.pool),
                                     args.seed + 1, possessive_p=poss_p)
    print(f"[{lang}] pool {pool.shape} built in {time.time() - t0:.0f}s", flush=True)

    # ---- model --------------------------------------------------------------------------
    cfg = default_config(lang, len(vocab), args)
    model = TinyLlama(cfg)
    n_params = sum(p.numel() for p in model.parameters())
    print(f"[{lang}] vocab={len(vocab)} params={n_params} (~{n_params / 1024:.1f} KiB as int8)", flush=True)
    opt = torch.optim.AdamW(model.parameters(), lr=args.lr, betas=(0.9, 0.98), weight_decay=args.wd)

    def lr_at(step: int) -> float:
        if step < args.warmup:
            return args.lr * (step + 1) / args.warmup
        p = (step - args.warmup) / max(1, args.steps - args.warmup)
        return args.lr * (0.05 + 0.95 * 0.5 * (1 + math.cos(math.pi * p)))

    rng = np.random.default_rng(args.seed + 7)
    model.train()
    hist = []
    blocks, next_block = np.empty((0, args.batch), dtype=np.int64), 0
    for step in range(args.steps):
        for g in opt.param_groups:
            g["lr"] = lr_at(step)
        if next_block >= len(blocks):
            blocks, next_block = length_blocks(lens, args.batch, rng), 0
        idx = blocks[next_block]
        next_block += 1
        loss = batches_loss(model, pool, lens, idx)
        opt.zero_grad(set_to_none=True)
        loss.backward()
        torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
        opt.step()
        if step % args.log_every == 0 or step == args.steps - 1:
            vl = eval_pool_loss(model, vpool, vlens)
            tl = loss.item()
            hist.append((step, tl, vl))
            print(f"[{lang}] step {step:5d}  train {tl:.4f}  val {vl:.4f}  "
                  f"lr {lr_at(step):.5f}  {time.time() - t0:.0f}s", flush=True)

    model.eval()
    # ---- calibration offset + quantisation report ---------------------------------------
    val_words = [words[i] for i in w_val]
    val_w = weights[w_val] / weights[w_val].sum()
    fp_scores = normalised(model, vocab, val_words)
    offset = float((fp_scores * val_w).sum())  # weighted mean per-token LL of in-language words
    offset_source = "val"
    if args.offset_from:
        # --train-all: the VAL words were trained on, so their LL is optimistic; reuse the honest
        # (held-out) offset measured on the evaluation model instead.
        offset = float(json.loads((Path(args.offset_from) / f"{lang}.json").read_text(encoding="utf-8"))["ll_offset"])
        offset_source = str(Path(args.offset_from) / f"{lang}.json")

    blob = quant.pack(model, vocab, ll_offset=offset)
    packed = quant.unpack(blob)
    qmodel = quant.to_torch(packed)
    q_scores = normalised(qmodel, vocab, val_words)
    drift = np.abs(q_scores - fp_scores)
    out_dir = Path(args.out)
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / f"{lang}.bin").write_bytes(blob)
    torch.save({"state": model.state_dict(), "config": cfg.to_dict(), "vocab": vocab.tokens,
                "fold_yo": fold, "ll_offset": offset}, out_dir / f"{lang}.pt")
    report = {
        "lang": lang, "bytes": len(blob), "params": n_params, "vocab": len(vocab),
        "config": cfg.to_dict(), "fold_yo": fold, "ll_offset": offset, "ll_offset_source": offset_source,
        "trained_on_all_words": bool(args.train_all),
        "val_loss_fp32": hist[-1][2], "val_ll_fp32": float((fp_scores * val_w).sum()),
        "val_ll_int8": float((q_scores * val_w).sum()),
        "int8_mean_abs_drift": float((drift * val_w).sum()), "int8_max_abs_drift": float(drift.max()),
        "steps": args.steps, "batch": args.batch, "pool": args.pool, "alpha": args.alpha,
        "seconds": round(time.time() - t0, 1),
    }
    (out_dir / f"{lang}.json").write_text(json.dumps(report, indent=2, ensure_ascii=False), encoding="utf-8")
    print(f"[{lang}] wrote {out_dir / (lang + '.bin')}: {len(blob)} bytes "
          f"({len(blob) / 1024:.1f} KiB)  int8 drift mean {report['int8_mean_abs_drift']:.4f} "
          f"max {report['int8_max_abs_drift']:.4f} nats/char", flush=True)
    return report


def main() -> None:
    here = Path(__file__).resolve().parent
    default_data = here.parent.parent / "Punto Switcher" / "data"
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--lang", choices=["en", "ru", "both"], default="both")
    ap.add_argument("--wordlist-en", default=str(default_data / "en_full.txt"))
    ap.add_argument("--wordlist-ru", default=str(default_data / "ru_full.txt"))
    ap.add_argument("--synthetic", action="store_true", help="tiny generated corpus (smoke test)")
    ap.add_argument("--out", default=str(here.parent / "models"))
    ap.add_argument("--min-count", type=int, default=20)
    ap.add_argument("--max-words", type=int, default=250_000)
    ap.add_argument("--alpha", type=float, default=0.5, help="sampling weight = count ** alpha")
    ap.add_argument("--train-all", action="store_true",
                    help="final model: also train on the TUNE/VAL/TEST buckets (evaluate with a normal run first)")
    ap.add_argument("--offset-from", default="",
                    help="directory of a held-out run whose <lang>.json supplies ll_offset (use with --train-all)")
    ap.add_argument("--keep-yo", action="store_true", help="keep ё as its own letter instead of folding to е")
    ap.add_argument("--hidden", type=int, default=24)
    ap.add_argument("--layers", type=int, default=5)
    ap.add_argument("--heads", type=int, default=3)
    ap.add_argument("--kv-heads", type=int, default=3)
    ap.add_argument("--inter", type=int, default=0, help="MLP width (default 48 EN / 56 RU)")
    ap.add_argument("--steps", type=int, default=6000)
    ap.add_argument("--batch", type=int, default=1024)
    ap.add_argument("--pool", type=int, default=2_000_000)
    ap.add_argument("--lr", type=float, default=4e-3)
    ap.add_argument("--wd", type=float, default=0.01)
    ap.add_argument("--warmup", type=int, default=200)
    ap.add_argument("--log-every", type=int, default=500)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--threads", type=int, default=0)
    args = ap.parse_args()
    if args.threads:
        torch.set_num_threads(args.threads)
    langs = ["en", "ru"] if args.lang == "both" else [args.lang]
    for lang in langs:
        train_language(lang, args)


if __name__ == "__main__":
    os.environ.setdefault("PYTHONIOENCODING", "utf-8")
    main()
