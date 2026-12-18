"""Write models/reference.json: golden log-likelihoods for the Rust parity test.

The numbers come from PyTorch running the *dequantised int8 weights read back from the .bin*
(float32 math), i.e. exactly the function the daemon's integer-weight engine must reproduce.

    python make_reference.py --models ../models
"""
from __future__ import annotations

import argparse
import json
import random
from pathlib import Path

import keymap
import quant
from scoring import raw_scores

# Deliberately nasty strings: case, ё folding, out-of-vocab symbols, empty, long, punctuation.
EDGE = ["", "a", "я", "Hello", "HELLO", "Привет", "ПРИВЕТ", "ёж", "Ёлка", "ёлочка", "don't", "it's",
        "[jxe", "{foo}", "@home", "a_b", "x=1", "http://x.y", "привет,", "(привет)", '"hello"', "hello...",
        "what?!", "state-of-the-art", "что-то", "a" * 40, "щ" * 45, "z" * 60, "ab", "ц", "-", "?!",
        "docker", "nginx", "kubectl", "вщслук", "тпштч", "ghbdtn", "руддщ", "k.,k.", "'nj", ";bpym"]


def main() -> None:
    here = Path(__file__).resolve().parent
    ap = argparse.ArgumentParser()
    ap.add_argument("--models", default=str(here.parent / "models"))
    ap.add_argument("--seed", type=int, default=3)
    args = ap.parse_args()
    models_dir = Path(args.models)
    rng = random.Random(args.seed)

    handmade = []
    for line in (here / "eval_data" / "handmade_pairs.tsv").read_text(encoding="utf-8").splitlines():
        if line.strip() and not line.startswith("#"):
            handmade.append(line.split("\t")[0])

    out = {"format": 1, "note": "sum = sum of log-probs of chars + <eos>; n = number of scored tokens (chars+1)"}
    for lang in ("en", "ru"):
        model, vocab, offset = quant.load_bin(models_dir / f"{lang}.bin")
        texts = list(EDGE) + handmade
        # wrong-layout renderings of the hand-made words, both ways
        for w in handmade:
            for src in ("en", "ru"):
                r = keymap.retype(w, src)
                if r:
                    texts.append(r)
        # random strings over this model's alphabet
        chars = [c for c in vocab.chars if c not in "-,.?!:;\"()"]
        for _ in range(60):
            texts.append("".join(rng.choice(chars) for _ in range(rng.randint(1, 18))))
        texts = list(dict.fromkeys(texts))
        sums, ns = raw_scores(model, vocab, texts)
        out[lang] = {
            "ll_offset": offset,
            "items": [{"text": t, "ids": vocab.encode(t), "sum": float(s), "n": int(n)}
                      for t, s, n in zip(texts, sums, ns)],
        }
        print(f"{lang}: {len(texts)} reference strings")
    path = models_dir / "reference.json"
    path.write_text(json.dumps(out, ensure_ascii=False), encoding="utf-8")
    print("wrote", path, f"({path.stat().st_size // 1024} KiB)")


if __name__ == "__main__":
    main()
