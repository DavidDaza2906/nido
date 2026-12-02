# Configuración de nido

nido se configura con archivos TOML en `~/.config/nido/` (o `$XDG_CONFIG_HOME/nido/`). **Todos
son opcionales**: lo que no escribas toma el valor por defecto, que viene compilado dentro del
binario. Los valores por defecto están en [`defaults/`](../defaults/), y también se imprimen con
`nido defaults config|keymap|menus|layout|theme`.

```text
~/.config/nido/
├── config.toml     comportamiento: vista, orden, terminal, miniaturas, plugins, lugares
├── keymap.toml     atajos de teclado y de mouse
├── layout.toml     qué partes tiene la ventana, columnas de la lista, barra de herramientas
├── menus.toml      menús contextuales
├── theme.toml      colores, medidas y fuente (lo suele generar matugen)
└── plugins/        un plugin por carpeta, con su init.lua (ver lua-api.md)
```

No existe un archivo `places` aparte: los lugares de la barra lateral son la lista `[[places]]`
de `config.toml` (ver [Lugares](#lugares)).

Para empezar, `nido config init` escribe en esa carpeta una copia de cada archivo con **todo
comentado** (no pisa los que ya existan); se descomenta solo lo que se quiere cambiar.

## Cómo se aplican los cambios

- **Recarga en vivo.** nido vigila la carpeta: al guardar un archivo se vuelve a leer y la
  ventana se actualiza sin reiniciar. `ctrl+shift+r` (`win.reload_config`) fuerza la recarga.
- **Un error nunca tumba la app.** Si un archivo tiene un problema (sintaxis, un tipo
  equivocado, una clave que no existe, un valor fuera de rango, una acción desconocida) nido
  muestra un aviso con el archivo y la línea, **rechaza ese archivo entero** y sigue con la
  última versión válida (o con los valores por defecto al arrancar). Nunca se aplica "la
  mitad" de un archivo.
- **Las claves desconocidas son un error**, para que un error de tipeo no pase en silencio
  (`zoomm = 3` se avisa).
- **Una clave que falta** toma su valor por defecto. En `keymap.toml` y `menus.toml` el
  comportamiento de las listas es distinto; se explica en cada sección.

---

## `config.toml`

### `[general]`

| Clave | Tipo | Por defecto | Qué hace |
|---|---|---|---|
| `default_view` | `"grid"` \| `"list"` | `"grid"` | vista de las carpetas nuevas: iconos o lista |
| `zoom` | entero 0…4 | `2` | tamaño de los iconos de la cuadrícula al abrir (ver `grid_icon` en el tema). Ctrl+rueda sobre la cuadrícula lo cambia de forma continua, de 24 a 256 px |
| `show_hidden` | booleano | `false` | mostrar archivos que empiezan con punto |
| `single_click` | booleano | `false` | abrir con un clic en vez de doble clic |
| `confirm_trash` | booleano | `false` | preguntar antes de mover a la papelera |
| `confirm_delete` | booleano | `true` | preguntar antes de borrar para siempre |
| `terminal` | lista de textos | `["kitty", "--directory", "{dir}"]` | programa y argumentos de `open.terminal`; `{dir}` se reemplaza por la carpeta. Necesita al menos el programa |
| `start_split` | booleano | `false` | abrir la ventana con la vista dividida |
| `width`, `height` | número ≥ 100 | `1060.0`, `680.0` | tamaño inicial de la ventana (píxeles lógicos) |
| `drag_same_fs` | `"move"` \| `"copy"` \| `"ask"` | `"move"` | qué hace arrastrar y soltar entre carpetas del **mismo disco** |
| `drag_other_fs` | `"move"` \| `"copy"` \| `"ask"` | `"copy"` | lo mismo hacia **otro disco** |
| `language` | texto | `""` | idioma de la interfaz: `en` (inglés) o `es` (español); vacío = el del sistema (`LC_ALL`, `LC_MESSAGES`, `LANG`), y cualquier otro idioma cae en inglés. Cambiarlo se aplica al recargar la configuración |
| `background_opacity` | número | `1.0` | opacidad del fondo de la ventana, 0.3…1, como `background_opacity` de kitty: menos de 1 deja ver lo de atrás; el texto y los iconos siguen opacos. Va aquí y no en `theme.toml` para que matugen no la pise al regenerar el tema |
| `inner_radius` | `"auto"` o número ≥ 0 | `"auto"` | radio de las esquinas del área de archivos. `"auto"` usa el de las ventanas de Hyprland (`decoration:rounding`) si nido corre en Hyprland, y si no 10. Wayland no dice el radio de las ventanas, así que en otros compositores se pone a mano |
| `sidebar_opacity` | número | `0.93` | opacidad de la barra lateral (0.3…1); con menos de 1 el compositor (Hyprland con blur) desenfoca lo que hay detrás. `1.0` la deja opaca |
| `pathbar` | `"top"` \| `"bottom"` \| `"hidden"` | (sin valor) | dónde va la barra de ruta: arriba en la cabecera, abajo junto al estado, u oculta como en Finder (`ctrl+l` sigue sirviendo para escribir una ruta). Sin valor manda `pathbar_position` de `layout.toml` |
| `scroll_speed` | número | `1.0` | multiplica lo que avanza la rueda del mouse o el touchpad (0.25…5): `2.0` es el doble de rápido |
| `icon_style` | `"nido"` \| `"theme"` | `"nido"` | estilo de iconos. `nido`, como la maqueta: los de la interfaz (barra lateral, barra de arriba, menús) son de [Lucide](https://lucide.dev), de trazo fino y teñidos con el tema; las carpetas se dibujan (con el color de `view.folder_color` si un plugin lo pone) y los archivos son una hoja con la extensión en una etiqueta de color. `theme` usa el tema de iconos para todo. Las miniaturas no cambian |
| `zoxide` | bool | `true` | si `zoxide` está instalado: en la barra de ruta, una palabra sin `/` sugiere las carpetas que recuerda (`nido` → `~/nido`) y Enter va a la primera, como `z nido`; cada carpeta que abres en nido se le avisa (`zoxide add`), así `cd` en la terminal también la conoce |

### `[general.sort]`

Orden inicial de las carpetas. **Las tres claves van juntas** (no tienen valor por defecto
individual): si pones `[general.sort]`, escribe `key`, `desc` y `folders_first`.

| Clave | Tipo | Por defecto | Qué hace |
|---|---|---|---|
| `key` | `"name"` \| `"size"` \| `"mtime"` \| `"kind"` \| `"extension"` \| `{ column = "plugin:<plugin>.<columna>" }` | `"name"` | por qué se ordena; lo último, por una columna de un plugin |
| `desc` | booleano | `false` | de mayor a menor |
| `folders_first` | booleano | `true` | las carpetas antes que los archivos |

### `[thumbnails]`

| Clave | Tipo | Por defecto | Qué hace |
|---|---|---|---|
| `enabled` | booleano | `true` | mostrar miniaturas |
| `max_file_mb` | entero | `40` | no hacer miniaturas de imágenes más grandes que esto (MB) |
| `video` | booleano | `true` | miniaturas de video |
| `local_only` | booleano | `true` | solo en discos locales (no en red ni MTP) |
| `folders` | booleano | `true` | apilar en el icono de cada carpeta sus tres imágenes más recientes (en la cuadrícula) |
| `mode` | `"saver"`, `"balanced"` o `"quality"` | `"balanced"` | memoria contra rapidez. `saver`: una imagen a la vez y la memoria se devuelve al sistema al terminar cada una (el menor pico). `balanced`: dos a la vez, también devolviéndola. `quality`: hasta 4 a la vez y sin devolverla (más rápido, pico más alto) |

### `[plugins]`

| Clave | Tipo | Por defecto | Qué hace |
|---|---|---|---|
| `disabled` | lista de textos | `[]` | nombres de carpeta de plugins que **no** se cargan |
| `call_timeout_ms` | entero > 0 | `200` | tiempo máximo de cada llamada a Lua antes de cortarla (ver `lua-api.md`) |

### Lugares

`[[places]]` define la barra lateral, en orden. **Si defines uno, defines la lista entera**:
reemplaza a los lugares por defecto (Inicio, Escritorio, Documentos, Descargas, Imágenes, Música,
Videos y Papelera; míralos con `nido defaults config`).

| Clave | Tipo | Por defecto | Qué hace |
|---|---|---|---|
| `label` | texto (no vacío) | obligatoria | lo que se muestra |
| `path` | texto (no vacío) | obligatoria | ruta absoluta o con `~`; `xdg:DOWNLOAD` (y `DESKTOP`, `DOCUMENTS`, `MUSIC`, `PICTURES`, `VIDEOS`, `TEMPLATES`, `PUBLICSHARE`) es la carpeta de usuario de `~/.config/user-dirs.dirs`, en el idioma de tu sistema (se puede seguir con `/sub`); `trash:` es la papelera; también valen direcciones de red como `smb://servidor/recurso` |
| `icon` | texto | ninguno | nombre de icono del tema |
| `hidden` | booleano | `false` | no mostrarlo en la barra lateral |

Los atajos `alt+1` … `alt+9` van a los primeros nueve lugares **visibles** (`nav.place` con
`index`).

### Ejemplos

Un `config.toml` mínimo, que solo cambia lo que importa:

```toml config.toml
[general]
default_view = "list"
show_hidden = true
single_click = true
terminal = ["foot", "--working-directory", "{dir}"]
drag_same_fs = "ask"

[general.sort]
key = "mtime"
desc = true
folders_first = true

[thumbnails]
max_file_mb = 10
video = false

[plugins]
disabled = ["lineas"]
call_timeout_ms = 300
```

Ordenar por una columna de un plugin:

```toml config.toml
[general.sort]
key = { column = "plugin:lineas.lineas" }
desc = true
folders_first = false
```

Una barra lateral propia (reemplaza a la de por defecto):

```toml config.toml
[[places]]
label = "Inicio"
path = "~"
icon = "user-home"

[[places]]
label = "Proyectos"
path = "~/proyectos"
icon = "folder-code"

[[places]]
label = "Servidor"
path = "smb://nas.local/compartido"
icon = "network-server"

[[places]]
label = "Papelera"
path = "trash:"
icon = "user-trash"
```

Clic derecho en un lugar o en un servidor de la sección Red → «Cambiar nombre…». El de un lugar
cambia su `label`; el de un servidor se guarda en la tabla `[server_names]`, por su dirección
(vacío = vuelve al nombre que da el sistema):

```toml
[server_names]
"sftp://server@192.168.2.18/" = "Homelab"
```

---

## `keymap.toml`

Cada atajo es un bloque `[[bind]]`. Lo que escribes **se suma por encima** de los atajos por
defecto (`nido defaults keymap`): si repites una combinación, gana la tuya.

| Clave | Tipo | Qué hace |
|---|---|---|
| `keys` | texto o lista de textos | la combinación (o varias para la misma acción). Obligatoria |
| `action` | texto | id de una acción (ver [Acciones](#acciones)) o `plugin:<plugin>.<acción>`. Obligatoria |
| `args` | tabla | argumentos de la acción, opcional: `args = { path = "~/Descargas" }` |
| `when` | `"list"` \| `"text"` \| `"dialog"` \| `"menu"` \| `"pick"` | dónde vale. Sin `when`, vale en `list` (el listado) |

Además, a nivel del archivo:

| Clave | Tipo | Por defecto | Qué hace |
|---|---|---|---|
| `unbind` | lista de textos | `[]` | combinaciones por defecto (y de plugins) que se quitan sin reemplazarlas |
| `inherit_defaults` | booleano | `true` | con `false` no se carga ninguno de los atajos por defecto: empiezas de cero |

### Teclado

`modificador+tecla`, con los modificadores `ctrl`, `shift`, `alt` y `super` (también se
aceptan `control`, `logo` y `meta`). Las teclas se reconocen **por su posición física en un
teclado US**: `ctrl+c` funciona igual en cualquier distribución.

Nombres de tecla: `a`…`z`, `0`…`9`, `f1`…`f24`, `return`, `escape`, `tab`, `backspace`,
`delete`, `insert`, `home`, `end`, `page_up`, `page_down`, `left`, `right`, `up`, `down`,
`space`, `minus`, `equal`, `comma`, `period`, `slash`, `backslash`, `semicolon`, `apostrophe`,
`grave`, `bracketleft`, `bracketright`, `menu`, `print`, y del teclado numérico `kp_0`…`kp_9`,
`kp_enter`, `kp_add`, `kp_subtract`, `kp_multiply`, `kp_divide`, `kp_decimal`. Se aceptan alias
como `enter`, `esc`, `del`, `pgup`, `pgdn`, y `+` o `plus` para la tecla `equal` (así
`ctrl++` es `ctrl+equal`).

### Mouse

`[modificadores+]mouse:<botón>[x2][@zona]`

- **Botones:** `left`, `right`, `middle`, `back`, `forward`, `wheelup`, `wheeldown`. `x2` es doble
  clic (`mouse:leftx2`); no existe para la rueda.
- **Zonas:** `entry` (una entrada del listado), `empty` (el espacio vacío), `header` (el
  encabezado de la lista), `sidebar`, `tab`, `pathbar`. Sin zona vale en cualquiera.
- El clic simple, `ctrl+clic`, `shift+clic`, el rectángulo elástico y el arrastre los maneja la
  interfaz directamente (dependen del movimiento) y no se configuran aquí.

### `when`

- `list`: el listado de archivos (por defecto).
- `text`: mientras se escribe en un campo de texto (los campos se quedan con las teclas que
  escriben, salvo las que tengan `when = "text"` explícito).
- `dialog`: con un diálogo abierto.
- `menu`: con un menú abierto.
- `pick`: en el modo diálogo de archivos (`nido --pick`). Si no hay atajo en `pick`, se busca en
  `list` (así funcionan las flechas, `ctrl+h`, etc.).

### Reglas

- Una combinación repetida **en el mismo contexto** dentro de tu archivo es un error (la segunda
  nunca se usaría).
- Una acción que no existe es un error (`acción desconocida`; mira `nido actions`). Las acciones
  de plugins (`plugin:…`) se aceptan siempre, existan o no todavía.
- Las capas, de mayor a menor prioridad: tu `keymap.toml`, los atajos de los plugins
  (`nido.keymap.bind`) y los de por defecto. `unbind` quita de las dos últimas.
- Escribir letras sin modificadores en el listado busca por nombre (`sel.type_ahead`); mientras
  hay algo escrito, `backspace` borra lo escrito en vez de subir de carpeta.

### Ejemplos

Cambiar y quitar atajos, y usar un argumento:

```toml keymap.toml
# Quitar los que no quiero.
unbind = ["f5", "ctrl+shift+t"]

# Un atajo con argumentos: ir a Descargas.
[[bind]]
keys = "ctrl+alt+d"
action = "nav.go"
args = { path = "~/Descargas" }

# Varias combinaciones para lo mismo, teclado y mouse.
[[bind]]
keys = ["ctrl+shift+f", "mouse:middle@empty"]
action = "nav.search"

# Ordenar por tamaño con un atajo.
[[bind]]
keys = "ctrl+alt+s"
action = "view.sort"
args = { key = "size", desc = true }

# Zoom con la rueda del mouse sin necesitar ctrl.
[[bind]]
keys = ["alt+mouse:wheelup", "ctrl+equal"]
action = "view.zoom_in"

# Solo en el diálogo de archivos.
[[bind]]
keys = "ctrl+return"
action = "pick.accept"
when = "pick"
```

Empezar de cero (solo existen los atajos que escribas):

```toml keymap.toml
inherit_defaults = false

[[bind]]
keys = ["return", "mouse:leftx2@entry"]
action = "nav.open"

[[bind]]
keys = ["down", "j"]
action = "sel.next"

[[bind]]
keys = ["up", "k"]
action = "sel.prev"

[[bind]]
keys = ["alt+up", "backspace"]
action = "nav.up"

[[bind]]
keys = "escape"
action = "win.escape"
when = "dialog"
```

---

## `layout.toml`

La ventana se arma así: arriba la cabecera (barra de herramientas y barra de ruta); debajo,
la barra lateral, las pestañas y uno o dos paneles de archivos, el panel de vista previa o de
información a la derecha, y la barra de estado abajo. Los separadores se arrastran con el
mouse.

| Clave | Tipo | Por defecto | Qué hace |
|---|---|---|---|
| `sidebar` | booleano | `true` | mostrar la barra lateral |
| `sidebar_width` | número > 0 | `250.0` | ancho de la barra lateral (se limita a 120…480) |
| `info_panel` | booleano | `false` | sin efecto (los detalles están en la vista previa, F11); se acepta por compatibilidad |
| `preview_panel` | booleano | `false` | panel de vista previa |
| `preview_width` | número > 0 | `320.0` | ancho del panel de vista previa (se limita a 160…900) |
| `pathbar` | `"crumbs"` \| `"text"` | `"crumbs"` | barra de ruta: migas clicables, o siempre un campo de texto |
| `pathbar_position` | `"bottom"` \| `"top"` \| `"hidden"` | `"bottom"` | dónde va la barra de ruta: abajo junto al estado (arriba queda el título de la carpeta), arriba en la cabecera, u oculta. `pathbar` de `config.toml` manda sobre esta |
| `sidebar_style` | `"inset"` \| `"floating"` \| `"unified"` | `"inset"` | cómo se dibuja la barra lateral: pegada al borde de la ventana con los archivos en una tarjeta; `unified` (Finder de macOS 27): de borde a borde, de vidrio, y el resto de la ventana con `bg` sin tarjeta; o `floating`: dos tarjetas redondeadas (`radius` + 4) con borde fino y sombra, separadas 8 px entre sí y del borde: la barra lateral, y la ventana con su barra superior, los archivos y la de abajo. Entre ellas se ve lo de atrás (la `background_image` del tema o el escritorio). Se aplica al abrir la ventana |
| `statusbar` | booleano | `true` | barra de estado (con la ruta abajo, sin ella queda la fila solo con la ruta) |
| `tabs` | `"auto"` \| `"always"` \| `"never"` | `"auto"` | mostrar las pestañas solo si hay más de una, siempre o nunca |
| `list_columns` | lista de `{ id, width }` | nombre, tamaño, fecha, tipo | columnas de la vista de lista, en orden. Necesita al menos una |
| `toolbar` | lista de `{ action, args?, icon?, label? }` | atrás, adelante, título, selector de vista, dividir, paleta de comandos, campo de búsqueda | botones de la barra de herramientas. `[]` = sin barra |

**Columnas.** `id` es una de las integradas, `name`, `size`, `mtime`, `kind` y `perms`, o una de
un plugin, `"plugin:<plugin>.<columna>"`. `width` es el ancho en píxeles lógicos; `0` ocupa lo
que sobra. No se puede repetir una columna ni poner un ancho negativo.

**Barra de herramientas.** Cada botón dispara una acción (con `args` si hace falta). `icon` es
un nombre de icono del tema; `label` reemplaza al título de la acción. Cuatro elementos especiales
no son botones:

- `{ action = "ui.title" }`: el nombre de la carpeta actual en negrita; ocupa lo que sobra (lo que
  va después queda a la derecha).
- `{ action = "ui.view" }`: el selector unido iconos | lista, con la vista actual resaltada.
- `{ action = "ui.search" }`: el campo «Buscar». Escribir busca en vivo dentro de la carpeta;
  borrar todo o escape vuelve a la carpeta. ctrl+f le da el foco.
- `{ action = "ui.spacer" }`: un hueco que ocupa lo que sobra.
- `{ action = "ui.nav" }`: atrás y adelante juntos en una cápsula (como Finder de macOS 27); cada mitad se atenúa si no hay a dónde ir.

### Ejemplo

```toml layout.toml
sidebar = true
sidebar_width = 240.0
preview_panel = true
preview_width = 400.0
pathbar = "text"
tabs = "always"

list_columns = [
  { id = "name", width = 0.0 },
  { id = "size", width = 80.0 },
  { id = "perms", width = 90.0 },
  { id = "mtime", width = 160.0 },
  { id = "plugin:lineas.lineas", width = 70.0 },
]

toolbar = [
  { action = "nav.back", icon = "go-previous" },
  { action = "nav.forward", icon = "go-next" },
  { action = "nav.up", icon = "go-up" },
  { action = "nav.go", args = { path = "~/Descargas" }, icon = "folder-download", label = "Descargas" },
  { action = "view.toggle_mode", icon = "view-grid" },
  { action = "pane.toggle_split", icon = "view-split-left-right" },
]
```

La columna `plugin:lineas.lineas` viene del plugin de ejemplo `lineas`
(`examples/plugins/lineas`); si el plugin no está, la columna queda vacía pero el archivo sigue
siendo válido.

---

## `menus.toml`

Seis menús contextuales: `file` (uno o varios archivos), `dir` (carpetas), `empty` (el espacio
vacío), `sidebar`, `tab` y `trash`. **Cada lista que escribas reemplaza entera** a la de por
defecto; las que no escribas quedan como están (`nido defaults menus`).

Cada entrada tiene **exactamente una** de estas formas:

| Forma | Qué es |
|---|---|
| `{ action = "ops.copy" }` | una acción. Opcionales: `label`, `icon`, `args` |
| `{ separator = true }` | una línea separadora |
| `{ label = "Abrir con", submenu = [ … ] }` | un submenú con más entradas |
| `{ special = "open_with" }` | entradas que se arman solas, ver abajo |

`special` puede ser:

- `open_with`: las aplicaciones que abren el tipo del archivo.
- `templates`: los archivos de la carpeta `~/Plantillas`, para crear archivos nuevos.
- `plugins`: lo que los plugins agregaron a ese menú con `nido.menu.add`.

Cualquier entrada puede llevar una condición `when`:

| Clave | Tipo | Qué hace |
|---|---|---|
| `mime` | lista de textos | tipos MIME o patrones (`"image/*"`); basta con que coincida uno, para todos los seleccionados |
| `count` | `"1"` \| `"many"` \| `"any"` | cuántos elementos seleccionados |
| `clipboard` | booleano | solo si el portapapeles tiene archivos |
| `writable` | booleano | solo en ubicaciones donde se puede escribir |
| `enabled` | booleano | `true`: la entrada aparece solo si su acción se puede usar ahora (si no, se ve atenuada) |

### Ejemplo

```toml menus.toml
file = [
  { action = "nav.open", label = "Abrir" },
  { label = "Abrir con", submenu = [{ special = "open_with" }, { separator = true }, { action = "open.with_dialog", label = "Otra aplicación…" }] },
  { separator = true },
  { action = "ops.copy" },
  { action = "ops.cut" },
  { action = "ops.copy_path", label = "Copiar ruta" },
  { action = "ops.rename", when = { count = "1" } },
  { action = "ops.extract", label = "Extraer aquí", when = { mime = ["application/zip", "application/x-tar"] } },
  { action = "ops.compress", label = "Comprimir como .tar.zst", args = { format = "tar.zst" } },
  { special = "plugins" },
  { separator = true },
  { action = "ops.trash" },
]

tab = [
  { action = "tab.new" },
  { action = "tab.close" },
]
```

---

## `theme.toml`

Colores, medidas y fuente. Lo normal es generarlo con matugen (ver [matugen.md](matugen.md)); se
recarga en vivo al cambiar. Todas las claves son opcionales. Los colores son `"#rrggbb"` o
`"#rrggbbaa"`. nido corrige solo los pares de colores con poco contraste y lo avisa.

### `[colors]`

| Clave | Por defecto | Para qué |
|---|---|---|
| `bg` | `#141318` | fondo del listado |
| `surface` | `#1c1b20` | barra lateral y barras |
| `surface_alt` | `#2a292f` | pestañas inactivas y campos |
| `fg` | `#e6e1e9` | texto |
| `fg_dim` | `#a09ca6` | texto secundario (tamaño, fecha) |
| `accent` | `#cbbeff` | foco, enlaces, barra de progreso |
| `accent_fg` | `#32285f` | texto sobre `accent` |
| `selection` | `#4a4078` | fondo de lo seleccionado |
| `selection_fg` | `#e7deff` | texto de lo seleccionado |
| `hover` | `#ffffff14` | fondo bajo el puntero |
| `border` | `#48454e` | bordes |
| `danger` | `#ffb4ab` | errores y acciones destructivas |
| `warning` | `#e8c26b` | avisos |
| `success` | `#9fd49b` | éxito |
| `shadow` | `#00000066` | sombras |
| `folder` | (sin valor) | color de las carpetas; sin él son neutras. Un plugin con `view.folder_color` lo pisa |
| `sidebar_selection` | (sin valor) | fondo del lugar seleccionado en la barra lateral; sin él, `accent` con alpha 56 (≈ 22 %) |
| `toolbar` | (sin valor) | fondo de la barra superior (y la de abajo) con `sidebar_style = "unified"` o `"floating"`; sin él, `bg`, del mismo color que los archivos |
| `page` | (sin valor) | color de las hojas de los iconos de archivo (`icon_style = "nido"`); sin él, blanco |

### `[metrics]`

| Clave | Tipo | Por defecto | Para qué |
|---|---|---|---|
| `radius` | número | `10.0` | bordes redondeados de paneles y botones |
| `radius_small` | número | `6.0` | elementos de lista |
| `padding` | número | `8.0` | relleno |
| `gap` | número | `6.0` | separación entre elementos |
| `row_height` | número > 0 | `28.0` | alto de fila de la vista de lista |
| `sidebar_row_height` | número > 0 | `30.0` | alto de fila de la barra lateral |
| `grid_icon` | 5 números > 0 | `[32.0, 48.0, 64.0, 96.0, 128.0]` | lado del icono de la cuadrícula para el zoom 0…4 |
| `list_icon` | número > 0 | `20.0` | lado del icono en la lista |
| `border_width` | número | `1.0` | grosor de los bordes |

### `[font]`

| Clave | Tipo | Por defecto | Para qué |
|---|---|---|---|
| `family` | texto | `"Noto Sans"` | cualquier familia de fontconfig |
| `size` | número > 0 | `13.0` | tamaño normal |
| `size_small` | número > 0 | `11.0` | tamaño pequeño |
| `monospace` | texto | `"monospace"` | fuente de ancho fijo (vista previa de código) |
| `files` | lista | `[]` | archivos de fuente (.ttf/.otf) que trae el tema, relativos a la carpeta de la configuración; los de la carpeta `fonts/` se cargan solos. Así un tema puede usar una letra que no está instalada |

### `[effects]`

Opcional: lo que va más allá de colores planos. El tema [`aero`](../examples/themes/aero/) usa
todo.

| Clave | Tipo | Por defecto | Para qué |
|---|---|---|---|
| `gloss` | booleano | `false` | brillo de vidrio (Frutiger Aero): la mitad de arriba de los botones, la barra superior y la selección lleva un reflejo blanco y un borde de luz |
| `toolbar_gradient` | `["#arriba", "#abajo"]` | (sin valor) | degradado vertical de la barra superior (y la de abajo) con `sidebar_style = "unified"` o `"floating"` |
| `sidebar_gradient` | `["#arriba", "#abajo"]` | (sin valor) | degradado vertical de la barra lateral |
| `background_image` | texto | (sin valor) | imagen (png, jpeg, webp) detrás de toda la ventana, cubriéndola; relativa a la carpeta de la configuración, o con `~/`. Los colores con alpha (`bg = "#ffffff52"`) son vidrio sobre ella. No depende del compositor |
| `frame` | color | (sin valor) | marco ornamental de las tarjetas con `sidebar_style = "floating"`: un filete biselado de este color, otro fino por dentro y un rombo en cada esquina; también un filete bajo la barra superior y sobre la de abajo; con marco, los controles de la barra (navegación, vistas, búsqueda, ruta y botones) van como placas en relieve con borde de este color, hundidos los campos y encendida en rojo la opción elegida |
| `frame_gem` | color | (sin valor) | una gema engastada en cada rombo del marco |
| `frame_corner` | texto | (sin valor) | png con alpha del ornamento de la esquina de arriba a la izquierda; nido lo refleja para las otras tres y reemplaza los rombos. Relativo a la carpeta de la configuración |
| `frame_corner_size` | número | `48` | lado del ornamento de esquina en px lógicos |
| `folder_image` | texto | (sin valor) | png que reemplaza el dibujo de las carpetas |
| `page_image` | texto | (sin valor) | png que reemplaza la hoja de los iconos de archivo; la etiqueta de la extensión va encima |
| `toolbar_image` | texto | (sin valor) | textura de la barra superior y la de estado (cubre y se recorta) |
| `sidebar_image` | texto | (sin valor) | textura del panel lateral |
| `slots` | booleano | `false` | en la cuadrícula, cada icono va en una ranura hundida, como un inventario; la elegida se enciende con `accent` |

### Ejemplo

```toml theme.toml
[colors]
bg = "#fbf8fd"
surface = "#f4eff7"
fg = "#1c1b20"
accent = "#6750a4"
accent_fg = "#ffffff"
selection = "#e8def8"
selection_fg = "#1d192b"
hover = "#00000014"

[metrics]
radius = 12.0
row_height = 32.0
grid_icon = [32.0, 48.0, 72.0, 96.0, 144.0]

[font]
family = "Inter"
size = 14.0
monospace = "JetBrains Mono"
```

---

## Acciones

Todo lo que se puede hacer en nido es una **acción**: un atajo, un clic, un botón, una entrada
de menú, la paleta de comandos (`ctrl+p`) y los plugins solo disparan acciones. `nido actions`
imprime la lista de ids integrados; esta tabla los documenta todos. Las acciones de plugins se
llaman `plugin:<plugin>.<id>`.

Los argumentos van en `args = { … }` de un atajo, de una entrada de menú o de un botón de la
barra. Las acciones **atenuadas** en un menú son las que no se pueden ejecutar ahora.

**Argumentos de destino.** Cuando una acción sale de un clic o de un menú, la interfaz agrega
sola de dónde vino: `pane` (panel), `entry` o `entries` (entradas), `device` (dispositivo),
`tab` (pestaña), `place` (índice del lugar en `[[places]]`, empezando en 0) y `path`/`paths`
(rutas). Todas las acciones los aceptan; en un atajo normal casi nunca hace falta escribirlos.
Sin ellos, la acción actúa sobre el panel con el foco y su selección (o el cursor).

### Navegar

| Acción | Qué hace | Argumentos |
|---|---|---|
| `nav.up` | subir una carpeta | |
| `nav.back` | atrás en el historial | |
| `nav.forward` | adelante en el historial | |
| `nav.home` | ir a la carpeta personal | |
| `nav.go` | ir a una ruta | `path` (obligatorio): ruta absoluta o con `~`, `trash:` o una dirección de red |
| `nav.open` | abrir lo del cursor o la selección: entra a las carpetas, abre los archivos | `entry` (opcional) |
| `nav.open_new_tab` | abrir la carpeta en una pestaña nueva | `entry` (opcional) |
| `nav.open_new_window` | abrir la carpeta en una ventana nueva | |
| `nav.refresh` | volver a listar conservando la selección | |
| `nav.edit_path` | pasar la barra de ruta a modo texto | `on` (booleano, opcional; sin él alterna) |
| `nav.trash` | ir a la papelera | |
| `nav.search` | buscar dentro de la carpeta actual | `query` (texto, opcional) |
| `nav.place` | ir a un lugar de la barra lateral | `index` (1…9, cuenta solo los lugares visibles) o `place` (posición en `[[places]]`, desde 0) |

### Selección y cursor

| Acción | Qué hace | Argumentos |
|---|---|---|
| `sel.all` | seleccionar todo | |
| `sel.none` | quitar la selección | |
| `sel.invert` | invertir la selección | |
| `sel.set` | seleccionar solo una entrada | `entry` |
| `sel.toggle` | alternar una entrada | `entry` (opcional; sin él, la del cursor) |
| `sel.range` | seleccionar desde el ancla hasta una entrada | `entry` |
| `sel.rect` | seleccionar varias entradas (rectángulo elástico) | `entries`, `add` (booleano: sumar a la selección) |
| `sel.next`, `sel.prev` | mover el cursor abajo / arriba | `step` (entero > 0, por defecto 1) |
| `sel.left`, `sel.right` | mover el cursor a los lados (solo cuadrícula) | `step` |
| `sel.page_down`, `sel.page_up` | una página abajo / arriba | `page` (entero > 0, por defecto 10) |
| `sel.first`, `sel.last` | ir a la primera / última entrada | |
| `sel.extend_next`, `sel.extend_prev` | extender la selección abajo / arriba | `step` |
| `sel.type_ahead` | saltar a la entrada que empieza con un texto | `text` (obligatorio) |

### Operaciones con archivos

| Acción | Qué hace | Argumentos |
|---|---|---|
| `ops.copy` | copiar al portapapeles | |
| `ops.cut` | cortar al portapapeles | |
| `ops.paste` | pegar | `path` (opcional: pegar dentro de esa carpeta) |
| `ops.paste_link` | pegar como enlaces | `path` (opcional) |
| `ops.copy_path` | copiar la ruta como texto | |
| `ops.trash` | mover a la papelera | `confirmed` (booleano, para saltarse la pregunta de `confirm_trash`) |
| `ops.delete` | borrar para siempre (en la papelera, borra de ahí) | `confirmed` (booleano, para saltarse la pregunta de `confirm_delete`) |
| `ops.rename` | renombrar | `name` (opcional: sin él abre el diálogo) |
| `ops.rename_many` | renombrar varias entradas a la vez | `names` (lista: un nombre nuevo por entrada; sin ella abre el diálogo) |
| `ops.mkdir` | crear una carpeta | `name` (opcional: sin él abre el diálogo) |
| `ops.touch` | crear un archivo vacío | `name`, `template` (ruta de una plantilla; sin `name` usa su nombre) |
| `ops.duplicate` | duplicar en la misma carpeta | |
| `vault.new` | crear una bóveda cifrada (carpeta con contraseña, con `gocryptfs`) en la carpeta actual | |
| `vault.create` | crear la bóveda pedida en su diálogo | `name`, `passphrase` |
| `vault.unlock` | abrir la bóveda de su diálogo de contraseña | `passphrase` |
| `vault.close` | cerrar la bóveda abierta donde estás: su contenido vuelve a quedar ilegible | |
| `ops.hide` | ocultar lo elegido (lo anota en el `.hidden` de su carpeta, como Nautilus y Dolphin; no renombra) | |
| `ops.unhide` | dejar de ocultar lo anotado en `.hidden` | |
| `ops.undo` | deshacer la última operación | `job` (opcional) |
| `ops.extract` | extraer los archivos comprimidos seleccionados | `dest` (carpeta; por defecto, la de cada archivo) |
| `ops.compress` | comprimir lo seleccionado | `dest` (ruta del archivo), `format` (`zip`, `7z`, `tar`, `tar.gz`, `tar.xz`, `tar.bz2`, `tar.zst`). Sin `dest` ni `format` abre el diálogo |
| `ops.restore` | restaurar desde la papelera | |
| `ops.empty_trash` | vaciar la papelera | |
| `ops.folder_color` | color propio de las carpetas elegidas (menú contextual → «Color»). Se guarda en `colores.toml`, junto a la configuración, por ruta absoluta; sigue a la carpeta si nido la renombra o la mueve, y las que ya no existen se descartan al abrir nido. Pesa más que `view.folder_color` y que el `folder` del tema | `color`: `"#rrggbb"` o vacío (quita el color); `path`/`paths` (opcional; sin ellos, las carpetas elegidas) |
| `ops.drop` | soltar elementos (lo usa arrastrar y soltar) | `paths`, `uris`, `dest`, `action` (`copy`, `move`, `link` o `ask`; por defecto según `drag_same_fs`/`drag_other_fs`) |
| `ops.answer_conflict` | responder a un conflicto de nombres (lo usa el diálogo) | `job`, `answer` (`replace`, `skip`, `rename`, `keep_both`, `merge`, `cancel`), `name` (con `rename`), `all` (booleano) |
| `ops.cancel_job` | cancelar un trabajo en curso | `job` |

### Abrir

| Acción | Qué hace | Argumentos |
|---|---|---|
| `open.default` | abrir con la aplicación predeterminada | `paths` (opcional) |
| `open.with` | abrir con una aplicación | `app` (id de la aplicación; sin él abre el diálogo), `set_default` (booleano: dejarla como predeterminada para ese tipo) |
| `open.with_dialog` | elegir la aplicación en un diálogo | `mime` (opcional: fuerza el tipo; `*` = todas) |
| `open.terminal` | abrir la terminal (`general.terminal`) en la carpeta | `path` (opcional) |
| `open.properties` | propiedades de lo seleccionado, o de la carpeta si no hay nada | |

### Vista

| Acción | Qué hace | Argumentos |
|---|---|---|
| `view.grid` | vista de iconos | |
| `view.list` | vista de lista | |
| `view.toggle_mode` | alternar entre iconos y lista | |
| `view.zoom_in`, `view.zoom_out` | acercar / alejar la cuadrícula: un nivel (`grid_icon`) y, pasado el 4, 192 y 256 px | |
| `view.zoom_reset` | zoom normal | |
| `view.set_icon_size` | lado del icono de la cuadrícula, continuo (lo manda ctrl+rueda sobre la cuadrícula, con una animación corta) | `size` (px, 24…256), `zoom` (nivel 0…4 que le toca, para la letra) |
| `view.folder_color` | color de los iconos de carpeta (lo usa el plugin de ejemplo `carpetas-color`) | `color`: `"#rrggbb"`, `"accent"` (el del tema; lo sigue si cambia) o vacío (el del tema de iconos) |
| `view.toggle_hidden` | mostrar u ocultar los archivos ocultos | |
| `view.sort` | ordenar | `key` (obligatorio: `name`, `size`, `mtime`, `kind`, `extension` o el id de una columna de plugin), `desc` (booleano; sin él, repetir la misma clave invierte el sentido) |
| `view.sort_desc` | alternar el orden descendente | `on` (booleano, opcional) |
| `view.toggle_folders_first` | carpetas primero, sí o no | |
| `view.toggle_sidebar` | mostrar u ocultar la barra lateral | |
| `view.toggle_preview` | mostrar u ocultar el panel de vista previa | |
| `view.filter` | filtrar el listado por nombre | `text` (obligatorio) |
| `view.scroll` | desplazar la vista | `dy` (número, obligatorio) |
| `view.column_width` | cambiar el ancho de una columna de la lista | `column` (id), `width` (≥ 0; `0` = flexible) |
| `view.toggle_column` | agregar o quitar una columna de la lista (la de nombre no se quita; si se quita la columna por la que se ordena, el orden vuelve al nombre) | `column` (id) |

### Pestañas

| Acción | Qué hace | Argumentos |
|---|---|---|
| `tab.new` | pestaña nueva | `path` (opcional; por defecto, la carpeta actual) |
| `tab.close` | cerrar la pestaña (la última cierra la ventana) | `tab` (opcional) |
| `tab.next`, `tab.prev` | pestaña siguiente / anterior | |
| `tab.reopen` | reabrir la última pestaña cerrada | |
| `tab.goto` | ir a una pestaña por número o por id | `n` (1…8; `9` es la última) o `tab` (id; gana sobre `n`) |
| `tab.move_left`, `tab.move_right` | mover la pestaña | `tab` (opcional) |
| `tab.move_to` | mover la pestaña a una posición (la activa no cambia) | `tab` (opcional), `to` (posición) |
| `tab.to_pane` | llevar el panel de una pestaña a la pestaña activa, como panel izquierdo o derecho | `tab`, `pane` o `side` (`left` / `right`) |

### Paneles (vista dividida)

| Acción | Qué hace | Argumentos |
|---|---|---|
| `pane.toggle_split` | activar o quitar la vista dividida | |
| `pane.focus` | dar el foco a un panel | `pane` |
| `pane.focus_other` | pasar el foco al otro panel | |
| `pane.copy_to_other` | copiar lo seleccionado al otro panel | |
| `pane.move_to_other` | mover lo seleccionado al otro panel | |
| `pane.swap` | intercambiar los dos paneles | |
| `pane.set_ratio` | proporción de la vista dividida (solo con dos paneles) | `ratio` (0.1…0.9) |

### Barra lateral

| Acción | Qué hace | Argumentos |
|---|---|---|
| `sidebar.toggle_section` | plegar o desplegar una sección | `section`, `on` (booleano opcional: `true` pliega, `false` despliega; sin él alterna) |
| `sidebar.move_place` | cambiar el orden de un lugar (se guarda en el estado de la sesión) | `place`, `before` (opcional; sin él va al final) |
| `sidebar.hide_place` | ocultar o mostrar un lugar; se guarda como `hidden` en `config.toml` sin tocar el resto del archivo (si no definías lugares, se escribe la lista entera). Para volver a mostrarlo: clic derecho en la barra lateral → «Mostrar lugares ocultos», o `hidden = false` | `place`, `on` (booleano opcional; sin él alterna) |
| `sidebar.show_hidden` | vuelve a mostrar todos los lugares ocultos (y lo guarda en `config.toml`) | — |
| `sidebar.rename` | abre «Cambiar nombre» para un lugar o un servidor de la barra lateral | `place` o `device` |
| `sidebar.set_name` | pone el nombre: en un lugar cambia su `label`; en un servidor lo guarda en `[server_names]` (vacío = el nombre de siempre) | `place` o `url`, `name` |
| `sidebar.pin` | fija carpetas en la barra lateral (menú contextual de una carpeta → «Fijar en la barra lateral»): se agregan al final de los lugares y se guardan en `config.toml`; las que ya son un lugar no se repiten | `path`/`paths` (opcional; sin ellos, las carpetas elegidas) |
| `sidebar.unpin` | quita de la barra lateral (y de `config.toml`) un lugar agregado; los de fábrica solo se pueden ocultar | `place` |

### Ventana

| Acción | Qué hace | Argumentos |
|---|---|---|
| `win.new` | ventana nueva | |
| `win.close` | cerrar la ventana | |
| `win.palette` | paleta de comandos | |
| `win.context_menu` | abrir el menú contextual en el cursor | `empty` (booleano: menú del espacio vacío), `x`, `y` (posición) |
| `win.escape` | cerrar o cancelar: menú, diálogo o filtro, en ese orden | |
| `win.reload_config` | volver a leer la configuración | |
| `win.help` | ayuda y lista de atajos | |

### Dispositivos y red

| Acción | Qué hace | Argumentos |
|---|---|---|
| `dev.mount` | montar un dispositivo | `device` |
| `dev.unlock` | desbloquear un dispositivo cifrado | `device`, `passphrase` |
| `dev.unmount` | desmontar | `device` |
| `dev.eject` | expulsar | `device` |
| `dev.connect` | conectar a un servidor | `url` (opcional; sin ella abre el diálogo) |

### Diálogo de archivos (`nido --pick`)

| Acción | Qué hace | Argumentos |
|---|---|---|
| `pick.accept` | aceptar la selección (o entrar a la carpeta del cursor) | `name` (lo escrito, en modo guardar), `confirmed` (booleano, tras confirmar sobrescribir) |
| `pick.cancel` | cancelar | |
| `pick.filter` | cambiar el filtro de tipos | `index` (posición del filtro, desde 0) |

---

## Dónde está lo demás

- Escribir plugins: [lua-api.md](lua-api.md).
- Tema con matugen: [matugen.md](matugen.md).
- Plugins de ejemplo: [`examples/plugins/`](../examples/plugins/).
