"""Character vocabularies and text normalisation, shared by training, export and scoring.

The same rules are re-implemented in daemon/src/model.rs (`Model::encode`); the parity
test feeds both sides identical strings, including upper case, `ё` and out-of-vocab symbols.
"""
from __future__ import annotations

PAD, BOS, EOS, UNK = 0, 1, 2, 3
SPECIALS = ["<pad>", "<bos>", "<eos>", "<unk>"]

# Punctuation that can be glued to a typed token. Everything not listed becomes <unk>.
PUNCT = list("-,.?!:;\"()")

_EN_LETTERS = [chr(c) for c in range(ord("a"), ord("z") + 1)]
_RU_LETTERS = [chr(c) for c in range(ord("а"), ord("я") + 1)]  # 32 letters, no ё


def chars_for(lang: str, fold_yo: bool = True) -> list[str]:
    if lang == "en":
        return _EN_LETTERS + ["'"] + PUNCT
    if lang == "ru":
        return _RU_LETTERS + ([] if fold_yo else ["ё"]) + PUNCT
    raise ValueError(lang)


class Vocab:
    def __init__(self, lang: str, fold_yo: bool = True):
        self.lang = lang
        self.fold_yo = fold_yo
        self.chars = chars_for(lang, fold_yo)
        self.tokens = SPECIALS + self.chars
        self.index = {c: i for i, c in enumerate(self.tokens)}

    def __len__(self) -> int:
        return len(self.tokens)

    @classmethod
    def from_tokens(cls, lang: str, tokens: list[str], fold_yo: bool) -> "Vocab":
        v = cls(lang, fold_yo)
        if v.tokens != tokens:
            v.tokens = list(tokens)
            v.chars = list(tokens[len(SPECIALS):])
            v.index = {c: i for i, c in enumerate(v.tokens)}
        return v

    def normalise(self, text: str) -> str:
        text = text.lower()
        if self.fold_yo:
            text = text.replace("ё", "е")
        return text

    def encode_chars(self, text: str) -> list[int]:
        """Character ids only (no BOS/EOS). Unknown characters -> UNK."""
        return [self.index.get(c, UNK) for c in self.normalise(text)]

    def encode(self, text: str, max_chars: int = 46) -> list[int]:
        """[BOS] chars... [EOS], truncated to max_chars characters."""
        return [BOS] + self.encode_chars(text)[:max_chars] + [EOS]
