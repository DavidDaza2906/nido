# macos: nido como el Finder de macOS 26

Un tema completo hecho solo con archivos de configuración y un plugin, sin tocar el código de
nido:

| Archivo | Qué cambia |
|---|---|
| `nido/theme.toml` | colores del sistema de Apple, carpetas azules, esquinas de 12 px, filas de 24 px, fuente Inter |
| `nido/config.toml` | barra lateral de vidrio (`sidebar_opacity`), esquinas del área de archivos |
| `nido/layout.toml` | barra de herramientas y barra de ruta como Finder |
| `nido/plugins/finder/` | atajos de Finder con `ctrl` en lugar de `cmd`: `space` vista rápida, `ctrl+shift+g` ir a la carpeta, `ctrl+i` información, `ctrl+backspace` a la papelera, `ctrl+shift+h/d/o` y `ctrl+alt+l` a las carpetas de siempre |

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

- **Desenfoque:** lo pone el compositor detrás de lo translúcido. En Hyprland basta con
  `decoration { blur { enabled = true } }`; en KDE, el efecto «Desenfocar».
- **Fuente:** Inter (`ttf-inter` / `fonts-inter`). Si tienes SF Pro, pon `family = "SF Pro Text"`
  en `theme.toml`.
- **Esquinas de la ventana:** las pone el compositor (en Hyprland, `decoration { rounding = 12 }`).
