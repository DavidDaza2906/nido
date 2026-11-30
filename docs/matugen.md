# Tema de nido con matugen

nido lee sus colores de `~/.config/nido/theme.toml`. Ese archivo lo genera matugen a partir de
`templates/nido-theme.toml` (este repo). Probado con matugen 4.2.0.

## Qué agregar al config de matugen

En `~/.config/matugen/config.toml`:

```toml
[templates.nido]
input_path = '~/nido/templates/nido-theme.toml'
output_path = '~/.config/nido/theme.toml'
```

No hace falta `post_hook`: nido vigila el archivo (ver «Recarga en vivo»). Si la carpeta
`~/.config/nido` no existe, créala una vez (`mkdir -p ~/.config/nido`).

## Variables que usa la plantilla

Todas son `colors.<rol>.default.hex`, con `default` siguiendo el modo (`-m dark` / `-m light`):

| Clave de nido | Variable de matugen |
|---|---|
| `bg` | `surface` |
| `surface` | `surface_container_low` |
| `surface_alt` | `surface_container_high` |
| `fg` | `on_surface` |
| `fg_dim` | `on_surface_variant` |
| `accent` / `accent_fg` | `primary` / `on_primary` |
| `selection` / `selection_fg` | `primary_container` / `on_primary_container` |
| `hover` | `on_surface` + alfa `14` (8 %) |
| `border` | `outline_variant` |
| `danger` | `error` |
| `warning` | `tertiary` |
| `success` | `secondary` |
| `shadow` | `shadow` + alfa `66` |

La plantilla solo trae `[colors]`; `[metrics]` y `[font]` salen de los valores por defecto (o
puedes añadirlos a mano en la plantilla, p. ej. `[font]\nfamily = "Inter"`).

## Claro y oscuro

matugen decide por modo: `matugen color hex "#6750a4" -m light` (o `-m dark`) genera la variante
correspondiente con la misma plantilla. nido detecta la variante con `Theme::is_dark()`.
Sin matugen, `Theme::variant(Variant::Light | Variant::Dark)` da una paleta base de cada una.

## Contraste mínimo

Con `Theme::load_file` / `Theme::from_toml_fixed` nido corrige automáticamente los pares con poco
contraste (texto 4.5:1, texto secundario y colores de estado 3:1) moviendo el color de primer
plano hacia blanco o negro, y devuelve una línea por corrección. La ventana debe mostrarlas como
`Notice` de nivel Warning. `Theme::contrast_warnings()` sigue disponible para auditar sin corregir.

## Recarga en vivo (ola 3)

1. matugen reescribe `~/.config/nido/theme.toml`.
2. El `Watcher` de `nido-config` emite `Event::ConfigReloaded { file: ConfigFile::Theme }`.
3. El binario llama `Theme::load_file(path)`. Si es `Ok((tema, avisos))`, reemplaza el tema de
   la ventana, invalida cachés de pintura y redibuja; los `avisos` van como `Notice`. Si es
   `Err`, manda `Event::ConfigError` y conserva el último tema válido.

## Probar a mano sin tocar tu configuración

```sh
cat > /tmp/nido-mt.toml <<EOF
[config]
[templates.nido]
input_path = '$PWD/templates/nido-theme.toml'
output_path = '/tmp/nido-theme.toml'
EOF
matugen -c /tmp/nido-mt.toml color hex "#6750a4" -m dark
```

El test `crates/nido-theme/tests/plantilla.rs` hace esto mismo (en un directorio temporal) para
42 combinaciones de semilla, modo y esquema, si matugen está instalado.

## Carpetas del color del tema (opcional)

El plugin de ejemplo `examples/plugins/carpetas-color` tiñe los iconos de carpeta con el color
`accent` del tema: con esta plantilla, las carpetas cambian de color junto con el fondo de
pantalla. Para usarlo:

```sh
mkdir -p ~/.config/nido/plugins
cp -r ~/nido/examples/plugins/carpetas-color ~/.config/nido/plugins/
```

Sin el plugin, las carpetas quedan del color del tema de iconos.
