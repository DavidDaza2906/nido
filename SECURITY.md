# Security

## Reporting a vulnerability

Please report security problems **privately** through GitHub's
[private vulnerability reporting](https://github.com/DavidDaza2906/nido/security/advisories/new)
instead of opening a public issue. Include what you did, what happened, and the nido version
(`nido --version`). You should get an answer within a week.

## What nido protects against

- **File operations** (copy, move, delete, trash, restore) never follow symbolic links while
  walking a tree, never overwrite an existing file unless you choose "Replace", and work through
  already-opened directories so a link swapped in the middle of an operation cannot redirect
  them. Restoring from the trash never deletes a folder and refuses to restore onto `/`, a whole
  drive or your home folder.
- **Untrusted files** (images, thumbnails, previews, `.desktop` files, trash metadata from a USB
  drive) are size-capped and parsed without running anything.
- **Opening files** with an application never goes through a shell.
- **The file chooser portal** only answers requests coming from `xdg-desktop-portal`.

## What nido does not protect against

- **Plugins are not sandboxed from your data.** A Lua plugin can read any file you can read and
  run any program. The plugin sandbox only keeps a buggy plugin from freezing or crashing nido.
  Only install plugins you trust; nido only loads them from `~/.config/nido/plugins/`.
- **Your own configuration** (`terminal`, toolbar commands) runs what you write there.
- nido runs with your user's permissions and is not a security boundary against other programs
  running as you.
