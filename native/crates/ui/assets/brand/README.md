The app's own brand assets, replacing GitHub's mark (GitHub's trademarks are not
covered by GitHub Desktop's MIT license).

- `logo.svg`: the logo, a one-colour silhouette (two paths: the body and the claws'
  inner pieces).
- `logo-mono.svg`: the same paths without the XML header and fixed size, used in the
  title bar and About, where they take the theme's text colour. Regenerate it when
  `logo.svg` changes; if `logo.svg` gains shapes in a second colour (a face), leave
  those out so they show the background.
- `octorust.ico`: the application icon (16 and 32 px at 8 and 32 bits, 256 px PNG).
  `crates/desktop/build.rs` embeds it into the Windows executable as icon resource 1
  (Explorer, shortcuts, taskbar and the window).
