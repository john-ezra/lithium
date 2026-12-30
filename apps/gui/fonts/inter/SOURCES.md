# Sources

The desktop and iPhone apps built from a public checkout carry the five Inter files listed in [inter.txt](../inter.txt). Official builds point `LITHIUM_FONTS_DIR` at a private directory containing the five static Söhne files listed in [soehne.txt](../soehne.txt). Both apps require the entire set when that variable is set or the ignored directory `apps/gui/fonts/soehne/` exists. Each manifest names the family on the first line and pairs each role with a file named for its PostScript name.

## Inter

`github.com/rsms/inter`, release 4.1, tag `v4.1`, commit `e3a3d4c57d5ecc01453a575621882a384c1995a3`, under the SIL Open Font License 1.1 in `LICENSE` beside this file. The files are from that release's own archive, `Inter-4.1.zip` (SHA-256 `9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e`), unchanged.

| Here | Source in `Inter-4.1.zip` | SHA-256 |
| --- | --- | --- |
| `Inter-Regular.ttf` | `extras/ttf/Inter-Regular.ttf` | `40d692fce188e4471e2b3cba937be967878f631ad3ebbbdcd587687c7ebe0c82` |
| `Inter-Medium.ttf` | `extras/ttf/Inter-Medium.ttf` | `97ad806f526e41546d46365bb3a393145f75b7b1568913db74549ad8b8dba872` |
| `Inter-SemiBold.ttf` | `extras/ttf/Inter-SemiBold.ttf` | `78a843fade9d4612a5567302fb595b56976eb5fcebf4fea5a5912d638bafcde3` |
| `Inter-Italic.ttf` | `extras/ttf/Inter-Italic.ttf` | `bbc051dd204b5019a1aa0bc0ae2aa8a05ab13e7a3f979fa357631dc7feb6833a` |
| `Inter-SemiBoldItalic.ttf` | `extras/ttf/Inter-SemiBoldItalic.ttf` | `eff2930c3d3b35d3fcf5f76252b6baef4c3e907d9d2fde1d16cf5d417f8deef4` |
| `LICENSE` | `LICENSE.txt` | `262481e844521b326f5ecd053e59b98c8b2da78c8ee1bdbb6e8174305e54935a` |

## Why these files

Both families use 400 for reading and writing, 500 for the interface, and 600 for headlines and strong emphasis. For Söhne these weights are Buch, Kräftig and Halbfett. The reading and strong weights each have a matching italic.

The release also carries Inter as one variable font for each of upright and italic. GPUI's text system on Linux loads a variable font at its regular weight alone, so every weight asked of it is drawn the same, which is why the app carries the static files instead.

Each package includes the notice for the family it carries. The desktop package keeps it in `licenses/` and the iPhone bundle in `Notices/licenses/`. Builds with Inter include its [license](LICENSE). Builds with Söhne include [Klim Type Foundry’s notice](../SOEHNE-NOTICE) from the supplied files.
