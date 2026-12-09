# Ink Studio

A free and open source painting app for Windows. Illustration, comics, a bit of animation, and drawing with friends on the same canvas.

No subscription, no account, no AI features. It runs offline on your own machine.

[Website](https://praisesora.github.io/inkstudio/) · [Download](https://github.com/praisesora/inkstudio/releases/latest) · [Changelog](./CHANGELOG.md) · [Discord](https://discord.gg/37dYhgBePe) · [X](https://x.com/inkstudio_app) · [Report a bug](https://github.com/praisesora/inkstudio/issues)

![Ink Studio workspace](./docs/images/01-workspace.webp)

## Download

The current version is **2.1.0**. Get it from the [website](https://praisesora.github.io/inkstudio/) or [GitHub Releases](https://github.com/praisesora/inkstudio/releases/latest).

There's an installer (it updates itself) and a portable ZIP if you'd rather not install anything. Windows 10 or 11 is required.

If the canvas stays blank on startup, the app will offer to switch to Software Compatibility Mode. That usually happens with older GPUs or overlay tools like RivaTuner. If it still doesn't work, hit `Copy Diagnostics` and post it in an issue or on Discord.

## What's in it

**Brushes.** 50 built-in brushes, cleaned up in 2.0 so there are fewer near-duplicates. Brush Studio lets you tweak everything with a live scratchpad: pressure curves per brush, dual tips, ribbon brushes, tilt and twist. In the `Tip` tab you can pick a tip from the gallery, import a picture as a tip, or just box-select part of your canvas and turn it into one. Brushes save as `.inkb`, and Clip Studio `.sut` brushes import directly.

**Color that mixes like paint.** Blue and yellow give you green, not gray. This works in brushes, smudge, blur and gradients. Impasto adds actual relief to thick strokes. For picking colors there's a wheel, sliders, a 3D color sphere, color sets (`.cls` from Clip Studio works too), and a history of everything you've used. `Shift+Y` flips the canvas to grayscale to check values.

**Editing.** Selections, Liquify (current layer, selected layers or everything visible), Puppet Warp, Mesh and Cage transforms, retouch tools, vector layers, curves, levels, gradient maps and filters. Fill handles gaps in lineart and can paint whatever area you missed. Rotate and flip layers, merge visible into a new layer, crop to selection, and there's a canvas grid that never ends up in your exports.

**Comics.** Frame border folders, horizontal and vertical text, screentones, perspective rulers (1, 2 or 3 points) with brush snapping, symmetry ruler.

**3D Studio.** A separate panel for lighting and figure study. There are four built-in Asaro heads and bodies, or you can drop in your own `.glb`, `.gltf` or `.obj`. Up to 8 lights, PBR / ink / B&W shading, and the result goes straight onto a layer or into References. There's also a poseable mannequin and basic shapes for blocking out perspective.

**Animation.** Frame-by-frame timeline with onion skin. Drag cels around, stretch them to hold longer, split and duplicate them at the playhead, select several at once. Exports to GIF, APNG, WebM, MP4 or a PNG sequence.

**Time-lapse.** Records while you draw. You can preview it in the app before exporting, pick the capture area (just the artwork, your view, or the whole window) and add a watermark.

**Drawing together.** Start a room and send the code (`INK-XXXX-XXXXXX`) or an invite link. Everyone sees each other's strokes and cursors live, there's a chat, roles (host / editor / viewer), layer locking, and you can grab someone else's brush to try it out.

**Making it your own.** Several themes (Ink Noir, Graphite Atelier, Obsidian OLED, Studio Neutral 18%, Warm Paper Light, Daylight Crisp) with fine-tuning for brightness, contrast, warmth and accent color, plus saving your own. Workspace presets in the style of Photoshop, Clip Studio and others, panels you can undock or split, a left-handed mirror layout, and Focus Mode on `Tab`. Every shortcut can be remapped, including toggling individual panels, and there's a visual keyboard map. `Ctrl+F` searches all commands. Touchscreens and gestures are supported.

Languages: English, Japanese, Spanish.

## Screenshots

| Warm Paper Light | Clip Studio layout |
| :---: | :---: |
| ![Warm Paper Light theme](./docs/images/02-light-theme.webp) | ![Clip Studio layout](./docs/images/05-clip-studio.webp) |

| Focus Mode | Black and white manga page |
| :---: | :---: |
| ![Focus Mode](./docs/images/04-focus-mode.webp) | ![Manga page](./docs/images/08-manga-studio.webp) |

| Brush Studio | Drawing together |
| :---: | :---: |
| ![Brush Studio with an impasto oil brush](./docs/images/06-brush-studio.webp) | ![Collaborative room with two people](./docs/images/09-collab.webp) |

| Appearance Studio | 3D color sphere | 3D Studio |
| :---: | :---: | :---: |
| ![Appearance Studio](./docs/images/03-appearance-studio.webp) | ![3D color sphere](./docs/images/07-color-sphere.webp) | ![3D Studio with an Asaro head](./docs/images/10-3d-reference.webp) |

**Animation timeline**

![Animation timeline](./docs/images/11-animation.webp)

## Files

| | |
| --- | --- |
| Opens | `.ink`, `.psd`, `.psb`, `.clip`, `.csp`, `.lip`, `.png`, `.jpg`, `.webp`, `.gif`, `.bmp`, `.svg` |
| Saves | `.ink`, `.psd`, `.psb`, `.png`, `.jpg`, `.webp` |
| Brushes | `.inkb` (import and export), `.sut` (import) |
| Palettes | `.cls`, `.png` |
| 3D models | `.glb`, `.gltf`, `.obj` |
| Animation | `.gif`, `.apng`, `.webm`, `.mp4`, PNG sequence |

`.ink` is the native format and keeps everything. PSD is the best choice if you need to move to another program.

## Building from source

Starting with 2.0, the canvas and brushes are a native engine written in Rust on top of `wgpu` (DirectX 12), and it lives in [`crates/ink-engine`](./crates/ink-engine). The interface is React + TypeScript running in Tauri v2.

You'll need Windows 10/11, [Node.js 22+](https://nodejs.org/), [Rust stable](https://www.rust-lang.org/tools/install) and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/).

```powershell
npm install
npm run tauri dev      # run in dev mode
npm run tauri build    # build the installer
```

Tests:

```powershell
npm test
cargo test --workspace
```

## License

[GPL-3.0](./LICENSE). Copyright (c) 2026 Sora.

For what the app does and doesn't send over the network, see [PRIVACY.md](./PRIVACY.md).
