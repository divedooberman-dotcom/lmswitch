"""A tiny causal character-level transformer in the LlamaForCausalLM style.

Pre-norm decoder blocks with RMSNorm, rotary position embedding (HF "rotate_half" pairing:
dimension i is rotated together with dimension i + head_dim/2), grouped-query attention,
SwiGLU MLP, no biases, input embedding tied to the output head.

Written out by hand instead of importing `transformers` so that every operation the Rust
engine must reproduce (daemon/src/model.rs) is visible in ~60 lines.
"""
from __future__ import annotations

from dataclasses import asdict, dataclass

import torch
import torch.nn as nn
import torch.nn.functional as F


@dataclass
class Config:
    vocab_size: int
    hidden: int = 24
    layers: int = 5
    heads: int = 3
    kv_heads: int = 3
    head_dim: int = 8
    inter: int = 48
    rope_theta: float = 10000.0
    rms_eps: float = 1e-5
    max_len: int = 48

    def to_dict(self) -> dict:
        return asdict(self)

    def n_params(self) -> int:
        q = self.heads * self.head_dim
        kv = self.kv_heads * self.head_dim
        per_layer = (q * self.hidden + 2 * kv * self.hidden + self.hidden * q
                     + 3 * self.hidden * self.inter + 2 * self.hidden)
        return self.vocab_size * self.hidden + self.layers * per_layer + self.hidden


class RMSNorm(nn.Module):
    def __init__(self, dim: int, eps: float):
        super().__init__()
        self.weight = nn.Parameter(torch.ones(dim))
        self.eps = eps

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        var = x.pow(2).mean(-1, keepdim=True)
        return x * torch.rsqrt(var + self.eps) * self.weight


def rope_tables(positions: int, head_dim: int, theta: float, device=None):
    inv_freq = 1.0 / (theta ** (torch.arange(0, head_dim, 2, dtype=torch.float32, device=device) / head_dim))
    freqs = torch.outer(torch.arange(positions, dtype=torch.float32, device=device), inv_freq)
    emb = torch.cat([freqs, freqs], dim=-1)  # [T, head_dim]
    return emb.cos(), emb.sin()


def rotate_half(x: torch.Tensor) -> torch.Tensor:
    h = x.shape[-1] // 2
    return torch.cat([-x[..., h:], x[..., :h]], dim=-1)


class Block(nn.Module):
    def __init__(self, c: Config):
        super().__init__()
        self.c = c
        q, kv = c.heads * c.head_dim, c.kv_heads * c.head_dim
        self.input_layernorm = RMSNorm(c.hidden, c.rms_eps)
        self.q_proj = nn.Linear(c.hidden, q, bias=False)
        self.k_proj = nn.Linear(c.hidden, kv, bias=False)
        self.v_proj = nn.Linear(c.hidden, kv, bias=False)
        self.o_proj = nn.Linear(q, c.hidden, bias=False)
        self.post_attention_layernorm = RMSNorm(c.hidden, c.rms_eps)
        self.gate_proj = nn.Linear(c.hidden, c.inter, bias=False)
        self.up_proj = nn.Linear(c.hidden, c.inter, bias=False)
        self.down_proj = nn.Linear(c.inter, c.hidden, bias=False)

    def forward(self, x, cos, sin):
        c = self.c
        B, T, _ = x.shape
        h = self.input_layernorm(x)
        q = self.q_proj(h).view(B, T, c.heads, c.head_dim).transpose(1, 2)
        k = self.k_proj(h).view(B, T, c.kv_heads, c.head_dim).transpose(1, 2)
        v = self.v_proj(h).view(B, T, c.kv_heads, c.head_dim).transpose(1, 2)
        cos_, sin_ = cos[:T][None, None], sin[:T][None, None]
        q = q * cos_ + rotate_half(q) * sin_
        k = k * cos_ + rotate_half(k) * sin_
        rep = c.heads // c.kv_heads  # kv head j serves query heads j*rep .. j*rep+rep-1
        if rep > 1:
            k = k.repeat_interleave(rep, dim=1)
            v = v.repeat_interleave(rep, dim=1)
        a = F.scaled_dot_product_attention(q, k, v, is_causal=True)  # scale 1/sqrt(head_dim)
        x = x + self.o_proj(a.transpose(1, 2).reshape(B, T, c.heads * c.head_dim))
        h = self.post_attention_layernorm(x)
        return x + self.down_proj(F.silu(self.gate_proj(h)) * self.up_proj(h))


class TinyLlama(nn.Module):
    def __init__(self, c: Config):
        super().__init__()
        assert c.heads % c.kv_heads == 0 and c.head_dim % 2 == 0
        self.c = c
        self.embed_tokens = nn.Embedding(c.vocab_size, c.hidden)
        self.layers = nn.ModuleList(Block(c) for _ in range(c.layers))
        self.norm = RMSNorm(c.hidden, c.rms_eps)
        nn.init.normal_(self.embed_tokens.weight, std=0.3)
        cos, sin = rope_tables(c.max_len + 4, c.head_dim, c.rope_theta)
        self.register_buffer("cos", cos, persistent=False)
        self.register_buffer("sin", sin, persistent=False)

    def forward(self, ids: torch.Tensor) -> torch.Tensor:
        """ids [B, T] -> logits [B, T, V]; the head is the (tied) embedding matrix."""
        x = self.embed_tokens(ids)
        for layer in self.layers:
            x = layer(x, self.cos, self.sin)
        return self.norm(x) @ self.embed_tokens.weight.t()


def sequence_logprobs(model: TinyLlama, ids: torch.Tensor, pad: int = 0):
    """Teacher-forced log-probs of ids[:, 1:] given the prefix. Returns (lp [B,T-1], mask)."""
    logits = model(ids[:, :-1])
    lp = torch.log_softmax(logits.float(), dim=-1)
    tgt = ids[:, 1:]
    got = lp.gather(-1, tgt.unsqueeze(-1)).squeeze(-1)
    mask = tgt != pad
    return got * mask, mask


def token_score(model: TinyLlama, ids: torch.Tensor, pad: int = 0) -> tuple[torch.Tensor, torch.Tensor]:
    """(sum of log-probs, number of scored targets) per row.  Targets are the characters AND
    the closing <eos>, so the per-token score is  sum / (n_chars + 1)."""
    lp, mask = sequence_logprobs(model, ids, pad)
    return lp.sum(-1), mask.sum(-1)


@torch.no_grad()
def smoke_param_count(c: Config) -> int:
    return sum(p.numel() for p in TinyLlama(c).parameters())


if __name__ == "__main__":
    c = Config(vocab_size=41)
    print(c, "params:", c.n_params(), "actual:", smoke_param_count(c), "approx bytes:", c.n_params())
    m = TinyLlama(c)
    ids = torch.randint(1, 41, (2, 7))
    print(token_score(m, ids))
