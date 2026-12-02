# catppuccin: nido con Catppuccin Mocha

Un tema completo, no solo colores:

- **Colores** (`nido/theme.toml`): la paleta Mocha con las capas de la guía de estilo de
  Catppuccin (mantle para la barra lateral y la superior, base para los archivos), acento
  mauve, carpetas blue y selección mauve translúcida.
- **Forma** (`nido/layout.toml`): barra lateral pegada al borde que forma un solo marco con la
  barra superior, esquinas de 10 px, ruta en migas arriba, barra de estado y columnas nombre, edad, tamaño y tipo.
- **Ajustes** (`nido/config.toml`): barra lateral algo translúcida (el compositor lo desenfoca), vista
  de lista por defecto y la fuente Inter con JetBrains Mono para lo monoespaciado.
- **Plugin** (`nido/plugins/catppuccin`): atajos `alt+h/l` (atrás y adelante), `alt+j/k`
  (moverse), `alt+u` (subir), `alt+t` (terminal), `alt+y` (copiar ruta), `alt+.` (ocultos), y la
  columna «Age» («3h ago», «yesterday», «2w ago»).

Probarlo sin tocar tu configuración:

```sh
XDG_CONFIG_HOME="$HOME/nido/examples/themes/catppuccin" nido
```

Instalarlo (guarda antes tu configuración):

```sh
cp -r ~/.config/nido ~/.config/nido.antes-catppuccin
cp -r examples/themes/catppuccin/nido/. ~/.config/nido/
```

Para el desenfoque de la barra lateral hace falta un compositor con blur (en Hyprland,
`decoration:blur:enabled = true`); sin él se ve translúcido sin desenfocar.
