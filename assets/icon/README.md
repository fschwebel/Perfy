# Perfy application icon

Sources and rasters of the Perfy application icon (M5.9): a teal P on a night-blue tile, with "erfy" drawn as an
amber square wave. Proposal 6, variant E ("square wave"), was chosen on 2026-10-04.

Status: M5.9, 2026-10-04; checked against the code 2026-12-31 (0.3.485)

## Provenance and licence

Designed in this project (session concept pages, proposal 6, second round); no third-party artwork, font or
template is used. The files in this folder are under the same licence as the rest of the repository.

## Files

| File | Content |
|---|---|
| `perfy.svg` | Full artwork, used at 32 px and above |
| `perfy-small.svg` | Small artwork (the P and a short graph line), used at 24 px and below; strokes on whole pixels at 16 and 24 px |
| `png/perfy-<size>.png` | Rasters at 256, 128, 64, 48 and 32 px (full artwork) and 24, 20 and 16 px (small artwork), 8-bit RGBA on a transparent background, without metadata chunks |
| `perfy.ico` | Generated: the eight PNGs as PNG-compressed entries, largest first |
| `perfy.res` | Generated: Windows resource file linked into `perfy.exe` and `perfy-agent.exe`: `RT_ICON` 1 to 8 (same order) and `RT_GROUP_ICON` 1, language neutral |
| `perfy-64.rgba` | Generated: the 64 px raster as straight RGBA (16384 bytes), the window icon of `perfy.exe` |

Both SVGs are standalone: no font, no external reference, no script.

## Rendering

`scripts/dev/render-icon.ps1` renders the SVGs with the installed Microsoft Edge in headless mode (software
rendering, scale factor 1, transparent background), keeps only the IHDR, IDAT and IEND chunks, and prints the
SHA-256 of each PNG. Two renders in a row must agree, so the output is reproducible with the same Edge version.
After a new render, check every size by eye, record the hashes in `HASHED_ASSETS` of `xtask/src/licence.rs` and run
`cargo xtask icon`, which builds the three generated files. The licence scan refuses a binary file under `assets/`
that is not listed with its exact SHA-256, and refuses a generated file that differs from a fresh build from the PNGs.

```powershell
powershell.exe -NoProfile -File scripts\dev\render-icon.ps1
```
