The app's own brand assets, replacing GitHub's mark (GitHub's trademarks are not
covered by GitHub Desktop's MIT license).

- `logo.svg`: the logo, two colours (white face, black body).
- `logo-mono.svg`: the logo in one colour, used in the title bar and About. It is
  `logo.svg` without the white face shape, so the face shows the background and the
  rest takes the theme's text colour. Regenerate it when `logo.svg` changes.
- `octorust.ico`: the application icon. `crates/desktop/build.rs` embeds it into the
  Windows executable as icon resource 1 (Explorer, shortcuts, taskbar and the window).
