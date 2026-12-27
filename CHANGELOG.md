# Changelog

## 0.1.0

- Added: hardware ray tracing for the sun's shadows, reflections and ambient light, each with its own switch.
- Added: FSR upscaling in six steps from Native to Ultra Performance, with FSR 4.1 where the graphics card runs it and
  FSR 3.1 everywhere else.
- Added: FSR 3.1 frame generation, with a target for the frames per second next to its switch.
- Added: a **graphics +** page in the game's options menu with the presets `original`, `enhanced` and `ray traced`.
- Added: a texture pack with the game's world textures at four times the size, and bump maps for the surfaces that
  had none.
- Added: the mod asks the graphics card what it can do. What the card, its driver or Windows can't run is switched off
  and its page in the menu says so, and the game draws that part itself.
- Fixed: freezes of the game while a level loads and while new things come into view.
