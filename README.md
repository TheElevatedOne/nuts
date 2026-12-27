# nuts

![Static Badge](https://img.shields.io/badge/CLAUDE-VIBECODED?style=for-the-badge&logo=claude&label=VIBECODED&labelColor=%23333333&color=%23de7356)

<p align="center"><img src="icon.png" alt="Two scratched steel balls in the outline of a sack" width="128"></p>

A mod for [Venineth](https://store.steampowered.com/app/976500/) that adds hardware ray tracing, FSR upscaling, FSR
frame generation, sharper textures and missing bump maps, and removes freezes. Its settings are in the game's own
options menu.

> [!IMPORTANT]
> Made for Windows and for Linux with Proton, and for graphics cards of any maker. So far it has only run on one
> machine: Linux, GE-Proton11_11, RX 6750 XT, 1920x1080. **Windows and cards by NVIDIA and Intel are untested.**

![Levels 1, 3 and 6, the original on the left and nuts on the right](docs/before-after.jpg)

## Features

- **Ray tracing**: sun shadows, reflections and ambient light from rays against the level itself, so the ball also
  mirrors what isn't on the screen. The game ships without any ray tracing; the mod does it on a Direct3D 12 device
  next to the game's Direct3D 11 one.
- **FSR upscaling**: FSR 4.1 or 3.1 instead of the game's own anti-aliasing, in six steps from Native over Ultra
  Quality and Quality to Ultra Performance.
- **FSR frame generation**: a computed picture between every two that the game draws. At 144 Hz the game draws 72 and
  the monitor shows 144. **target fps** next to the switch sets the frames shown: it is the game's own "fps" option,
  the game draws half of it, and a change is saved at once, as with the tick button of the game's options. Off by
  default, because steering gets a bit slower.
- **Textures**: 73 textures enlarged, and bump maps for nearly 7000 objects that had an empty one. They are a second
  archive of 1.3 GB.
- **Any graphics card**: the mod asks the card what it can do and never who made it. What the card, its driver or
  Windows can't run is switched off, its page in the menu says so, and the game draws that part itself. FSR 4.1 only runs on
  some cards; on the others FSR 3.1 takes its place.
- **Freeze fixes**: shaders are created while a level loads, textures stay in video memory, and memory is requested
  without stopping the other threads.
- **"sharp" fix**: the game's own "sharp" switch works again after it was switched off once.

![The hub, level 10 and level 8 with the preset "enhanced" on the left and "ray traced" on the right](docs/rays.jpg)

### Speed

Flights through the hub and levels 0 to 10 at 1920x1080 with the highest settings and no frame limit:

| | Average fps | 1 % lows | Slowest frame |
|---|---|---|---|
| Everything in the mod off | 181 to 430 | 113 to 301 | 46 ms |
| Ray tracing, FSR Quality, textures and fixes | 157 to 252 | 139 to 217 | 8 ms |
| The same with FSR Ultra Quality | 143 to 228 | 127 to 189 | 8 ms |
| The same with FSR Native | 101 to 168 | 93 to 132 | 11 ms |

The flights with ray tracing were shorter. On longer ones a single frame of about 35 ms is left in level 5 and in the
hub.

## Requirements

- Venineth on Steam (build 6981994)
- Windows 10 or 11, or Linux with a recent Proton; tested with GE-Proton11_11
- For ray tracing: a graphics card with ray tracing 1.1 (DirectX 12 Ultimate), and Windows 10 version 2004 or newer.
  Without one, everything else works.
- For the texture pack: about 3 GB of free video memory

## Installation

There are two archives: `nuts-0.1.0.zip` with the mod and `nuts-textures-0.1.0.zip` with the texture pack. Both hold
a folder `Game` that goes into the game's folder. No release is published yet; [`make package`](#building) makes them.

1. In Steam, right-click **Venineth → Manage → Browse local files**. That is the game's folder.
2. Copy the folder `Game` from `nuts-0.1.0.zip` into it. It adds `dxgi.dll`, `nuts.toml` and three DLLs of AMD's
   FidelityFX SDK to `Game/Binaries/Win64` and changes none of the game's files.
3. For the textures, do the same with `nuts-textures-0.1.0.zip`. It adds
   `Game/Content/Paks/Game-WindowsNoEditor_0_P.pak`.
4. On Linux only: in Steam, open **Venineth → Properties → General** and enter these launch options, so that Proton
   loads the mod:

   ```text
   WINEDLLOVERRIDES="dxgi=n,b" %command%
   ```

5. Start the game and open **Options → graphics +**.

Another mod that is also loaded as `dxgi.dll`, such as ReShade, can't be there at the same time.

To uninstall, delete those files. On Linux, clear the launch options too.

## Building

You need `make`, Rust 1.85 or later with the `x86_64-pc-windows-gnu` target, and the mingw-w64 GCC.

1. Get the source and AMD's FSR libraries, which are not part of this repository:

   ```sh
   git clone https://github.com/TheElevatedOne/nuts.git
   cd nuts
   for name in loader upscaler framegeneration; do
     curl -fL --create-dirs -o ".tools/ffx/Kits/FidelityFX/signedbin/amd_fidelityfx_${name}_dx12.dll" \
       "https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/raw/v2.4.0/Kits/FidelityFX/signedbin/amd_fidelityfx_${name}_dx12.dll"
   done
   ```

2. Build and install:

   ```sh
   rustup target add x86_64-pc-windows-gnu
   make install
   ```

   If the game isn't in `~/.local/share/Steam`, add `GAME_DIR="/path/to/Venineth"`.

`make install` only adds files and changes none of the game's; `make uninstall` removes them again. `make package`
makes the two archives in `nexus/`. `make test` runs the tests that need no game.

The shaders in `shaders/bin` are in the repository, so a build needs no shader compiler. `tools/shaders.sh` compiles
them again, with [dxc](https://github.com/microsoft/DirectXShaderCompiler/releases) in `.tools/dxc` and
`vkd3d-compiler`. They are built for shader model 6.5, the newest that Windows 10 has.

### Textures

The texture pack is made from the game's own files and is not in this repository. To make it yourself you need Python
with NumPy and Pillow, and:

- [repak](https://github.com/trumank/repak/releases) for Linux, unpacked in `.tools/repak/`
- a Python environment with PyTorch, spandrel, NumPy and Pillow in `.tools/torch`, or its `python` in `NUTS_TORCH`
- the model [4x-UltraSharpV2](https://openmodeldb.info/models/4x-UltraSharpV2) as
  `.tools/4x-UltraSharpV2.safetensors`, or its path in `NUTS_UPSCALER`

```sh
mkdir -p work
python3 tools/materials.py
python3 tools/textures.py
python3 tools/cook.py
make install
```

The pack has 1.3 GB. The scripts set `HSA_OVERRIDE_GFX_VERSION=10.3.0`, which PyTorch needs on an RX 6000 card; for
another AMD card, change it in `tools/textures.py` and `tools/cook.py`.

## Settings

![The pages "graphics +" and "fsr" in the game's options](docs/menu.jpg)

Open the options and choose **graphics +**. Everything works at once, except the textures, which change at the next
start. The bottom line of a page says **does not run here** if your graphics card, its driver or your Windows
can't run that part; its switches stay off then, and `nuts.log` has the reason. <kbd>B</kbd> on a controller and <kbd>Esc</kbd> go one menu up: from a page to **graphics +**, then to the
game's options, then to the pause menu.

| Entry | What it has |
|---|---|
| **preset** | `original`: the picture of the game without the mod. `enhanced`: FSR at full resolution and the textures. `ray traced`: ray tracing, FSR Quality and the textures (default) |
| **fsr** | mode, version, sharpness, frame generation, target fps |
| **ray tracing** | shadows, reflections and ambient light, each with its own switch |
| **picture** | colour fringes, textures |

The mod saves them in `Venineth/Game/Binaries/Win64/nuts.toml`. That file has more, each with an explanation: a switch
for every fix, the width of the sun, how much the ball shines in the dark, and `[CVars]` for any console variable of
the engine.

## Known limits

- Plants, dead trees and the painted asteroids in the distance are pictures on flat shapes. Rays go through them, so
  they are missing in traced reflections.
- Particles and see-through surfaces are missing there too.

## Problems

[Open an issue](https://github.com/TheElevatedOne/nuts/issues) with your `nuts.log`, which is next to `nuts.toml`.

## License

[GPL-3.0-or-later](LICENSE). Venineth belongs to its developers; this mod is not affiliated with them.
