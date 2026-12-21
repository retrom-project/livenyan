# Retrom browser integration

`main` mirrors upstream `GeMu404/livenyan`. Retrom maintains `retrom/g7b898829e69c`,
based on upstream commit `7b898829e69c9ab5e03df41d65057b57085738d5`.
Use `feat/*`, `fix/*`, `build/*`, or `sync/upstream-*` branches for changes.
The authoritative baseline, ABI, and immutable release names are in `retrom-fork.json`.

## Architecture

- `crates/livenyan-web` compiles `livenyan` (`default-features = false`, pure Rust core VFS,
  virtual save store, MP3/OGG/WAV software audio mixer, GAL/LCM/LMT/LFT/IMP decoders, and
  backend-agnostic scene renderer) with a WebGL2 OffscreenCanvas frontend to
  `wasm32-unknown-unknown` using `wasm-bindgen 0.2.130`.
- Game files arrive on demand over Retrom Public Content I/O via a dedicated Web Worker
  using `SharedArrayBuffer` + `Atomics.wait` with bounded chunked Range reads.
- Native LiveMaker saves (`save.dat` / status & save slots) run through `SaveStore` and
  synchronize via Retrom `GAME_SAVE` checkpoints.
- Overlay patches (`overlayRoots`, `overlayFontPath`, `textCodepagePath`, `text-replace.json`)
  and derived MP4 movies (`.retrom/media/manifest.json`) are supported through host options.
- Audio streams interleaved stereo f32 PCM from the Worker directly to `audio-worklet.mjs`.
- Text rendering uses exact `(name, cell_height, style)` LivePixelFont (`.lft`) matching with
  smooth outline fallback to the pinned OFL CJK font (`font.ttf`); no OS font picker is used.

## Build candidate

```sh
.github/rpg-runtime/build-candidate.sh /absolute/empty/output
```
