#!/usr/bin/env python3
"""detail.py ORIGINAL:LARGE:OUT:KIND ...: gives enlarged pictures the fine grain back that the upscaling model has smoothed away.

Runs with a Python that has torch. Three steps, all of them going round at the borders:
- edges get as frayed below the size of an original pixel as they are above it,
- what the original shows and the enlarged picture lost, comes back,
- noise continues the original's grain in the two octaves that are new, as strong as the original is grainy there.
"""
import os, sys
import numpy as np
import torch
from PIL import Image

Image.MAX_IMAGE_PIXELS = None
# How much of the difference to the original comes back, how strong the new grain is, how frayed edges are (in original pixels).
AMOUNTS = {'color': (0.6, 0.55, 0.30), 'mask': (0.9, 0.55, 0.35), 'normal': (0.9, 0.5, 0.0)}
F = torch.nn.functional


def noise(h, w, frequency, seed):
    """Tiling noise around a frequency (in cycles per pixel), with a spread of 1."""
    white = torch.randn(h, w, generator=torch.Generator().manual_seed(seed)).cuda()
    fy, fx = torch.fft.fftfreq(h).cuda()[:, None], torch.fft.rfftfreq(w).cuda()[None]
    octaves = torch.log2(torch.sqrt(fx * fx + fy * fy).clamp(min=1e-6) / frequency)
    n = torch.fft.irfft2(torch.fft.rfft2(white) * torch.exp(-(octaves / 0.5) ** 2), s=(h, w))
    return n / n.std()


def blur(x, sigma):
    n = int(sigma * 3 + 1)
    r = torch.arange(-n, n + 1).cuda()
    k = torch.exp(-(r / sigma) ** 2 / 2)
    k = (k / k.sum()).view(1, 1, 1, -1).repeat(x.shape[1], 1, 1, 1)
    x = F.conv2d(F.pad(x, (n, n, 0, 0), mode='circular'), k, groups=x.shape[1])
    return F.conv2d(F.pad(x, (0, 0, n, n), mode='circular'), k.transpose(2, 3), groups=x.shape[1])


def up(x, s, mode):
    x = F.interpolate(F.pad(x, (4, 4, 4, 4), mode='circular'), scale_factor=s, mode=mode)
    return x[:, :, 4 * s:-4 * s, 4 * s:-4 * s]


def fray(x, s, amount):
    """Moves every pixel a little, as much as fine noise says."""
    h, w = x.shape[2:]
    move = [sum(noise(h, w, f / s, seed + i) * amount * s * a for i, (f, a) in enumerate(((0.5, 1.0), (1.0, 0.6)))) for seed in (11, 23)]
    y, z = torch.meshgrid(torch.arange(h).cuda().float(), torch.arange(w).cuda().float(), indexing='ij')
    pad = 16
    grid = torch.stack([(z + move[0] + pad + 0.5) / (w + 2 * pad) * 2 - 1, (y + move[1] + pad + 0.5) / (h + 2 * pad) * 2 - 1], -1)
    return F.grid_sample(F.pad(x, (pad,) * 4, mode='circular'), grid[None], mode='bilinear', align_corners=False)


def bumps(a, b, s, back, grain):
    """The same for the slopes in a bump map; the new grain is the slope of a noisy surface."""
    a, b = a[:, :2] * 2 - 1, b[:, :2] * 2 - 1
    b = b + up(a - F.avg_pool2d(b, s), s, 'bicubic') * back
    h, w = b.shape[2:]
    spread = blur(((a - blur(a, 0.8)) ** 2).mean(1, keepdim=True), 3).clamp(min=0).sqrt()
    surface = noise(h, w, 0.5 / s * 1.41, 5) * 1.0 + noise(h, w, 0.5 / s * 2.83, 7) * 0.3
    slope = torch.stack([surface - surface.roll(1, 1), surface - surface.roll(1, 0)])[None]
    b = b + up(spread, s, 'bilinear') * slope / slope.std() * grain
    b = b / (b.norm(dim=1, keepdim=True) / 0.98).clamp(min=1)
    return torch.cat([b, (1 - (b ** 2).sum(1, keepdim=True)).clamp(min=0).sqrt()], 1) * 0.5 + 0.5


def main():
    for job in sys.argv[1:]:
        original, large, target, kind = job.split(':')
        read = lambda f: torch.from_numpy(np.atleast_3d(np.asarray(Image.open(f))).astype(np.float32) / 255).permute(2, 0, 1)[None].cuda()
        a, b = read(original), read(large)
        a = a[:, :b.shape[1]]
        s = b.shape[2] // a.shape[2]
        back, grain, frayed = AMOUNTS[kind]
        if s > 1 and kind == 'normal':
            b = bumps(a, b, s, back, grain)
        elif s > 1:
            h, w = b.shape[2:]
            b = fray(b, s, frayed)
            b = b + up(a - F.avg_pool2d(b, s), s, 'bicubic') * back
            fine = a - blur(a, 0.8)
            octaves = noise(h, w, 0.5 / s * 1.41, 5) * 0.62 + noise(h, w, 0.5 / s * 2.83, 7) * 0.38
            if kind == 'color':
                weights = torch.tensor([0.3, 0.59, 0.11]).cuda().view(1, 3, 1, 1)
                spread = blur((fine[:, :3] * weights).sum(1, keepdim=True) ** 2, 3).clamp(min=0).sqrt()
                bright = (b[:, :3] * weights).sum(1, keepdim=True).clamp(min=0.08)
                b[:, :3] *= 1 + up(spread, s, 'bilinear') * octaves * grain / bright
                if b.shape[1] > 3:
                    b[:, 3:] += up(blur(fine[:, 3:] ** 2, 3).clamp(min=0).sqrt(), s, 'bilinear') * octaves * grain
            else:
                b = b + up(blur(fine ** 2, 3).clamp(min=0).sqrt(), s, 'bilinear') * octaves * grain
        out = (b[0].permute(1, 2, 0).clamp(0, 1) * 255 + 0.5).byte().cpu().numpy()
        out = Image.fromarray(out[..., 0] if out.shape[2] == 1 else out)
        out.save(target + '.part.png', compress_level=1)
        os.replace(target + '.part.png', target)
        print(os.path.basename(target), s, flush=True)


if __name__ == '__main__':
    main()
