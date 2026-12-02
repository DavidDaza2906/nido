# Instalar nido y enlazarlo con los dotfiles

Todo lo de esta página está **preparado, no aplicado**: nada se instala solo. Los archivos viven en
`dist/`:

```text
dist/instalar.sh                 instalador (simulacro por defecto, --aplicar, --deshacer)
dist/nido.desktop                entrada de menú + inode/directory
dist/nido.portal                 backend de xdg-desktop-portal (FileChooser)
dist/*.service.in                servicios D-Bus de activación (FileManager1 y el portal)
dist/parches/000{1,2,3}-*.patch  cambios a los dotfiles (Hyprland, dock de Quickshell, matugen)
dist/probar-instalar.sh          prueba de instalar.sh contra un HOME falso
dist/probar-parches.sh           comprueba que los parches aplican (no modifica nada)
dist/probar-tema.sh              matugen -> theme.toml -> nido, de punta a punta
```

## 1. El binario y el sistema (`instalar.sh`)

```sh
dist/instalar.sh                 # simulacro: imprime qué haría, con la diferencia exacta de
                                 # mimeapps.list y portals.conf; no cambia nada
dist/instalar.sh --aplicar       # cargo build --release -p nido, copia de seguridad y aplica
dist/instalar.sh --deshacer      # revierte desde la copia de seguridad
```

`--aplicar` instala, todo bajo `$HOME` / `$XDG_*` (nunca `/usr` ni `/etc`):

| Qué | Dónde |
|---|---|
| binario | `~/.local/bin/nido` |
| entrada de menú | `$XDG_DATA_HOME/applications/nido.desktop` |
| «mostrar en carpeta» (`org.freedesktop.FileManager1`) | `$XDG_DATA_HOME/dbus-1/services/org.freedesktop.FileManager1.service` |
| backend del portal | `$XDG_DATA_HOME/dbus-1/services/org.freedesktop.impl.portal.desktop.nido.service` y `$XDG_DATA_HOME/xdg-desktop-portal/portals/nido.portal` |
| portal elegido para abrir/guardar | solo si el escritorio actual (`$XDG_CURRENT_DESKTOP`) está en `UseIn=` de `nido.portal` (hoy Hyprland): `$XDG_CONFIG_HOME/xdg-desktop-portal/<escritorio>-portals.conf` con `org.freedesktop.impl.portal.FileChooser=nido` (si no existe se parte de tu `portals.conf` o del de fábrica del escritorio). `portals.conf`, el de todos los escritorios, no se toca |
| carpetas se abren con nido | `$XDG_CONFIG_HOME/mimeapps.list`: `[Default Applications]` `inode/directory=nido.desktop` |

Los dos `.service` apuntan a `~/.local/bin/nido --portal`; D-Bus lo arranca al primer pedido y
el proceso queda bloqueado en el socket (cero CPU en reposo). Los nombres solo se reclaman cuando
alguien los pide, así que si Dolphin tiene `FileManager1` en ese momento, nido no lo desplaza.

**Copia de seguridad.** Antes de tocar un archivo que ya existe, `--aplicar` lo copia a
`$XDG_STATE_HOME/nido/instalacion/` (por defecto `~/.local/state/nido/instalacion/`) y anota en
`manifiesto.tsv` qué archivos eran nuevos y cuáles se reemplazaron. `--aplicar` se niega a correr
dos veces seguidas para no sobrescribir la copia buena.

**Revertir.** `dist/instalar.sh --deshacer` borra lo que creó, restaura lo que reemplazó (tu
`mimeapps.list` y `portals.conf` originales, byte a byte), regenera la caché de
`update-desktop-database` y elimina la copia de seguridad. Para que el portal deje de usar nido
hace falta además `systemctl --user restart xdg-desktop-portal`.

**Efecto sin cerrar sesión.** Tras aplicar: `systemctl --user restart xdg-desktop-portal`. Para
probar el portal: abrir «Adjuntar archivo» en Firefox/Telegram; para FileManager1:
`dbus-send --session --print-reply --dest=org.freedesktop.FileManager1 /org/freedesktop/FileManager1 org.freedesktop.FileManager1.ShowFolders array:string:file:///tmp string:x`.

Probado con `dist/probar-instalar.sh` (HOME falso en `/tmp`, con `mimeapps.list` y
`portals.conf` previos): el simulacro no cambia ningún archivo; `--aplicar` deja el árbol de abajo;
`--deshacer` devuelve el HOME idéntico (sha256) al inicial; y desde un HOME vacío aplicar +
deshacer no deja ningún archivo.

```text
.config/mimeapps.list                                                  (inode/directory=nido.desktop)
.config/xdg-desktop-portal/hyprland-portals.conf                       (FileChooser=nido)
.local/bin/nido
.local/share/applications/nido.desktop
.local/share/dbus-1/services/org.freedesktop.FileManager1.service
.local/share/dbus-1/services/org.freedesktop.impl.portal.desktop.nido.service
.local/share/xdg-desktop-portal/portals/nido.portal
.local/state/nido/instalacion/{1,2,manifiesto.tsv}                     (copia de seguridad)
```

## 2. Los dotfiles (parches)

Los dotfiles están en `~/dotfiles` (stow). Los parches **no** se aplicaron; están hechos contra
el commit `0a96a5b` y aplican limpio tanto a lo commiteado como al árbol de trabajo con cambios
sin commitear (`dist/probar-parches.sh ~/dotfiles`; usa `git apply --check`, no escribe nada).

```sh
cd ~/dotfiles
git apply --check ~/nido/dist/parches/0001-*.patch   # opcional: ya lo hizo probar-parches.sh
git apply ~/nido/dist/parches/000*.patch             # aplicar los tres
git apply -R ~/nido/dist/parches/000*.patch          # revertirlos
```

Cada uno es independiente.

| Parche | Archivo(s) | Qué hace |
|---|---|---|
| `0001-hyprland-bind-super-e-nido` | `.config/hypr/bindings.lua` | `SUPER + E` abre nido (`hl.bind(mainMod .. " + E", hl.dsp.exec_cmd("~/.local/bin/nido"), { description = "File manager (nido)" })`, junto al `SUPER + F` de yazi). `E` estaba libre en todo `.config/hypr/*.lua`. Aplicar con `hyprctl reload`. |
| `0002-quickshell-dock-nido` | `.config/quickshell/dock-fijadas.json` | Fija nido en el dock (clase `nido`, que es el `app_id` de la ventana; icono `system-file-manager`; ruta absoluta `/home/TU_USUARIO/.local/bin/nido`: cambia `TU_USUARIO` por el tuyo, porque Quickshell no hereda el PATH del shell). `Dock.qml` y `EstadoDock.qml` no cambian: ya leen ese JSON. |
| `0003-matugen-plantilla-nido` | `.config/matugen/config.toml` y nuevo `.config/matugen/templates/nido-theme.toml` | Bloque `[templates.nido]` que escribe `~/.config/nido/theme.toml` con los colores del fondo; la plantilla es copia exacta de `templates/nido-theme.toml` de este repo (si cambia aquí, hay que volver a copiarla). |

Después de aplicar 0003: `mkdir -p ~/.config/nido` una vez y regenerar el tema con tu comando
habitual de matugen. nido vigila el archivo y se recolorea solo (sin `post_hook`).
`~/.config/nido/` no está bajo stow: lo escribe matugen directamente.

`dist/probar-tema.sh` prueba la cadena completa: extrae la plantilla del parche, comprueba que es
idéntica a la del repo, corre matugen (config con `input_path` relativo, como el de los dotfiles)
sobre un fondo sintético, pasa `cargo test -p nido-theme --test plantilla` (parseo y contraste,
claro/oscuro) y dibuja con `nido shot --config`: el fondo del listado sale del color `bg`
generado, y con el tema por defecto no sale.

## Notas

- `--aplicar` compila en release dentro de este repo (`target/release/nido`); `--bin RUTA` usa un
  binario ya compilado.
- Nada de esto toca Hyprland, matugen ni Quickshell por sí solo: `instalar.sh` no lee ni escribe
  los dotfiles.
- El icono es el del tema (`system-file-manager`); nido aún no trae icono propio.
