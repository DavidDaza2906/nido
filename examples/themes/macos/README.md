# macos: nido como el Finder de macOS 27

Un tema completo hecho solo con archivos de configuración y un plugin, sin tocar el código de
nido:

| Archivo | Qué cambia |
|---|---|
| `nido/theme.toml` | colores del sistema de Apple, carpetas azules, selección gris en la barra lateral, esquinas de 12 px, filas de 24 px, fuente Inter |
| `nido/config.toml` | barra lateral de vidrio (`sidebar_opacity`), esquinas del área de archivos |
| `nido/layout.toml` | barra lateral de vidrio de borde a borde (`sidebar_style = "unified"`), atrás y adelante en una cápsula (`ui.nav`), barra de ruta y columnas como Finder |
| `nido/plugins/finder/` | atajos de Finder con `ctrl` en lugar de `cmd`: `space` vista rápida, `ctrl+shift+g` ir a la carpeta, `ctrl+i` información, `ctrl+backspace` a la papelera, `ctrl+shift+h/d/o` y `ctrl+alt+l` a las carpetas de siempre; y la columna «Date Modified» con fechas como Finder («Today at 10:18») |

## Probarlo sin tocar tu configuración

```sh
XDG_CONFIG_HOME="$PWD/examples/themes/macos" nido
```

## Instalarlo

```sh
cp -r ~/.config/nido ~/.config/nido.antes        # respaldo
cp -r examples/themes/macos/nido/. ~/.config/nido/
```

Para volver, restaura el respaldo. Se recarga en vivo: no hace falta cerrar nido.

## Para que se vea igual

- **Desenfoque:** lo pone el compositor detrás de la barra lateral (blanco al 80 %). macOS
  aclara y satura lo desenfocado; para lo mismo en Hyprland:
  ```lua
  blur = { enabled = true, size = 10, passes = 4, brightness = 1.1, contrast = 0.9, vibrancy = 0.45 }
  ```
  En KDE, el efecto «Desenfocar» con intensidad alta. Si tu compositor oscurece lo desenfocado
  (`brightness` menor que 1), sube `sidebar_opacity` a 0.95 para que no se vea gris.
- **Fuente:** el tema pide SF Pro y, si no está, usa Inter (`ttf-inter` / `fonts-inter`). SF Pro
  es la fuente real de macOS; Apple la ofrece en developer.apple.com/fonts pero su licencia no
  permite incluirla aquí. Al instalarla, nido la usa sola, sin cambiar nada.
- **Esquinas de la ventana:** las pone el compositor (en Hyprland, `decoration { rounding = 12 }`).
