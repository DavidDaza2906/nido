# nido

A file manager for Wayland, written in Rust. It is a single ~12 MB binary, uses no CPU while idle, works as
well from the keyboard as with the mouse, and is fully customizable through TOML files and Lua
plugins.

The interface is available in **English and Spanish** (`language = "en"` or `"es"` in
`config.toml`; empty follows the system locale). Translations are welcome: each language is a
plain `English<TAB>translation` catalog in `crates/nido-core/i18n/`.

![nido with a split view](docs/shots/readme/split.png)

- **Tabs and split view** 
- **Icon grid with thumbnails or a list with columns**
- **Sidebar** 
- **Preview panel**
- **Clipboard, drag and drop and trash**
- **Background operations** 
- **Hide files**
- **Encrypted vaults**: password-protected folders backed by
  [gocryptfs](https://github.com/rfjakob/gocryptfs).
- **Fully configurable menus and shortcuts**: everything nido does is an *action* that can be
  bound to a key, a menu entry, a toolbar button or a plugin.
- **File chooser**
- **Lua plugins**: actions, shortcuts, menu entries, list columns and previews.

| List view | Context menu | Markdown preview |
|---|---|---|
| ![list view](docs/shots/readme/list.png) | ![context menu](docs/shots/ola-3/W3-7-menu-archivo.png) | ![preview](docs/shots/ola-3/W3-8-app-markdown.png) |

## Build and run

You need Rust 1.89 or newer, **LuaJIT** (found through `pkg-config`; package `luajit`) and a
**Wayland** compositor. For drives and network locations, `udisks2` and `gvfs` (plus `gvfs-mtp`
for phones and cameras); without them those features say so and everything else works. Vaults
need `gocryptfs`.

```sh
cargo build --release -p nido      # binary at target/release/nido
target/release/nido                # one window in the current folder
target/release/nido ~ ~/Downloads  # one tab per folder
```

System installation (stow, compositor shortcuts, `mimeapps.list`, portal) is described in
[`docs/instalar.md`](docs/instalar.md) (Spanish). To try nido you only need to run the binary
from `target/release/`.

### Command line

```text
nido [FOLDER…]                          one window, one tab per folder
nido --pick open|save|dir [options]     chooser for scripts: prints the chosen paths
     [--multiple] [--title T] [--name N] [--print0] [FOLDER]
nido --portal                           file-chooser portal and FileManager1 backend
nido actions                            list built-in actions
nido defaults <file>                    print a default config file
                                        (config, keymap, menus, layout or theme)
nido config init                        write commented examples to ~/.config/nido
nido shot --dir D -o x.png              render a window to a PNG, without Wayland
nido --version
```

For development, `./check.sh` runs rustfmt, clippy, the tests and the binary-size budget.
`RUST_LOG=nido=debug nido` shows the log. Rendering tests write their screenshots to a temporary
folder; `NIDO_SHOTS=1 cargo test` writes them to `docs/shots/` instead.

## Main shortcuts

These are the defaults. `F1` (`win.help`) shows them inside nido and `ctrl+p` opens a command
palette with every action. Change them in `keymap.toml` (see
[`docs/config.md`](docs/config.md#keymaptoml)). Typing plain letters in a listing jumps to
matching names.

| Shortcut | Action | What it does |
|---|---|---|
| `alt+up` | `nav.up` | parent folder (also `backspace`) |
| `alt+left` | `nav.back` | back (also the mouse side buttons) |
| `alt+right` | `nav.forward` | forward |
| `alt+home` | `nav.home` | home folder |
| `return` | `nav.open` | open (also double click) |
| `ctrl+return` | `nav.open_new_tab` | open in a new tab (also middle click) |
| `ctrl+l` | `nav.edit_path` | type a path |
| `ctrl+f` | `nav.search` | search in the folder |
| `alt+1` | `nav.place` | go to the first sidebar place (`alt+2` … `alt+9` the next ones) |
| `f5` | `nav.refresh` | refresh (also `ctrl+r`) |
| `ctrl+a` | `sel.all` | select all |
| `ctrl+i` | `sel.invert` | invert selection |
| `ctrl+c` | `ops.copy` | copy |
| `ctrl+x` | `ops.cut` | cut |
| `ctrl+v` | `ops.paste` | paste |
| `ctrl+shift+c` | `ops.copy_path` | copy the path as text |
| `delete` | `ops.trash` | move to trash |
| `shift+delete` | `ops.delete` | delete permanently |
| `f2` | `ops.rename` | rename |
| `ctrl+shift+n` | `ops.mkdir` | new folder |
| `ctrl+alt+n` | `ops.touch` | new file |
| `ctrl+d` | `ops.duplicate` | duplicate |
| `ctrl+z` | `ops.undo` | undo |
| `f4` | `open.terminal` | open a terminal here |
| `ctrl+shift+o` | `open.with_dialog` | open with another application |
| `alt+return` | `open.properties` | properties |
| `ctrl+h` | `view.toggle_hidden` | show or hide hidden files |
| `ctrl+1` | `view.grid` | icon view |
| `ctrl+2` | `view.list` | list view |
| `ctrl+equal` | `view.zoom_in` | zoom in (also `ctrl` + wheel) |
| `ctrl+minus` | `view.zoom_out` | zoom out (`ctrl+0` resets) |
| `f9` | `view.toggle_sidebar` | sidebar |
| `f11` | `view.toggle_preview` | preview panel |
| `ctrl+t` | `tab.new` | new tab |
| `ctrl+w` | `tab.close` | close tab |
| `ctrl+tab` | `tab.next` | next tab (`ctrl+shift+tab` the previous one) |
| `ctrl+shift+t` | `tab.reopen` | reopen the last closed tab |
| `f3` | `pane.toggle_split` | split view |
| `tab` | `pane.focus_other` | focus the other pane |
| `f7` | `pane.copy_to_other` | copy to the other pane |
| `f8` | `pane.move_to_other` | move to the other pane |
| `ctrl+p` | `win.palette` | command palette |
| `f1` | `win.help` | help and shortcuts |
| `ctrl+n` | `win.new` | new window |
| `ctrl+q` | `win.close` | close the window |
| `ctrl+shift+r` | `win.reload_config` | reload the configuration |
| `escape` | `win.escape` | close a menu, dialog or filter |

With the mouse: right click opens the context menu (on a file, a folder, empty space, the
sidebar or a tab), dragging on empty space draws a selection rectangle, and dragging files copies
or moves them (configurable with `drag_same_fs` and `drag_other_fs`).

## Configuration

Everything is optional and lives in `~/.config/nido/` (or `$XDG_CONFIG_HOME/nido/`). Whatever you
leave out takes its default value. Changes apply **live** when you save the file, and a mistake
never crashes the app: nido reports the file and line and keeps the last valid version.

| File | What it configures |
|---|---|
| `config.toml` | startup view, sorting, hidden files, single click, terminal, thumbnails, scrolling, plugins, sidebar places |
| `keymap.toml` | keyboard and mouse shortcuts |
| `layout.toml` | window parts, list columns, toolbar |
| `menus.toml` | context menus |
| `theme.toml` | colors, sizes and font; can be generated by [matugen](docs/matugen.md) |
| `plugins/<name>/init.lua` | Lua plugins |

```sh
nido config init      # commented copy of the defaults in ~/.config/nido
nido defaults keymap  # print the default shortcuts
nido actions          # list the available actions
```

Every key, with its type, default and examples, plus the full list of actions and their
arguments, is in **[`docs/config.md`](docs/config.md)** (Spanish). A minimal
`~/.config/nido/config.toml`:

```toml
[general]
default_view = "list"
show_hidden = true
terminal = ["foot", "--working-directory", "{dir}"]
```

### Themes

Ready-made themes live in [`examples/themes/`](examples/themes/): `material` (Material Design
3). Copy it to `~/.config/nido/theme.toml`; it applies live.

[`catppuccin`](examples/themes/catppuccin/) (Mocha) is a full theme: colors, an edge-to-edge
sidebar framing the files, top breadcrumbs, a status bar and a small plugin with `alt+hjkl` shortcuts and an "age"
column. [`gruvbox`](examples/themes/gruvbox/) goes square and terminal-like: no rounded corners,
JetBrains Mono everywhere, `ls -l` style columns and vim/ranger keys. [`aero`](examples/themes/aero/)
brings back Frutiger Aero with the theme `[effects]`: a real sky-and-meadow photo behind the
whole window, glossy glass buttons and selection, gradient bars, a floating glass sidebar, and
Windows 7 Explorer shortcuts and dates. [`grimorio`](examples/themes/grimorio/) is dark-fantasy MMO
inventory: gilded frames with ruby corners over a Caspar David Friedrich painting, every file in
an inventory slot, parchment and blood colors, rune and "moons past" columns.

| | | |
|---|---|---|
| ![macos](docs/shots/temas/macos.png) `macos` | ![macos-dark](docs/shots/temas/macos-dark.png) `macos-dark` | ![catppuccin](docs/shots/temas/catppuccin.png) `catppuccin` |
| ![gruvbox](docs/shots/temas/gruvbox.png) `gruvbox` | ![aero](docs/shots/temas/aero.png) `aero` | ![grimorio](docs/shots/temas/grimorio.png) `grimorio` |

Try any of them without touching your setup:
`XDG_CONFIG_HOME="$PWD/examples/themes/grimorio" nido`.

[`macos`](examples/themes/macos/) goes further and shows how far nido can be modded without
touching its code: a theme, a layout, a few config keys and a small Lua plugin with Finder
shortcuts turn it into a macOS 27 Finder look-alike. Try it without touching your own config:

```sh
XDG_CONFIG_HOME="$PWD/examples/themes/macos" nido
```

[`macos-dark`](examples/themes/macos-dark/) is the same in dark mode.

![the macos theme](docs/shots/readme/macos.png)

## Writing plugins

A plugin is a folder `~/.config/nido/plugins/<name>/` with an `init.lua`. It runs on LuaJIT with
a time and memory limit per call, so a buggy plugin is disabled without freezing or crashing nido.

> **A plugin can do what you can.** The sandbox protects nido, not your data: a plugin can read
> any file you can read (including SSH keys and browser cookies), read environment variables and
> run any program through `nido.cmd.run`. Installing a plugin is like running a program: only
> install plugins you trust. nido only loads plugins from `~/.config/nido/plugins/`, never from
> the folders you browse.

```lua
-- ~/.config/nido/plugins/copy-name/init.lua
nido.action.register {
  id = "copy",
  title = "Copy name",
  enabled = function(ctx) return #ctx.selection == 1 end,
  run = function(ctx)
    nido.clipboard.set_text(ctx.selection[1].name)
    nido.notify("Copied: " .. ctx.selection[1].name)
  end,
}
nido.menu.add { context = "file", action = "plugin:copy-name.copy" }
nido.keymap.bind("ctrl+alt+c", "plugin:copy-name.copy")
```

- Full API reference, limits and sandbox: **[`docs/lua-api.md`](docs/lua-api.md)** (Spanish).
- Example plugins in [`examples/plugins/`](examples/plugins/): `fondo` (set a wallpaper from
  the menu), `preview-md` (Markdown preview), `lineas` (line-count column), `copiar-nombre`
  (action, shortcut and menu) and `carpetas-color` (folder colors). Copy a folder into
  `~/.config/nido/plugins/` to use it.

## Known limitations

- **Linux and Wayland only.** No X11, Windows, macOS or terminal mode. No indexed search, tags or
  cloud sync.
- **Software rendering.** nido does not use the GPU. That keeps the binary small and free of
  graphics dependencies, at the cost of CPU time when redrawing (only the damaged regions).
- **Phones, cameras and network locations depend on gvfs.** Without `gvfs-mtp` (or the backend
  for your protocol) nido tells you and cannot mount them. Unlocking encrypted drives needs
  `udisks2`.
- **Shortcuts use physical key positions** (named after a US layout): `ctrl+c` works the same on
  any keyboard, but in `keymap.toml` a key is written by its US name, not by the letter it
  prints on yours.
- **Two languages so far**: English and Spanish. A few developer-facing messages (theme
  warnings, Lua sandbox errors) are English only. The detailed docs in `docs/` are in Spanish.

## How it is built

| Folder | |
|---|---|
| `crates/nido-core` | contracts: state, actions, commands, events, configuration |
| `crates/nido-*` | one crate per piece (filesystem, operations, trash, thumbnails, drives, portal, Lua, UI, Wayland…) |
| `crates/nido` | the binary that ties them together; module contract in `crates/nido/src/README.md` |
| `defaults/` | default configuration (compiled into the binary) |
| `docs/` | configuration, plugin API, matugen and installation |
| `examples/plugins/` | example plugins |
| `templates/` | matugen template for the theme |
| `rfcs/` | how to propose changes to the contracts |

## License

MIT. Icons from [Lucide](https://lucide.dev) (ISC); see [`NOTICE.md`](NOTICE.md).
To report a security problem, see [`SECURITY.md`](SECURITY.md).
