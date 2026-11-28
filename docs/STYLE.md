# ForgeBraid style

Keep the project tree in a quiet sidebar and use one workspace for the active project or tool.
Use compact tabs for project views. Keep the title, current branch and status visible when
the workspace scrolls.

- **Color.** Use the active theme's background and foreground for the workspace, its surface
  for the sidebar and toolbar, and its selection for the active row. Blend secondary text
  toward the background. Reserve the accent for selection indicators, focus and the primary
  action. Use the success, warning and danger roles for meaningful status. Check light, dark
  and imported palettes.
- **Type.** Use 12 px for metadata, buttons and technical text, 14 px for body and labels,
  16 px for section headings and 24 px for workspace titles. Use monospace for paths,
  commands, refs, errors and diffs. Wrap details and clip long sidebar labels.
- **Spacing.** Use a 4 px grid with 8 px between related controls, 12–16 px around content
  and 24 px for page margins. Tree rows are 28 px tall.
- **Components.** Separate sections with hairlines. Use small, labeled status chips and
  reserve filled buttons for the primary action in each area. Keep keyboard focus visible.
  A diff has a file list and a scrollable patch. Highlight additions, removals and hunk
  headers with semantic color and keep the patch markers visible.
- **Icon.** The two strands cross while retaining their endpoints. Use the supplied tile
  for the app and desktop entry. The SVG is the source for the 64×64 8-bit RGBA window
  raster. When updating the source, check legibility at 16 px and regenerate the raster
  with `magick -background none packaging/icons/forgebraid.svg -alpha on -depth 8 RGBA:packaging/icons/forgebraid.rgba`.

Install the desktop entry under `${XDG_DATA_HOME:-$HOME/.local/share}/applications/` and
`packaging/icons/forgebraid.svg` under
`${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps/`. Keep the basename
`forgebraid.svg` so desktop environments can resolve `Icon=forgebraid`.
