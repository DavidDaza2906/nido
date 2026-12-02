# gruvbox: nido como una terminal con Gruvbox

Un tema completo, no solo colores:

- **Colores** (`nido/theme.toml`): Gruvbox oscuro de contraste duro, acento yellow, carpetas
  yellow oscuro y la selección bg2 de vim.
- **Forma**: sin esquinas redondas en nada (`radius = 0`, `inner_radius = 0`), sin sombras ni
  vidrio, y toda la interfaz en JetBrains Mono.
- **Distribución** (`nido/layout.toml`): barra lateral unificada, ruta arriba, barra de estado y
  la lista con columnas como `ls -l`: permisos, tamaño, fecha y nombre.
- **Plugin** (`nido/plugins/gruvbox`): atajos de vim/ranger (`j`/`k` moverse, `h` subir, `l`
  abrir, `g`/`G` primero y último, `y`/`p` copiar y pegar, `D` papelera, `z` ocultos) y las
  columnas «Perms» (`drwxr-xr-x`) y «Modified» (`2026-12-02 11:38`). Las letras con atajo dejan
  de servir para la búsqueda por tipeo.

Probarlo sin tocar tu configuración:

```sh
XDG_CONFIG_HOME="$HOME/nido/examples/themes/gruvbox" nido
```

Instalarlo (guarda antes tu configuración):

```sh
cp -r ~/.config/nido ~/.config/nido.antes-gruvbox
cp -r examples/themes/gruvbox/nido/. ~/.config/nido/
```

Las esquinas de la ventana misma las pone el compositor. En Hyprland, para que nido también
salga cuadrado por fuera:

```lua
hl.window_rule({ match = { class = "nido" }, rounding = 0 })
```
