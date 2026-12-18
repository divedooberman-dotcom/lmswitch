"""QWERTY <-> ЙЦУКЕН physical-key table, loaded from ../keymap.tsv.

The daemon has the same data as a const table in daemon/src/keymap.rs; a Rust test fails
if the two diverge, so this file never has its own copy.
"""
from __future__ import annotations

from pathlib import Path

TSV = Path(__file__).resolve().parent.parent / "keymap.tsv"

# scancode -> {"en": (plain, shifted), "ru": (plain, shifted)}
KEYS: dict[int, dict[str, tuple[str, str]]] = {}
# char -> list of (scancode, shift) that produce it, per layout (first entry wins)
_REVERSE: dict[str, dict[str, tuple[int, bool]]] = {"en": {}, "ru": {}}


def _load() -> None:
    for line in TSV.read_text(encoding="utf-8").splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        cols = line.split("\t")
        if len(cols) != 5:
            raise ValueError(f"bad keymap.tsv line: {line!r}")
        scan = int(cols[0], 16)
        KEYS[scan] = {"en": (cols[1], cols[2]), "ru": (cols[3], cols[4])}
        for layout in ("en", "ru"):
            plain, shifted = KEYS[scan][layout]
            _REVERSE[layout].setdefault(plain, (scan, False))
            _REVERSE[layout].setdefault(shifted, (scan, True))


_load()


# Keys that are punctuation in EN but letters in RU (` [ ] ; ' , .) - same list as AMBIGUOUS_SCANS in Rust.
AMBIGUOUS = {0x29, 0x1A, 0x1B, 0x27, 0x28, 0x33, 0x34}


def key_class(scan: int, shift: bool) -> str:
    """letter | ambiguous | digit | hyphen | edge | symbol - mirror of `Stroke::class` in daemon/src/keymap.rs."""
    if scan in AMBIGUOUS:
        return "ambiguous"
    if KEYS[scan]["en"][0].isalpha() and KEYS[scan]["ru"][0].isalpha():
        return "letter"
    if 0x02 <= scan <= 0x0B and not shift:
        return "digit"
    if scan in (0x02, 0x03, 0x05, 0x07, 0x08, 0x0A, 0x0B):
        return "edge"
    if scan == 0x0C and not shift:
        return "hyphen"
    if scan == 0x35:
        return "edge"
    return "symbol"


def core_len(keys: list[tuple[int, bool]]) -> int:
    """Keystrokes left after trimming sentence punctuation / hyphens from both ends
    (`token::core_len` in the daemon: this is the length the margins and min_length use)."""
    cls = [key_class(s, sh) for s, sh in keys]
    edge = lambda c: c in ("edge", "hyphen")
    a = next((i for i, c in enumerate(cls) if not edge(c)), len(cls))
    b = next((i for i in range(len(cls) - 1, -1, -1) if not edge(cls[i])), a - 1) + 1
    return max(0, b - a)


def token_len(text: str, layout: str) -> int:
    keys = keys_for(text, layout)
    return core_len(keys) if keys is not None else 0


def other(layout: str) -> str:
    return "ru" if layout == "en" else "en"


def keys_for(text: str, layout: str) -> list[tuple[int, bool]] | None:
    """Physical (scancode, shift) presses that type `text` under `layout`; None if untypable."""
    out = []
    for ch in text:
        hit = _REVERSE[layout].get(ch)
        if hit is None:
            return None
        out.append(hit)
    return out


def render(keys: list[tuple[int, bool]], layout: str, caps: bool = False) -> str:
    """Text produced by `keys` under `layout` (Caps Lock flips letters of that layout only)."""
    out = []
    for scan, shift in keys:
        plain, shifted = KEYS[scan][layout]
        upper = shift ^ (caps and plain.isalpha())
        out.append(shifted if upper else plain)
    return "".join(out)


def retype(text: str, typed_as: str) -> str | None:
    """What appears on screen if you press the keys for `text` (a `typed_as` word) while the
    OTHER layout is active.  retype("привет", "ru") -> "ghbdtn"; retype("hello", "en") -> "руддщ"."""
    keys = keys_for(text, typed_as)
    if keys is None:
        return None
    return render(keys, other(typed_as))


if __name__ == "__main__":
    for word, lang in [("привет", "ru"), ("hello", "en"), ("docker", "en"), ("это", "ru")]:
        print(f"{word!r} typed as {lang}: other layout shows {retype(word, lang)!r}")
