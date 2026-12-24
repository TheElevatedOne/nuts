#!/usr/bin/env python3
"""upscale.py MODEL IN:OUT:SIZE:KIND ...: enlarges tiling pictures four times with an upscaling model, then reduces them to SIZE.

Runs with the Python of an installation that has torch and spandrel. KIND is `color`, `mask` or `normal`, see textures.txt. Pictures
go round at the borders, so what tiles before tiles after."""
import os, sys, time
import numpy as np
import torch
import spandrel
from PIL import Image

TILE, EDGE = 192, 16


def enlarge(model, x):
    """x: 1 x 3 x H x W in 0..1 on the CPU; comes back four times as large."""
    _, _, h, w = x.shape
    x = torch.nn.functional.pad(x, (EDGE, EDGE, EDGE, EDGE), mode='circular')
    out = torch.zeros(1, 3, h * 4, w * 4)
    step = TILE - 2 * EDGE
    for y in range(0, h, step):
        for z in range(0, w, step):
            y0, z0 = min(y, max(0, h - step)), min(z, max(0, w - step))
            part = x[:, :, y0:y0 + TILE, z0:z0 + TILE].cuda()
            with torch.inference_mode(), torch.autocast('cuda', dtype=torch.bfloat16):
                big = model(part).float().cpu()
            e = EDGE * 4
            big = big[:, :, e:-e, e:-e]
            out[:, :, y0 * 4:y0 * 4 + big.shape[2], z0 * 4:z0 * 4 + big.shape[3]] = big
    return out


def soften(x, sigma):
    """Hides the 4 x 4 blocks of the texture compression, which the model would draw as little squares."""
    r = np.arange(-3, 4)
    k = torch.tensor(np.exp(-(r / sigma) ** 2 / 2), dtype=torch.float32)
    k = (k / k.sum()).view(1, 1, 1, 7).repeat(3, 1, 1, 1)
    x = torch.nn.functional.conv2d(torch.nn.functional.pad(x, (3, 3, 0, 0), mode='circular'), k, groups=3)
    return torch.nn.functional.conv2d(torch.nn.functional.pad(x, (0, 0, 3, 3), mode='circular'), k.transpose(2, 3), groups=3)


def grain(x, strength):
    """Fine noise that the model turns into a rough surface."""
    n = torch.randn(1, 1, *x.shape[2:], generator=torch.Generator().manual_seed(1)).repeat(1, 3, 1, 1)
    n = soften(n, 0.6)
    return x + n / n.std() * strength / 255


def main():
    model = spandrel.ModelLoader().load_from_file(sys.argv[1]).cuda().eval()
    for job in sys.argv[2:]:
        source, target, size, kind = job.split(':')
        size, start = int(size), time.time()
        full = Image.open(source)
        alpha = np.asarray(full.getchannel('A')) if full.mode == 'RGBA' else None
        picture = np.asarray(full.convert('RGB')).astype(np.float32) / 255
        if kind == 'normal':
            xy = picture[..., :2] * 2 - 1
            z = np.sqrt(np.clip(1 - (xy ** 2).sum(2), 0, 1))
            picture = np.dstack([picture[..., 0], picture[..., 1], z * 0.5 + 0.5])
        x = torch.from_numpy(picture.copy()).permute(2, 0, 1)[None]
        large = max(x.shape[2:]) >= size // 2
        y = x if kind == 'normal' else soften(x, 0.7 if large else 1.0)
        big = enlarge(model, grain(y, 2.5 if large else 4) if kind == 'color' else y)
        if kind != 'normal':
            # The model may shift the overall colour a little: large areas keep the colour that they had.
            def soft(t, n):
                return torch.nn.functional.interpolate(torch.nn.functional.adaptive_avg_pool2d(t, n), t.shape[2:], mode='bilinear')
            n = max(8, min(x.shape[2:]) // 16)
            small = torch.nn.functional.interpolate(x, big.shape[2:], mode='bilinear')
            big = big + soft(small, n) - soft(big, n)
        else:
            v = big * 2 - 1
            v[:, 2].clamp_(min=0.05)
            big = v / v.norm(dim=1, keepdim=True)
        scale = max(big.shape[2:]) // size
        if scale > 1:
            big = torch.nn.functional.avg_pool2d(big, scale)
        if kind == 'normal':
            big = big / big.norm(dim=1, keepdim=True) * 0.5 + 0.5
        out = (big[0].permute(1, 2, 0).clamp(0, 1).numpy() * 255 + 0.5).astype(np.uint8)
        out = Image.fromarray(out)
        if alpha is not None and alpha.min() < 255:
            # Three copies side by side, so that the borders fit together here as well.
            h, w = alpha.shape
            wide = Image.fromarray(np.pad(alpha, ((8, 8), (8, 8)), mode='wrap'))
            f = out.width / w
            out.putalpha(wide.resize((round((w + 16) * f), round((h + 16) * f)), Image.LANCZOS).crop((round(8 * f), round(8 * f), round((w + 8) * f), round((h + 8) * f))))
        out.save(target + '.part.png', compress_level=1)
        os.replace(target + '.part.png', target)
        print(f'{os.path.basename(target)}: {picture.shape[1]} -> {out.width}, {time.time() - start:.0f} s', flush=True)


main()
