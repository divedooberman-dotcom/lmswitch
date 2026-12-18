"""End-to-end pipeline smoke test on a synthetic corpus (~1 minute, no real data needed).

    python smoke_test.py

Checks: training runs and learns, the packed .bin round-trips, int8 drift is small, the size
budget holds, the reference file and the CLI scorer work, the evaluator runs.
It writes only into a temporary folder.
"""
from __future__ import annotations

import json
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np

import keymap
import quant
from scoring import normalised

HERE = Path(__file__).resolve().parent


def run(*args: str) -> str:
    proc = subprocess.run([sys.executable, *args], cwd=HERE, capture_output=True, text=True,
                          encoding="utf-8", env={**__import__("os").environ, "PYTHONIOENCODING": "utf-8"})
    if proc.returncode:
        raise SystemExit(f"FAILED: {' '.join(args)}\n{proc.stdout}\n{proc.stderr}")
    return proc.stdout


def main() -> None:
    with tempfile.TemporaryDirectory(prefix="lmswitch_smoke_") as tmp:
        out = Path(tmp)
        print("1/6 training both models on a synthetic corpus ...")
        run("train.py", "--lang", "both", "--synthetic", "--steps", "250", "--pool", "30000", "--batch", "128",
            "--log-every", "125", "--threads", "4", "--out", str(out))

        print("2/6 packed files ...")
        for lang in ("en", "ru"):
            blob = (out / f"{lang}.bin").read_bytes()
            assert 20 * 1024 <= len(blob) <= 40 * 1024, f"{lang}.bin is {len(blob)} bytes, outside the ~20-36 KB budget"
            packed = quant.unpack(blob)  # also verifies magic + checksum
            assert packed.vocab.lang == lang and packed.config.layers == 5 and packed.config.hidden == 24
            print(f"    {lang}.bin {len(blob) / 1024:.1f} KiB, vocab {packed.config.vocab_size}, "
                  f"offset {packed.ll_offset:+.3f}")
            # patching the offset keeps the file valid
            assert quant.unpack(quant.set_ll_offset(blob, 0.0)).ll_offset == 0.0

        print("3/6 int8 drift vs the float checkpoint ...")
        import torch
        from model import Config, TinyLlama
        for lang in ("en", "ru"):
            ck = torch.load(out / f"{lang}.pt", weights_only=False)
            fp = TinyLlama(Config(**ck["config"]))
            fp.load_state_dict(ck["state"])
            fp.eval()
            q, vocab, _ = quant.load_bin(out / f"{lang}.bin")
            from train import synthetic_words
            words = synthetic_words(lang).words[:300]
            drift = np.abs(normalised(fp, vocab, words) - normalised(q, vocab, words)).max()
            assert drift < 0.05, f"{lang}: int8 drift {drift:.4f} nats/char is too large"
            print(f"    {lang}: max |fp32 - int8| = {drift:.4f} nats/char")

        print("4/6 the model learned something (in-language > shuffled letters) ...")
        rng = np.random.default_rng(0)
        for lang in ("en", "ru"):
            q, vocab, _ = quant.load_bin(out / f"{lang}.bin")
            words = synthetic_words(lang).words[:200]
            shuffled = ["".join(rng.permutation(list(w))) for w in words]
            good, bad = normalised(q, vocab, words).mean(), normalised(q, vocab, shuffled).mean()
            assert good > bad, f"{lang}: real {good:.3f} not above shuffled {bad:.3f}"
            print(f"    {lang}: real {good:.3f}  shuffled {bad:.3f}")

        print("5/6 reference file + CLI scorer ...")
        run("make_reference.py", "--models", str(out))
        ref = json.loads((out / "reference.json").read_text(encoding="utf-8"))
        assert len(ref["en"]["items"]) > 100 and len(ref["ru"]["items"]) > 100
        text = run("score.py", "ghbdtn", "руддщ", "docker", "--models", str(out))
        assert "ghbdtn" in text and "руддщ" in text
        print("    " + text.strip().replace("\n", "\n    "))

        print("6/6 evaluator ...")
        text = run("evaluate.py", "--models", str(out), "--synthetic", "--write-meta")
        meta = json.loads((out / "meta.json").read_text(encoding="utf-8"))
        assert set(meta["thresholds"]) >= {"en_to_ru", "ru_to_en"}
        print("    meta.json thresholds:", meta["thresholds"])
    print("\nSMOKE TEST PASSED")


if __name__ == "__main__":
    main()
