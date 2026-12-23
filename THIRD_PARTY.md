# Third-party assets

[ForgeBraid](README.md) / [Documentation](docs/README.md) / Licenses

ForgeBraid embeds a subset of [Lucide 0.468.0](https://github.com/lucide-icons/lucide/tree/0.468.0)
for interface icons. Lucide uses the ISC license and includes icons derived from
Feather under MIT. See the [Lucide license](crates/forgebraid-gui/assets/icons/LICENSE) and
[Feather license](crates/forgebraid-gui/assets/icons/LICENSE.feather).

The GUI uses [rfd](https://github.com/PolyMeilex/rfd) (MIT) for native folder
selection through the XDG Desktop Portal on Linux. The build uses the portal
backend without GTK bindings. A desktop portal that implements the file
chooser provides the native dialog at runtime.

The system tray uses [ksni](https://github.com/iovxw/ksni) (Unlicense) for
StatusNotifierItem on Linux. On macOS and Windows it uses
[tray-icon](https://github.com/tauri-apps/tray-icon) and its native menu library
[muda](https://github.com/tauri-apps/muda), both licensed MIT OR Apache-2.0.

The built-in editor enables Iced's [syntax highlighter](https://github.com/iced-rs/iced)
(MIT). It uses [Syntect](https://github.com/trishume/syntect) (MIT) and
[two-face](https://github.com/CosmicHorrorDev/two-face) (MIT OR Apache-2.0)
for the bundled grammars.

## Syntax definitions and themes

Iced uses the syntax bundle from two-face 0.4.5 and Syntect's Base16 Mocha and
Inspired GitHub themes. The two-face release packages syntax definitions and
color themes such as Nord, Solarized and Dracula, curated by
[bat](https://github.com/sharkdp/bat).

The individual assets carry their own notices. See the versioned
[two-face acknowledgements](https://github.com/CosmicHorrorDev/two-face/blob/v0.4.5/generated/acknowledgements_full.md)
for the asset names, authors and licenses.

## Interface palettes

ForgeBraid bundles palettes adapted from [Omarchy](https://github.com/omacom/omarchy),
which is MIT-licensed and copyright (c) David Heinemeier Hansson. See the
[Omarchy license](crates/forgebraid-gui/assets/themes/LICENSE.omarchy). The
Omarchy palettes include adaptations of Catppuccin, Gruvbox, Nord, Everforest,
Kanagawa, Rosé Pine, Tokyo Night and Flexoki, all under the MIT license.

Kanagawa Dragon and Kanagawa Lotus are based on the MIT-licensed
[rebelot/kanagawa.nvim](https://github.com/rebelot/kanagawa.nvim), copyright (c)
2021 Tommaso Laurenzi. Graphite and Omnissiah are original ForgeBraid palettes.
