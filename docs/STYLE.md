# ForgeBraid style

Keep the project tree in a quiet sidebar and use one workspace for the active project or tool.
Use compact tabs for project views. Keep the title, current branch and status visible when
the workspace scrolls.

- **Color.** Use the active theme's background and foreground for the workspace, its surface
  for the sidebar and toolbar, and its selection for the active row. Blend secondary text
  toward the background. Reserve the accent for selection indicators, focus and the primary
  action. Use the success, warning and danger roles for meaningful status. Check light, dark
  and imported palettes. Group bundled palettes by their declared dark or light mode.
  Preserve the source colors and derive readable text and icon tones for badges,
  tag chips and diff highlights.
- **Type.** Use 12 px for metadata, buttons and technical text, 14 px for body and labels,
  16 px for section headings and 24 px for workspace titles. Use monospace for paths,
  commands, refs, errors and diffs. Wrap detail text. Clip long paths and tree labels to
  one line in lists and show the full value in a tooltip.
- **Spacing.** Use a 4 px grid with 8 px between related controls, 12–16 px around content
  and 24 px for page margins. Buttons, text inputs and pickers are 32 px tall.
  Tree rows and compact filters are 28 px tall.
- **Components.** Separate sections with hairlines. Use small, labeled status chips and
  reserve filled buttons for primary and destructive actions. Give hover and press distinct
  tones. Use the accent for the focused input border and the tree keyboard cursor, and use
  the selection surface across the active tree row. Keep scrollbars slim and draw their
  thumb from the palette. A diff has a file list and a scrollable patch. Highlight
  additions, removals and hunk headers with semantic color and keep the patch markers visible.
- **Agent setup.** Use a muted agent icon with a "No agents" tooltip for projects
  without setup or Claude Code history. Put the "No agents" filter next to
  ownership. Show the setup plan in the initialization dialog and name work
  repositories in the confirmation before writing.
- **Project tags.** Derive tag fills from the active palette's semantic roles and choose
  a readable foreground for each fill. Put tag chips after the project name. Use the
  available row width to decide how many fit, collapse extra tags into `+N`, and show all
  tag names in the row tooltip. Mark selected filter chips with a check and keep counts
  visible. Give the row's tag action a tooltip and use a labeled confirmation for deleting
  a tag with the number of affected projects.
- **Editor.** Recheck the Modified badge after a pause in typing. Use Ctrl+W on Linux and
  Windows and Cmd+W on macOS to close the editor.
- **Interface icons.** Use embedded monochrome Lucide SVGs for actions, tabs, tree nodes
  and indicators. Use 14 px in buttons and tree rows, 16 px in headers and tabs, and 12 px
  in chips. Align icons to the adjacent text line. Tint each icon at draw time using the
  foreground of its surface or status role. Button icons inherit the label color in every
  state. Use static text and icons for status, progress and empty states. Give icon-only
  controls a tooltip and keep visible labels on rare and destructive actions. Vendor only
  used icons and keep the upstream notices with the assets.
- **App icon.** The two strands cross while retaining their endpoints. Use the supplied tile
  for the app and desktop entry. Show the SVG at 20 px before the ForgeBraid title in
  the main toolbar. The SVG is the source for the 64×64 8-bit RGBA window raster. When
  updating the source, check legibility at 16 px and regenerate the raster.

  ```sh
  magick -background none packaging/icons/forgebraid.svg -alpha on -depth 8 \
    RGBA:packaging/icons/forgebraid.rgba
  ```

- **Project context menu.** Anchor to the pointer on right-click and to the selected row
  with Menu or Shift+F10. Keep disabled items visible with a reason on hover. Put removal
  in the danger zone and label the final action **Move to system trash**.
- **Settings navigation.** Put Back in the header. Back, Escape and selecting a project
  share the unsaved-config prompt. Preferences stored in `gui.json` apply immediately.
- **System tray.** Use the packaged app icon. Put Open ForgeBraid, Settings, Rescan
  projects, and Recent projects before Quit. List up to five explicitly selected
  projects from the current session, most recent first, using catalogue-relative paths.
  Keep the close-to-tray preference under Settings > Window, with an explanation when
  the tray is unavailable.

Install the desktop entry under `${XDG_DATA_HOME:-$HOME/.local/share}/applications/` and
`packaging/icons/forgebraid.svg` under
`${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps/`. Keep the basename
`forgebraid.svg` so desktop environments can resolve `Icon=forgebraid`.
