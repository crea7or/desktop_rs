The app's own brand assets, replacing GitHub's mark (GitHub's trademarks are not
covered by GitHub Desktop's MIT license).

- `logo.svg`: the logo, one purple path: a ring with the crab inside it.
- `logo-mono.svg`: the same path without its colour and fixed size, used in the title
  bar, where it takes the theme's text colour. Regenerate it when `logo.svg` changes; if
  `logo.svg` gains shapes in a second colour, leave those out so they show the background.
- `octorust.ico`: the application icon (16, 32, 48 and 256 px). About shows its largest PNG.
  `crates/desktop/build.rs` embeds it into the Windows executable as icon resource 1
  (Explorer, shortcuts, taskbar and the window).
