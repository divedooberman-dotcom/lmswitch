"""Length-normalised log-likelihood of a token under one language model.

    LL(text) = ( sum_i log p(c_i | c_<i)  +  log p(<eos> | c) ) / (n_chars + 1)   - ll_offset

The daemon (daemon/src/model.rs) implements the identical definition, which is what the
parity test checks.  `ll_offset` is a per-model calibration constant stored in the .bin header.
"""
from __future__ import annotations

import numpy as np
import torch

from model import TinyLlama, token_score
from vocab import PAD, Vocab


@torch.no_grad()
def raw_scores(model: TinyLlama, vocab: Vocab, texts: list[str], batch: int = 4096,
               max_chars: int = 46) -> tuple[np.ndarray, np.ndarray]:
    """(sum of log-probs, number of scored targets) for every text."""
    model.eval()
    sums = np.zeros(len(texts), dtype=np.float64)
    ns = np.zeros(len(texts), dtype=np.int64)
    order = sorted(range(len(texts)), key=lambda i: len(texts[i]))
    for start in range(0, len(order), batch):
        chunk = order[start:start + batch]
        enc = [vocab.encode(texts[i], max_chars) for i in chunk]
        width = max(len(e) for e in enc)
        ids = torch.full((len(chunk), width), PAD, dtype=torch.long)
        for r, e in enumerate(enc):
            ids[r, : len(e)] = torch.tensor(e)
        s, n = token_score(model, ids)
        sums[chunk] = s.double().numpy()
        ns[chunk] = n.numpy()
    return sums, ns


def normalised(model: TinyLlama, vocab: Vocab, texts: list[str], offset: float = 0.0) -> np.ndarray:
    s, n = raw_scores(model, vocab, texts)
    return s / np.maximum(n, 1) - offset
