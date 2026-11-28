# Third-party assets

ForgeBraid embeds a subset of [Lucide 0.468.0](https://github.com/lucide-icons/lucide/tree/0.468.0)
for interface icons. Lucide uses the ISC license and includes icons derived from
Feather under MIT. See the [Lucide license](crates/forgebraid-gui/assets/icons/LICENSE) and
[Feather license](crates/forgebraid-gui/assets/icons/LICENSE.feather).

The GUI uses [rfd](https://github.com/PolyMeilex/rfd) (MIT) for native folder
selection through the XDG Desktop Portal on Linux. The build uses the portal
backend without GTK bindings. A desktop portal that implements the file
chooser provides the native dialog at runtime.

The built-in editor enables Iced's [syntax highlighter](https://github.com/iced-rs/iced)
(MIT). It uses [Syntect](https://github.com/trishume/syntect) (MIT) and
[two-face](https://github.com/CosmicHorrorDev/two-face) (MIT OR Apache-2.0)
for the bundled grammars.
