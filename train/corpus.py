"""Dataset construction: clean frequency lists, deterministic splits, token pool with punctuation.

Input is a "word count" list per language (FrequencyWords / OpenSubtitles format). The models
are trained on *whitespace-delimited typed tokens* -- exactly the unit the daemon scores on
Space -- so a token is a word plus the punctuation that is typically glued to it.
"""
from __future__ import annotations

import re
import zlib
from dataclasses import dataclass
from pathlib import Path

import numpy as np

from vocab import BOS, EOS, PAD, UNK, Vocab

DATA_DIR = Path(__file__).resolve().parent / "data"

_EN_RE = re.compile(r"^[a-z]+(?:['-][a-z]+)*$")
_RU_RE = re.compile(r"^[а-яё]+(?:-[а-яё]+)*$")
_EN_SINGLE = {"a", "i"}
_RU_SINGLE = {"я", "в", "к", "с", "и", "а", "о", "у"}

# Buckets of crc32(word) % 20: who may use a word.
BUCKET_TUNE, BUCKET_VAL, BUCKET_TEST = 0, 1, 2  # everything else is training data


def bucket(word: str) -> int:
    return zlib.crc32(word.encode("utf-8")) % 20


@dataclass
class Words:
    words: list[str]
    counts: np.ndarray  # float64

    def __len__(self) -> int:
        return len(self.words)

    def subset(self, keep) -> "Words":
        idx = [i for i, w in enumerate(self.words) if keep(w)]
        return Words([self.words[i] for i in idx], self.counts[idx])


def load_wordlist(path: str | Path, lang: str, fold_yo: bool = True, min_count: int = 20,
                  max_words: int = 300_000, max_len: int = 24) -> Words:
    """Read "word count" lines, keep clean alphabetic words, merge duplicates (ё->е folding)."""
    pattern, singles = (_EN_RE, _EN_SINGLE) if lang == "en" else (_RU_RE, _RU_SINGLE)
    merged: dict[str, int] = {}
    with open(path, encoding="utf-8", errors="replace") as fh:
        for line in fh:
            parts = line.split()
            if len(parts) != 2:
                continue
            word, cnt = parts[0].lower(), parts[1]
            if not cnt.isdigit() or int(cnt) < min_count:
                continue
            if len(word) > max_len or not pattern.match(word):
                continue
            if len(word) == 1 and word not in singles:
                continue
            if fold_yo:
                word = word.replace("ё", "е")
            merged[word] = merged.get(word, 0) + int(cnt)
    items = sorted(merged.items(), key=lambda kv: -kv[1])[:max_words]
    return Words([w for w, _ in items], np.array([c for _, c in items], dtype=np.float64))


def load_counted(name: str) -> dict[str, int]:
    """Hand-written "word count" supplement (e.g. data/contractions_en.txt); '#' comments."""
    path = DATA_DIR / name
    out: dict[str, int] = {}
    if not path.exists():
        return out
    for line in path.read_text(encoding="utf-8").splitlines():
        parts = line.split("#")[0].split()
        if len(parts) == 2 and parts[1].isdigit():
            out[parts[0].lower()] = int(parts[1])
    return out


def with_extra(data: Words, extra: dict[str, int]) -> Words:
    """Add/raise words from `extra` in a frequency list (keeps it sorted by count)."""
    if not extra:
        return data
    merged = dict(zip(data.words, data.counts.tolist()))
    for w, c in extra.items():
        merged[w] = max(merged.get(w, 0), c)
    items = sorted(merged.items(), key=lambda kv: -kv[1])
    return Words([w for w, _ in items], np.array([c for _, c in items], dtype=np.float64))


def load_terms(name: str, lang: str, fold_yo: bool = True) -> list[str]:
    """Hand-written jargon supplement (one word per line, '#' comments)."""
    path = DATA_DIR / name
    if not path.exists():
        return []
    out = []
    for line in path.read_text(encoding="utf-8").splitlines():
        w = line.split("#")[0].strip().lower()
        if w:
            out.append(w.replace("ё", "е") if fold_yo else w)
    return out


# --- token decoration -------------------------------------------------------------------
_TRAIL = [",", ".", "?", "!", ":", ";", "...", ")", '"']
_TRAIL_P = np.array([0.36, 0.28, 0.10, 0.10, 0.04, 0.02, 0.04, 0.03, 0.03])
_TRAIL_P = _TRAIL_P / _TRAIL_P.sum()
P_TRAIL = 0.20  # chance a token carries trailing punctuation
P_LEAD = 0.04  # chance it starts with a quote or bracket
P_UNK = 0.015  # chance a stray out-of-vocabulary symbol is injected (teaches <unk> is rare)
P_POSS = 0.02  # EN only: chance a word gets a possessive "'s" ("company's"); the subtitle list has none


def build_pool(words: list[str], weights: np.ndarray, vocab: Vocab, n: int, seed: int,
               max_chars: int = 30, possessive_p: float = 0.0) -> tuple[np.ndarray, np.ndarray]:
    """Sample `n` typed tokens (weighted, with replacement) -> (ids[n, L] uint8, lengths[n]).

    Each row is [BOS] lead? chars trail? [EOS], PAD-filled. `weights` need not be normalised.
    """
    rng = np.random.default_rng(seed)
    base = [vocab.encode_chars(w)[:max_chars] for w in words]
    p = np.asarray(weights, dtype=np.float64)
    idx = rng.choice(len(words), size=n, p=p / p.sum())
    poss = rng.random(n) < possessive_p
    poss_ids = [vocab.index["'"], vocab.index["s"]] if possessive_p > 0 else []

    has_trail = rng.random(n) < P_TRAIL
    trail_kind = rng.choice(len(_TRAIL), size=n, p=_TRAIL_P)
    has_lead = rng.random(n) < P_LEAD
    lead_kind = rng.random(n) < 0.5  # True: quote, False: bracket
    close_lead = rng.random(n) < 0.5
    inject = rng.random(n) < P_UNK
    inject_mode = rng.integers(0, 3, size=n)  # 0 replace, 1 prepend, 2 append
    inject_pos = rng.random(n)

    pid = vocab.index
    rows: list[list[int]] = []
    for i in range(n):
        ids = list(base[idx[i]])
        if poss[i] and "'" not in words[idx[i]]:
            ids += poss_ids
        lead: list[int] = []
        trail: list[int] = []
        if has_lead[i]:
            if lead_kind[i]:
                lead = [pid['"']]
                if close_lead[i]:
                    trail = [pid['"']]
            else:
                lead = [pid["("]]
                if close_lead[i]:
                    trail = [pid[")"]]
        if has_trail[i] and not trail:
            trail = [pid[c] for c in _TRAIL[trail_kind[i]]]
        if inject[i]:
            m = inject_mode[i]
            if m == 0 and ids:
                ids[int(inject_pos[i] * len(ids))] = UNK
            elif m == 1:
                ids.insert(0, UNK)
            else:
                ids.append(UNK)
        rows.append([BOS] + lead + ids + trail + [EOS])

    width = max(len(r) for r in rows)
    out = np.full((n, width), PAD, dtype=np.uint8)
    lens = np.empty(n, dtype=np.int32)
    for i, r in enumerate(rows):
        out[i, : len(r)] = r
        lens[i] = len(r)
    return out, lens
