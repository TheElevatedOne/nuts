#!/usr/bin/env python3
"""encode.py IN.png:OUT.bin:FORMAT:KIND ...: a picture with all its smaller levels as block compressed data, largest level first.

FORMAT is PF_BC7 or PF_BC5; KIND is `srgb` (smaller levels are averaged as light), `linear` or `normal`. Needs torch."""
import os, sys, time
import numpy as np
import torch
from PIL import Image

DEVICE = 'cuda' if torch.cuda.is_available() else 'cpu'
WEIGHTS = torch.tensor([0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64], dtype=torch.float32, device=DEVICE)


def blocks(x):
    """H x W x C -> N x 16 x C; small levels repeat their last row and column."""
    h, w, c = x.shape
    x = torch.nn.functional.pad(x.permute(2, 0, 1)[None], (0, -w % 4, 0, -h % 4), mode='replicate')[0].permute(1, 2, 0)
    h, w, _ = x.shape
    return x.reshape(h // 4, 4, w // 4, 4, c).permute(0, 2, 1, 3, 4).reshape(-1, 16, c)


def palette(e0, e1):
    w = WEIGHTS.view(1, 16, 1)
    return torch.floor(((64 - w) * e0[:, None] + w * e1[:, None] + 32) / 64)


def try_line(x, m, e0, e1, best):
    """Rounds a line to what can be stored, in its four variants, and keeps for every block what is better than `best`."""
    for p0 in (0, 1):
        for p1 in (0, 1):
            q0 = torch.round((e0 - p0) / 2).clamp(0, 127)
            q1 = torch.round((e1 - p1) / 2).clamp(0, 127)
            v0, v1 = q0 * 2 + p0, q1 * 2 + p1
            d = v1 - v0
            t = ((x - v0[:, None]) * d[:, None] * m).sum(2) / ((d * d * m).sum(1, keepdim=True) + 1e-6)
            i = torch.round(t * 15).clamp(0, 15).long()
            y = torch.gather(palette(v0, v1), 1, i[..., None].expand(-1, -1, 4))
            error = (((x - y) ** 2) * m).sum((1, 2))
            better = error < best[0]
            best[0] = torch.where(better, error, best[0])
            best[1] = torch.where(better[:, None], q0, best[1])
            best[2] = torch.where(better[:, None], q1, best[2])
            best[3] = torch.where(better, torch.full_like(error, p0), best[3])
            best[4] = torch.where(better, torch.full_like(error, p1), best[4])
            best[5] = torch.where(better[:, None], i, best[5])
    return best


def bc7(x, alpha):
    """Mode 6 of BC7: one line through the colours of a block, 16 steps on it. x: N x 16 x 4, 0..255."""
    m = torch.tensor([1.0, 1.0, 1.0, 1.0 if alpha else 0.0], device=x.device)
    n = x.shape[0]
    mean = x.mean(1)
    d = (x - mean[:, None]) * m
    cov = torch.einsum('nki,nkj->nij', d, d)
    axis = (d.amax(1) - d.amin(1)) + 1e-3
    # The signs of the box' diagonal follow from how the channels go together.
    k = torch.argmax(axis, 1)
    axis = axis * torch.where(torch.gather(cov, 1, k[:, None, None].expand(-1, 1, 4))[:, 0] < 0, -1.0, 1.0)
    for _ in range(8):
        axis = torch.einsum('nij,nj->ni', cov, axis)
        axis = axis / (axis.norm(dim=1, keepdim=True) + 1e-9)
    t = (d * axis[:, None]).sum(2)
    e0 = (mean + axis * t.amin(1, keepdim=True)).clamp(0, 255)
    e1 = (mean + axis * t.amax(1, keepdim=True)).clamp(0, 255)
    if not alpha:
        e0[:, 3] = e1[:, 3] = 255
    zero = torch.zeros(n, device=x.device)
    best = [torch.full((n,), 1e30, device=x.device), e0, e1, zero, zero, torch.zeros(n, 16, dtype=torch.long, device=x.device)]
    best = try_line(x, m, e0, e1, best)
    for _ in range(2):
        # The best line for the steps that were chosen.
        w = WEIGHTS[best[5]] / 64
        a, b, c = ((1 - w) ** 2).sum(1), ((1 - w) * w).sum(1), (w ** 2).sum(1)
        r0, r1 = ((1 - w)[..., None] * x).sum(1), (w[..., None] * x).sum(1)
        det = a * c - b * b
        ok = det > 1e-3
        det = torch.where(ok, det, torch.ones_like(det))[:, None]
        f0 = torch.where(ok[:, None], (c[:, None] * r0 - b[:, None] * r1) / det, e0).clamp(0, 255)
        f1 = torch.where(ok[:, None], (a[:, None] * r1 - b[:, None] * r0) / det, e1).clamp(0, 255)
        if not alpha:
            f0[:, 3] = f1[:, 3] = 255
        best = try_line(x, m, f0, f1, best)
    error, q0, q1, p0, p1, i = best
    # The first texel's step must be below 8: otherwise the line goes the other way round.
    turn = i[:, 0] >= 8
    q0, q1 = torch.where(turn[:, None], q1, q0).long(), torch.where(turn[:, None], q0, q1).long()
    p0, p1 = torch.where(turn, p1, p0).long(), torch.where(turn, p0, p1).long()
    i = torch.where(turn[:, None], 15 - i, i)
    low = torch.full((n,), 64, dtype=torch.long, device=x.device)
    at = 7
    for c in range(4):
        low |= q0[:, c] << at
        low |= q1[:, c] << (at + 7)
        at += 14
    low |= p0 << 63
    high = p1 | (i[:, 0] << 1)
    for k in range(1, 16):
        high |= i[:, k] << (4 * k)
    return torch.stack([low, high], 1), error


def bc4(x):
    """One channel, N x 16, 0..255."""
    hi, lo = x.amax(1), x.amin(1)
    best = None
    for step in range(3):
        a, b = torch.round(hi).clamp(0, 255), torch.round(lo).clamp(0, 255)
        d = (a - b).clamp(min=1e-6)
        k = torch.round((a[:, None] - x) / d[:, None] * 7).clamp(0, 7)
        y = a[:, None] - k * (a - b)[:, None] / 7
        error = ((x - y) ** 2).sum(1)
        if best is None:
            best = [error, a, b, k]
        else:
            better = (error < best[0]) & (a > b)
            best = [torch.where(better if o.dim() == 1 else better[:, None], v, o) for v, o in zip((error, a, b, k), best)]
        w = best[3] / 7
        aa, bb, cc = ((1 - w) ** 2).sum(1), ((1 - w) * w).sum(1), (w ** 2).sum(1)
        r0, r1 = ((1 - w) * x).sum(1), (w * x).sum(1)
        det = aa * cc - bb * bb
        ok = det > 1e-3
        det = torch.where(ok, det, torch.ones_like(det))
        hi = torch.where(ok, (cc * r0 - bb * r1) / det, best[1])
        lo = torch.where(ok, (aa * r1 - bb * r0) / det, best[2])
    error, a, b, k = best
    k = torch.where((a > b)[:, None], k, torch.zeros_like(k)).long()
    code = torch.where(k == 0, 0, torch.where(k == 7, 1, k + 1))
    out = a.long() | (b.long() << 8)
    for n in range(16):
        out |= code[:, n] << (16 + 3 * n)
    return out, error


def compress(x, format, alpha):
    """x: H x W x C on the device, 0..255. Returns the bytes and the sum of the squared errors."""
    data, total = [], 0.0
    for part in blocks(x).split(1 << 17):
        if format == 'PF_BC7':
            code, error = bc7(part, alpha)
        else:
            (r, e0), (g, e1) = bc4(part[..., 0]), bc4(part[..., 1])
            code, error = torch.stack([r, g], 1), e0 + e1
        data.append(code.cpu().numpy().astype('<i8').tobytes())
        total += error.sum().item()
    return b''.join(data), total


def to_light(x):
    return torch.where(x <= 0.04045, x / 12.92, ((x + 0.055) / 1.055) ** 2.4)


def from_light(x):
    return torch.where(x <= 0.0031308, x * 12.92, 1.055 * x.clamp(min=1e-9) ** (1 / 2.4) - 0.055)


def half(x):
    h, w, _ = x.shape
    x = x.permute(2, 0, 1)[None]
    return torch.nn.functional.avg_pool2d(x, (2 if h > 1 else 1, 2 if w > 1 else 1))[0].permute(1, 2, 0)


def levels(picture, kind):
    x = torch.from_numpy(np.asarray(picture).astype(np.float32)).to(DEVICE) / 255
    if kind == 'normal':
        x = x[..., :3] * 2 - 1
    elif kind == 'srgb':
        x = torch.cat([to_light(x[..., :3]), x[..., 3:]], 2)
    while True:
        if kind == 'normal':
            v = x / x.norm(dim=2, keepdim=True).clamp(min=1e-6)
            yield (v * 0.5 + 0.5) * 255
        elif kind == 'srgb':
            yield torch.cat([from_light(x[..., :3]), x[..., 3:]], 2).clamp(0, 1) * 255
        else:
            yield x * 255
        if max(x.shape[:2]) == 1:
            return
        x = half(x)


def main():
    for job in sys.argv[1:]:
        source, target, format, kind = job.split(':')
        start = time.time()
        picture = Image.open(source)
        alpha = picture.mode == 'RGBA' and picture.getchannel('A').getextrema()[0] < 255
        picture = picture.convert('RGB' if kind == 'normal' else 'RGBA')
        out, first = [], None
        for x in levels(picture, kind):
            data, error = compress(x, format, alpha)
            out.append(data)
            if first is None:
                first = error / (x.shape[0] * x.shape[1] * (2 if format == 'PF_BC5' else 3))
        open(target + '.part', 'wb').write(b''.join(out))
        os.replace(target + '.part', target)
        print(f'{os.path.basename(target)}: {picture.width} x {picture.height}, {len(out)} levels, {10 * np.log10(255 ** 2 / max(first, 1e-6)):.1f} dB, {time.time() - start:.0f} s', flush=True)


if __name__ == '__main__':
    main()
