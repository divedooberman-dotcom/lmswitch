"""int8 quantisation and the packed `.bin` model format (read by daemon/src/model.rs).

Layout, little-endian, no padding:

    "LMSW"                   magic
    u16 version = 1
    u16 flags                bit0 = fold_yo (ё is folded to е before lookup)
    [4] lang                 "en\0\0" / "ru\0\0"
    u16 x8                   vocab_size, hidden, layers, heads, kv_heads, head_dim, inter, max_len
    f32 x3                   rope_theta, rms_eps, ll_offset
    u16 x4                   pad, bos, eos, unk ids
    vocab: V x (u8 nbytes, utf-8 bytes)
    embed (tied head):       V x f16 scale, V*hidden x i8
    per layer:               attn_norm f32[hidden]
                             wq, wk, wv, wo      (each: rows x f16 scale, rows*cols x i8)
                             mlp_norm  f32[hidden]
                             w_gate, w_up, w_down
    final_norm f32[hidden]
    u32                      FNV-1a checksum of every preceding byte

A quantised matrix is stored row-major as [out_features, in_features]; row r has one f16
scale s_r and dequantises to  s_r * q[r, :].  Norm vectors stay f32.
Activations are f32 at run time ("weight-only int8"): the daemon accumulates
`q[r, j] as f32 * x[j]` and multiplies by the row scale once per output.
"""
from __future__ import annotations

import struct
from dataclasses import dataclass

import numpy as np
import torch

from model import Config, TinyLlama
from vocab import BOS, EOS, PAD, UNK, Vocab

MAGIC = b"LMSW"
VERSION = 1
FLAG_FOLD_YO = 1


def fnv1a32(data: bytes) -> int:
    h = 0x811C9DC5
    for b in data:
        h = ((h ^ b) * 0x01000193) & 0xFFFFFFFF
    return h


def quantise_rows(w: np.ndarray, search: bool = True) -> tuple[np.ndarray, np.ndarray]:
    """Symmetric per-row int8. The scale is stored as f16, so the search evaluates the *rounded*
    scale; returns (q int8 [R,C], dequantised-scale f32 [R]) with scale already f16-rounded."""
    w = w.astype(np.float32)
    absmax = np.abs(w).max(axis=1)
    ratios = np.linspace(0.55, 1.0, 46) if search else np.array([1.0])
    best_err = np.full(w.shape[0], np.inf)
    best_scale = np.ones(w.shape[0], dtype=np.float32)
    for r in ratios:
        scale = (absmax * r / 127.0).astype(np.float16).astype(np.float32)
        scale[scale == 0] = 1.0
        q = np.clip(np.rint(w / scale[:, None]), -127, 127)
        err = ((q * scale[:, None] - w) ** 2).sum(axis=1)
        better = err < best_err
        best_err = np.where(better, err, best_err)
        best_scale = np.where(better, scale, best_scale)
    q = np.clip(np.rint(w / best_scale[:, None]), -127, 127).astype(np.int8)
    return q, best_scale.astype(np.float32)


def dequantise(q: np.ndarray, scale: np.ndarray) -> np.ndarray:
    return (q.astype(np.float32) * scale[:, None]).astype(np.float32)


def _matrix_names(c: Config) -> list[str]:
    names = ["embed_tokens.weight"]
    for i in range(c.layers):
        p = f"layers.{i}."
        names += [p + "q_proj.weight", p + "k_proj.weight", p + "v_proj.weight", p + "o_proj.weight",
                  p + "gate_proj.weight", p + "up_proj.weight", p + "down_proj.weight"]
    return names


def pack(model: TinyLlama, vocab: Vocab, ll_offset: float = 0.0) -> bytes:
    """Quantise a trained model and serialise it."""
    c = model.c
    sd = {k: v.detach().cpu().numpy().astype(np.float32) for k, v in model.state_dict().items()}
    out = bytearray()
    out += MAGIC
    out += struct.pack("<HH", VERSION, FLAG_FOLD_YO if vocab.fold_yo else 0)
    out += vocab.lang.encode("ascii").ljust(4, b"\0")
    out += struct.pack("<8H", c.vocab_size, c.hidden, c.layers, c.heads, c.kv_heads, c.head_dim, c.inter, c.max_len)
    out += struct.pack("<3f", c.rope_theta, c.rms_eps, ll_offset)
    out += struct.pack("<4H", PAD, BOS, EOS, UNK)
    for tok in vocab.tokens:
        b = tok.encode("utf-8")
        out += struct.pack("<B", len(b)) + b

    def put_matrix(name: str) -> None:
        q, s = quantise_rows(sd[name])
        out.extend(s.astype("<f2").tobytes())
        out.extend(q.tobytes())

    def put_norm(name: str) -> None:
        out.extend(sd[name].astype("<f4").tobytes())

    put_matrix("embed_tokens.weight")
    for i in range(c.layers):
        p = f"layers.{i}."
        put_norm(p + "input_layernorm.weight")
        for n in ("q_proj", "k_proj", "v_proj", "o_proj"):
            put_matrix(p + n + ".weight")
        put_norm(p + "post_attention_layernorm.weight")
        for n in ("gate_proj", "up_proj", "down_proj"):
            put_matrix(p + n + ".weight")
    put_norm("norm.weight")
    out += struct.pack("<I", fnv1a32(bytes(out)))
    return bytes(out)


@dataclass
class Packed:
    config: Config
    vocab: Vocab
    ll_offset: float
    state: dict[str, np.ndarray]  # dequantised f32 tensors, HF-style names


def unpack(data: bytes) -> Packed:
    """Parse a `.bin` into dequantised f32 tensors (exactly what the Rust engine computes with)."""
    if fnv1a32(data[:-4]) != struct.unpack("<I", data[-4:])[0]:
        raise ValueError("checksum mismatch")
    if data[:4] != MAGIC:
        raise ValueError("bad magic")
    pos = 4
    version, flags = struct.unpack_from("<HH", data, pos)
    pos += 4
    if version != VERSION:
        raise ValueError(f"unsupported version {version}")
    lang = data[pos:pos + 4].rstrip(b"\0").decode("ascii")
    pos += 4
    V, H, L, nh, nkv, hd, inter, max_len = struct.unpack_from("<8H", data, pos)
    pos += 16
    theta, eps, offset = struct.unpack_from("<3f", data, pos)
    pos += 12
    pos += 8  # special ids (fixed: 0..3)
    tokens = []
    for _ in range(V):
        n = data[pos]
        tokens.append(data[pos + 1:pos + 1 + n].decode("utf-8"))
        pos += 1 + n
    cfg = Config(vocab_size=V, hidden=H, layers=L, heads=nh, kv_heads=nkv, head_dim=hd,
                 inter=inter, rope_theta=theta, rms_eps=eps, max_len=max_len)
    vocab = Vocab.from_tokens(lang, tokens, bool(flags & FLAG_FOLD_YO))

    state: dict[str, np.ndarray] = {}

    def get_matrix(name: str, rows: int, cols: int) -> None:
        nonlocal pos
        s = np.frombuffer(data, dtype="<f2", count=rows, offset=pos).astype(np.float32)
        pos += rows * 2
        q = np.frombuffer(data, dtype=np.int8, count=rows * cols, offset=pos).reshape(rows, cols)
        pos += rows * cols
        state[name] = dequantise(q, s)

    def get_norm(name: str) -> None:
        nonlocal pos
        state[name] = np.frombuffer(data, dtype="<f4", count=H, offset=pos).astype(np.float32)
        pos += H * 4

    q_rows, kv_rows = nh * hd, nkv * hd
    get_matrix("embed_tokens.weight", V, H)
    for i in range(L):
        p = f"layers.{i}."
        get_norm(p + "input_layernorm.weight")
        get_matrix(p + "q_proj.weight", q_rows, H)
        get_matrix(p + "k_proj.weight", kv_rows, H)
        get_matrix(p + "v_proj.weight", kv_rows, H)
        get_matrix(p + "o_proj.weight", H, q_rows)
        get_norm(p + "post_attention_layernorm.weight")
        get_matrix(p + "gate_proj.weight", inter, H)
        get_matrix(p + "up_proj.weight", inter, H)
        get_matrix(p + "down_proj.weight", H, inter)
    get_norm("norm.weight")
    if pos != len(data) - 4:
        raise ValueError(f"trailing/missing bytes: parsed {pos}, expected {len(data) - 4}")
    return Packed(cfg, vocab, offset, state)


def to_torch(packed: Packed) -> TinyLlama:
    """A float32 TinyLlama carrying the *dequantised* int8 weights (the parity reference)."""
    m = TinyLlama(packed.config)
    sd = {k: torch.from_numpy(v.copy()) for k, v in packed.state.items()}
    missing, unexpected = m.load_state_dict(sd, strict=False)
    if unexpected or any(not k.startswith(("cos", "sin")) for k in missing):
        raise ValueError(f"state mismatch: missing={missing} unexpected={unexpected}")
    return m.eval()


def load_bin(path) -> tuple[TinyLlama, Vocab, float]:
    with open(path, "rb") as fh:
        packed = unpack(fh.read())
    return to_torch(packed), packed.vocab, packed.ll_offset


LL_OFFSET_POS = 4 + 4 + 4 + 16 + 8  # magic, version+flags, lang, 8 x u16, rope_theta + rms_eps


def set_ll_offset(blob: bytes, value: float) -> bytes:
    """Patch the calibration constant in an existing .bin and refresh its checksum."""
    body = bytearray(blob[:-4])
    body[LL_OFFSET_POS:LL_OFFSET_POS + 4] = struct.pack("<f", value)
    return bytes(body) + struct.pack("<I", fnv1a32(bytes(body)))


if __name__ == "__main__":
    import sys
    if len(sys.argv) >= 3 and sys.argv[1] == "zero-offsets":
        for p in sys.argv[2:]:
            with open(p, "rb") as fh:
                patched = set_ll_offset(fh.read(), 0.0)
            with open(p, "wb") as fh:
                fh.write(patched)
            print("zeroed ll_offset in", p)
    else:
        print("usage: python quant.py zero-offsets <file.bin> [...]")
