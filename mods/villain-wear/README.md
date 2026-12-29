# Villain Wear

In-game wardrobe, character and outfit studio, for Windows and Linux. Made for title build 1.0.2.1.

## Switching it on (Linux)

Switch Villain Wear on or off on the **Mods** page. It loads from the mods folder (`title.mods`) and is skipped automatically on benchmark route runs.

## Zero-Setup Defaults

Villain Wear is **self-contained** — no external files are required to use it, and it makes no network connections:

- **Data folder & config:** Villain Wear keeps its files in the mods folder's `.pengvin/data/villain-wear/`, created on first load. A `villain-wear-render.txt` there overrides the render settings, which otherwise come from [`release-render.txt`](release-render.txt).
- **Native script host:** Uses the built-in 1.0.2.1 native table automatically (an optional `<data-folder>/profiles/natives.1.0.2.1.json` overrides it if present).
- **Catalogs & metadata:** Core wardrobe, model, people, story-cast, fur, tattoo-zone, animation, and pack-owner TSVs are embedded and used automatically. Placing any matching `.tsv` file in `<data-folder>/` overrides the built-in copy.

## Controls & Frame Generation

- **Open / close studio:** `F5` or `RB + D-Pad Left` on Linux (`F3` or `RB + D-Pad Left` on Windows).
- **Animation wheel:** On from the start. Hold `6` or `LB + D-Pad Up` while the studio is closed (set `anim_wheel = off` in `villain-wear-render.txt` to turn it off).
- **Changing keys:** Settings > Keys in the studio. On Linux, the studio, animation wheel, compare, camera, focus, save and wear keys are changed under **Pause > Settings > PengVIn > Mods**.
- **Windows keys:** The Windows build reads `studio_key` (default `F3`), `studio_pad` (`RB+Left`), `compare_key` (`C`, held), `section_cam_key` (`numpad*`), `focus_key` (`V`) and `save_key` (`backslash`; Shift + it wears) from `villain-wear-render.txt` beside the DLL. A key is a letter, digit, `F1`..`F24`, a name or a hex code; `off` turns `studio_key` or `studio_pad` off (not both). A bad value is logged and the default stays. The hint bar and the start line show the configured binding.
- **Frame generation:** Supported on FSR FG, Apex NR, XeFG, and DLSS-G (SDR and HDR10). The studio plane is composited after frame interpolation on both real and generated frames.

## Asset Pack (Strongly Recommended)

Everyone should download the companion **[villain-wear-assets](https://github.com/Villain-GH/villain-wear-assets)** pack (~327 MB). It provides four things that are not bundled in the core release:

- **Cross-body hair remeshes (`villain-wear-meshpatch`):** Fits male/NPC hairstyles onto Lucia and female hairstyles onto Jason cleanly along the scalp. Without this pack, opposite-gender hairstyles are hidden under **Fits my body** (turning **Fits my body** off lets you try them un-remeshed, which may clip or hover on the other skull).
- **Crossfit cross-body clothing remeshes (`villain-wear-crossfit`):** 3,325 opposite-body clothing items (1,615 female-to-male and 1,710 male-to-female across 240 remeshed drawables).
- **Card preview pictures (`villain-wear-captures-cutout`):** Thumbnail previews for every wardrobe card (without them, cards show text names only).
- **Style variants (`villain-wear-styles.tsv`):** Extra color and style variant chips on multi-style items.

**How to install:**
- **Windows:** Run `download-assets.bat` from the release zip, or place `villain-wear-captures-cutout`, `villain-wear-meshpatch`, `villain-wear-crossfit`, and `villain-wear-styles.tsv` inside a `villain-wear-assets` folder beside `villain-wear.dll` (or directly beside `villain-wear.dll`).
- **Linux (PengVIn):** Place `villain-wear-captures-cutout`, `villain-wear-meshpatch`, `villain-wear-crossfit`, and `villain-wear-styles.tsv` into `<mods>/.pengvin/data/villain-wear/` (or `<mods>/villain-wear-assets/`).

## Reporting Issues

Report bugs at [Villain-GH/Villain-Wear/issues](https://github.com/Villain-GH/Villain-Wear/issues) and attach `<mods>/.pengvin/logs/villain-wear.log` (Linux) or `villain-wear-diag.txt` from `diagnose.bat` (Windows).

## Attribution & License

By Villain ([Villain-GH](https://github.com/Villain-GH)). Licensed under GPL-3.0-or-later. See [`NOTICE.md`](NOTICE.md) and [`NOTICE-Z-ROX.md`](NOTICE-Z-ROX.md) for third-party credits.
