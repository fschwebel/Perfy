# Fonts of the window

The text font (Inter) and the icon font (Lucide) that `perfy.exe` embeds (DEC-174), cut down to the characters and
icons the window uses. This file records where each file comes from and how it was made, so that it can be made again
byte for byte.

Status: 2026-11-05, #140 (UI-REDESIGN); checked against the code 2026-12-31 (0.3.485).

## 1. Files

| File | Size | SHA-256 | From |
|---|---|---|---|
| `Inter-Regular.subset.ttf` | 122,924 | `7de35f58ee54b05cde64ec5d537d425612f9b6770e6df065ee24eb2d23d02e92` | Inter 4.1 `extras/ttf/Inter-Regular.ttf` |
| `Inter-Medium.subset.ttf` | 124,640 | `c5e06845217a8e54042b6ac73a449acef98ebafafeedb70d1e89aee05692be32` | Inter 4.1 `extras/ttf/Inter-Medium.ttf` |
| `Inter-SemiBold.subset.ttf` | 124,608 | `17f12cb9e4bfa3163b539e6ca63f2a3ce27fd9d638c697e3285cc7240f115480` | Inter 4.1 `extras/ttf/Inter-SemiBold.ttf` |
| `lucide.subset.ttf` | 32,128 | `02f8cb1c992bcc9b5df65008ae692b7cb1a283bfb4bd4ddadf90b35090dde23b` | lucide-static 1.61.0 `font/lucide.ttf` |
| `Inter-LICENSE.txt` | 4,380 | `262481e844521b326f5ecd053e59b98c8b2da78c8ee1bdbb6e8174305e54935a` | Inter 4.1 `LICENSE.txt`, unchanged |
| `Lucide-LICENSE.txt` | 3,208 | `b495047bd93a9b06913511076f504daba17d5bbeb3e0650f3bb53a4220329c57` | lucide-static 1.61.0 `LICENSE`, unchanged |
| `icons.txt` | | | the Lucide icon names kept, one per line |

The hashes are also pinned in `xtask/src/licence.rs` (`HASHED_ASSETS`); the licence scan fails on any other content.

## 2. Sources

| Item | Inter | Lucide |
|---|---|---|
| Release | GitHub `rsms/inter`, tag `v4.1`, published 2024-11-16 00:27 UTC (the newest release on 2026-11-05) | npm `lucide-static` 1.61.0, published 2026-10-21 06:14 UTC (the newest version at least 14 days old on 2026-11-05; 1.62.0 to 1.69.0 were younger) |
| Download | `https://github.com/rsms/inter/releases/download/v4.1/Inter-4.1.zip` | `https://registry.npmjs.org/lucide-static/-/lucide-static-1.61.0.tgz` |
| Archive | 33,707,794 bytes, SHA-256 `9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e` (GitHub publishes no digest for this asset) | SHA-256 `62773cd2ee411ad2e37c1973d1e4c4b49f9a6c57da6b5d5d0abca08756ba75f1`; npm integrity `sha512-yLAiQB3MWUJEstsEDAwenSA3m7vr1tdLvgnC16Q/XMxRRma0DWwMs8M2bWlvgShrIs1m2mWMJ+0AiahqQO4GrA==`, equal to the registry's |
| Inputs (SHA-256) | Regular `40d692fce188e4471e2b3cba937be967878f631ad3ebbbdcd587687c7ebe0c82`, Medium `97ad806f526e41546d46365bb3a393145f75b7b1568913db74549ad8b8dba872`, SemiBold `78a843fade9d4612a5567302fb595b56976eb5fcebf4fea5a5912d638bafcde3` | `font/lucide.ttf` `0b98954b05aba6a770306609847f2d2194395ab225288346c7841a4a50ce2300`, `font/codepoints.json` `4334dba4768d08a38f12caef18aa2818835f130a85f133f069f7ac5b161d6724` |
| Licence | SIL Open Font License 1.1, "Copyright (c) 2016 The Inter Project Authors"; no Reserved Font Name is declared, so a cut-down file may keep the name | ISC, "Copyright (c) 2026 Lucide Icons and Contributors" (parts derived from Feather, MIT, whose notice is in the same file) |

## 3. How the files are made

Tool: fontTools 4.67.0 (PyPI, published 2026-10-14, the newest version at least 14 days old on 2026-11-05), the
pure-Python wheel `fonttools-4.67.0-py3-none-any.whl`, SHA-256
`4304f03ed7f4ba000a8dcc941ad854bfa52e2f3b6112b8f099b6f431cf98e701`, installed with `pip install --only-binary=:all:
--no-deps --require-hashes` into a throwaway virtual environment outside the repository (docs/security/tools.md).
It is a developer tool: nothing of it ships or runs at build time.

Steps, the same for every run (two runs gave identical bytes):

1. Inter, each of Regular, Medium and SemiBold, read with `TTFont(path, recalcTimestamp=False)`:
   1. Tabular digits by default: the cmap entries of U+0030 to U+0039 are pointed at the glyphs the font's `tnum`
      feature substitutes for them (single substitutions of the GSUB lookups of `tnum`), so every digit has the same
      advance (1,328 units) and live numbers do not shift.
   2. Subset (`fontTools.subset.Subsetter`) to U+0020-007E, U+00A0-024F, U+0370-03FF, U+0400-04FF, U+2000-206F,
      U+20A0-20CF, U+2100-214F, U+2190-21FF, U+2200-22FF and U+25A0-25FF, with the default layout features plus
      `tnum` and `case`, `hinting = False` (egui does not hint), every name record kept (`name_IDs = ["*"]`,
      `name_languages = ["*"]`, `name_legacy = True`: the copyright, licence description and licence URL stay in the
      file), `notdef_outline = True`, `glyph_names = False`, `recalc_timestamp = False`.
2. Lucide: subset to the code points that `font/codepoints.json` gives for the names in `icons.txt`, with no layout
   feature and the same other options.

Characters outside these ranges (emoji, symbols) fall back to egui's bundled fonts. Chinese, Japanese and Korean
characters come from a Windows font that the window adds only on a CJK display language (`ui::fonts`).

To add an icon: add its Lucide name to `icons.txt`, make the files again from the same inputs, update the hashes here
and in `HASHED_ASSETS`, and add its constant in `crates/perfy/src/ui/icons.rs`.
