nuts @VERSION@ - ray tracing, FSR and sharper textures for Venineth

Adds hardware ray tracing, FSR upscaling, FSR frame generation, sharper textures and missing bump maps to Venineth,
and removes freezes. Its settings are in the game's own options menu, under "graphics +".

It has only been tested on Linux with an AMD card (RX 6750 XT). Windows and cards by NVIDIA and Intel are untested.

NEEDS
- Venineth on Steam (build 6981994)
- Windows 10 or 11, or Linux with a recent Proton
- For ray tracing: a graphics card with ray tracing 1.1 (DirectX 12 Ultimate) and Windows 10 version 2004 or newer.
  Without one the mod leaves ray tracing out and everything else works.
- For the texture pack: about 3 GB of free video memory

INSTALL
1. In Steam, right-click Venineth, then Manage, Browse local files. That is the game's folder.
2. Copy the folder Game from this archive into it. It only adds files in Game\Binaries\Win64 and changes none of the
   game's:
     dxgi.dll, nuts.toml and three DLLs of AMD's FidelityFX SDK (amd_fidelityfx_*_dx12.dll)
3. For the sharper textures, do the same with the folder Game from nuts-textures-@VERSION@.zip. It adds
     Game\Content\Paks\Game-WindowsNoEditor_0_P.pak (1.3 GB)
4. On Linux only: in Steam open Venineth, Properties, General and enter these launch options, so that Proton loads
   the mod:
     WINEDLLOVERRIDES="dxgi=n,b" %command%
5. Start the game. The settings are under Options, graphics +.

If another mod's dxgi.dll is already there (ReShade for example), the two can't both be loaded under that name.

SETTINGS
The page "graphics +" has the presets original, enhanced and ray traced, and pages for FSR, ray tracing and the
picture. The page of something that your graphics card can't run says "does not run here" at the bottom. The choices
are kept in nuts.toml, which has more switches, each with an explanation.

nuts.log, next to nuts.toml, says what the mod found and what your graphics card can do. Add it when you report a
problem: https://github.com/TheElevatedOne/nuts/issues

UNINSTALL
Delete the files named above, and nuts.log. With the textures switched off in the menu the texture pack is named
Game-WindowsNoEditor_0_P.pak.off. On Linux clear the launch options too.

Description, all settings, limits and the source: https://github.com/TheElevatedOne/nuts
Licenses: nuts is under the GPL, version 3 or later (LICENSE.txt). The DLLs of AMD's FidelityFX SDK come with a license
of their own, in licenses, next to those of the Rust crates built into dxgi.dll.
Venineth belongs to its developers; this mod is not affiliated with them.
