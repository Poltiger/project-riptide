# Project Riptide

A fork of an open-source compatibility layer that runs one Xbox Series title natively on Windows, from files
**you** supply. Project Riptide is tuned for NVIDIA RTX cards of the 30 series and a mid-range PC: it puts
together the work of several forks of the same layer, and adds frame generation on cards older than RTX 40,
a mouse camera, a launcher and an in-game settings menu.

> **Bring your own copy. Nothing is shared here.** This repository contains no part of the title: no game
> files, code, shaders, textures, audio, screenshots or footage, and no links to any of them. Project Riptide only
> runs **your own, legally obtained copy**, from files on your own PC. It is not affiliated with or endorsed by
> the title's developer or publisher, Microsoft/Xbox, NVIDIA or AMD. See
> [What is and is not here](#what-is-and-is-not-here).

## What it is made of

The base is [VIctory-NVIDIA-RT](https://github.com/Kemerd/VIctory-NVIDIA-RT) merged with
[foxhound](https://github.com/readmet3xt-lab/foxhound) 0.8.2, plus fixes taken from
[cool_fox](https://github.com/DoubleGhosty/cool_fox). On top of that, Project Riptide adds:

- **NVIDIA frame generation on RTX 20 and 30 cards**, through the third-party
  [dlssg_for_sm86](https://github.com/sdli1995/dlssg_for_sm86) mod, which you download yourself
  (`RIPTIDE_DLSSG_PROXY`). Tested at 2x and 3x on an RTX 3080.
- **Its own frame generation** (`RIPTIDE_FRAMEGEN=2`, 3 or 4), on any card and without DLSS: frames are made
  between the title's from its own motion vectors. It can be changed in the F1 menu while playing.
- **Smaller textures** (`RIPTIDE_TEXTURE_DROP=1` or 2): the largest level of the bigger textures is left out,
  for cards with 10 GB or less.
- **A mouse camera** (`RIPTIDE_MOUSE_LOOK=1`): the mouse turns the camera, counting all its movement between
  two of the title's frames, so it follows the hand rather than a stick. Click in the window to take the
  mouse, Esc or F6 to let it go, `-` and `+` to change the sensitivity.
- **Light in interiors**: rooms lit by bounced light no longer stay nearly black (cool_fox's
  `VICTORY_AMBIENT_FLOOR`, set to 0.4 by the launcher).
- **A launcher** (`Project Riptide.exe`) and a **settings menu in the game** (F1) in a trainer-style look.
- The window closes the whole game with its X, and the window is called Project Riptide.

## What to expect

Measured on one PC: RTX 3080 10 GB, Ryzen 5 3600X, 32 GB of RAM, 1440p output, DLSS Performance.

- In the open world the title runs at about **6 to 12 frames a second** rendered; with frame generation 3x the
  screen shows about three times that. The processor is the limit: busy streets ask for 10,000 to 13,000 draws
  a frame, and each is translated on the CPU.
- Frame generation makes the picture smoother, not the game more responsive: input still follows the rendered
  rate.
- The first start translates the title's shaders (minutes) and every new scene makes its pipelines while you
  play, which stutters. `riptide warm` makes all the pipelines earlier runs asked for ahead (about 50 minutes
  on the PC above); after it, play is far smoother.
- Keep the title's files on an SSD: new areas load while you play.
- The layer uses 20 to 22 GB of RAM. 32 GB is the minimum that works.
- Known problems: dust particles drawn too bright, some shop shelves black, very shiny floors near windows.

## Quick start

You need Windows 11 (or Windows 10 with the D3D12 Agility SDK, see `scripts\get-d3d12.ps1`), a DirectX 12 card
with current drivers, 32 GB of RAM and your own copy of the title.

1. **Get it**: download the latest release's `riptide-windows-x64.zip` from this repository's Releases and
   unpack it anywhere. Or build it yourself: install Git, Rust (rustup) and the Visual Studio Build Tools with the
   C++ workload, then:

   ```powershell
   git clone <this repository>
   cd project-riptide
   cargo build --release -p victory
   .\scripts\build-launcher.ps1
   ```

   `riptide.exe` is in `target\release`, the launcher `Project Riptide.exe` in `target\launcher`. Put them in one folder.
   `.\scripts\build-launcher.ps1 -Package` builds both into a release folder and a zip.

2. **DLSS** (NVIDIA RTX): run `Get-NVIDIA-DLSS.cmd`, which downloads NVIDIA's Streamline files from NVIDIA's own
   GitHub. NVIDIA's licence does not let this repository carry them.
3. **Frame generation on RTX 20/30** (optional): download dlssg_for_sm86 yourself and unpack it into a
   `dlssg_sm86` folder beside the launcher (its `version.dll` and `dlssg_sm86.ini`).
4. **AMD FSR 3 frame generation** (optional): AMD's FidelityFX DLLs in a `fidelityfx` folder beside
   `riptide.exe`.
5. **The BCPack tables**: the texture decoder needs the BCPack format's constant tables, `bcpack-tables.bin`
   (about 78 KB), which Project Riptide does not ship (part of them has no public source). Put your own copy
   beside `riptide.exe`, or choose it when the launcher asks for it (once; it copies the file there).
6. Start `Project Riptide.exe`, choose the folder of your copy of the title, pick the settings and press Play.
   **Prepare shaders** translates the shaders and compiles every pipeline your earlier runs asked for, with
   progress, without starting the game: do it once after playing a while, and play stops far less.
   In the game, **F1** opens the settings menu (sections that open as pages; Esc goes back).

## Credits

A tree of other people's work with a little on top; the history is kept.

- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and its contributors: the loader, the runtime
  services, the Direct3D 12 back end and the shader recompiler.
- **[foxhound](https://github.com/readmet3xt-lab/foxhound)** by readmet3xt-lab: the launcher, AMD FSR 3 frame
  generation, much of the CPU work per frame, and the many forks its README names.
- **[VIctory-NVIDIA-RT](https://github.com/Kemerd/VIctory-NVIDIA-RT)** by Kemerd, and the VIctory-NVIDIA work it
  builds on (trustno1-coder and contributors): DLSS, Reflex, the NVIDIA tuning, the F1 menu.
- **[cool_fox](https://github.com/DoubleGhosty/cool_fox)** by DoubleGhosty and its contributors (NoLogicAlan and
  others): the light floor for interiors, the faster shader translation, the shaders with two computed address
  terms, and other fixes.
- **[fxceless/victory-fork](https://github.com/fxceless/victory-fork)** and the other forks credited in
  [docs/README-foxhound.md](docs/README-foxhound.md) and [docs/README-VIctory-NVIDIA-RT.md](docs/README-VIctory-NVIDIA-RT.md).
- **[dlssg_for_sm86](https://github.com/sdli1995/dlssg_for_sm86)** by sdli1995 is a separate project: it is not
  part of this repository, which only loads it from a folder you supply.
- NVIDIA Streamline, DLSS and Reflex are NVIDIA's; AMD FidelityFX is AMD's. They are loaded at run time from
  folders you supply.

## What is and is not here

- **No part of the title is in this repository or anything built from it**: no files, executable code, shaders,
  textures, audio, text, screenshots or footage, and no links to any of them. The few places in the executable
  the layer patches are found by their length and a BLAKE3 hash of the original bytes, never by a copy of them;
  shader identifiers in the code are hashes and short names that the layer looks for in your copy while it runs.
- Project Riptide is a compatibility layer. It reads the files of **your own copy, which you must own and be
  allowed to run**, translates its graphics commands and shaders on your PC while it runs, and keeps those
  translations in a cache folder on your PC. Nothing it makes from your copy is uploaded or shared. The game
  layer never goes online; the launcher only asks GitHub whether this repository has a newer release (turn off
  "Check for updates" to stop that), and sends nothing about you or your copy.
- It contains no game files, no keys, no decryption, and no tools or instructions to obtain, decrypt or extract a
  copy. Requests for game files, and posts that link to them, are removed. Do not ask, and do not share your own.
- Do not share the cache folder (translated shaders and pipelines): it is made from your copy and is yours alone.
- The BCPack format tables (`bcpack-tables.bin`), NVIDIA's Streamline/DLSS, AMD's FidelityFX and the
  dlssg_for_sm86 mod are not here either: each player gets
  them from their owners, under their owners' licences.
- Project Riptide is not affiliated with or endorsed by the title's developer or publisher, Microsoft/Xbox,
  NVIDIA or AMD. Names and trademarks belong to their owners.
- It is provided as is, without warranty of any kind (see [LICENSE](LICENSE)). Nothing here is legal advice.
  The rules for contributions are in [docs/asset-policy.md](docs/asset-policy.md).

## License

GPL-3.0-or-later, as the layer it is built on: see [LICENSE](LICENSE). Third-party notices are in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
