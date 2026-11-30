# nido

Explorador de archivos para Wayland, escrito en Rust y **sin toolkit**: dibuja él mismo, por
software, en memoria compartida. Pesa pocos MB, no gasta CPU cuando está quieto, se maneja igual
de bien con mouse que con teclado y se personaliza entero con archivos TOML y plugins en Lua.

![nido con vista dividida y pestañas](docs/shots/ola-3/W3-3-app-split-foco-derecha.png)

- **Pestañas y vista dividida** (dos paneles), con copiar y mover de un panel al otro.
- **Cuadrícula con miniaturas o lista con columnas**, con zoom, orden y filtro.
- **Barra lateral** con lugares, discos, teléfonos y servidores de red (udisks2 y gvfs).
- **Panel de vista previa**: imágenes, texto con resaltado, Markdown, carpetas y tablas.
- **Portapapeles, arrastrar y soltar y papelera** estándar de freedesktop.org, compartidos con
  las demás aplicaciones.
- **Operaciones en segundo plano** con panel de trabajos, conflictos de nombres, deshacer,
  renombrar varios, comprimir y extraer.
- **Menús contextuales y atajos totalmente configurables**; todo lo que hace nido es una
  *acción* que se puede poner en un atajo, un menú, un botón o un plugin.
- **Diálogo de archivos** para las demás aplicaciones (`xdg-desktop-portal`) y `nido --pick`
  para scripts.
- **Plugins en Lua**: acciones, atajos, entradas de menú, columnas, vistas previas.

| Menú contextual | Vista previa de Markdown |
|---|---|
| ![menú contextual](docs/shots/ola-3/W3-7-menu-archivo.png) | ![vista previa](docs/shots/ola-3/W3-8-app-markdown.png) |

## Compilar y correr

Necesitas Rust 1.89 o más nuevo y, como bibliotecas del sistema, **LuaJIT** (con `pkg-config`:
paquete `luajit`) y un compositor **Wayland**. Para los discos y la red, `udisks2` y `gvfs` (y
`gvfs-mtp` para teléfonos y cámaras); sin ellos, esas partes avisan y el resto funciona.

```sh
cargo build --release -p nido      # deja el binario en target/release/nido
target/release/nido                # una ventana en la carpeta actual
target/release/nido ~ ~/Descargas  # una pestaña por carpeta
```

Instalar en el sistema (stow, atajos del compositor, `mimeapps.list`, portal) está en
[`docs/instalar.md`](docs/instalar.md). Para probar sin instalar nada basta con correr el
binario desde `target/release/`.

### Línea de comandos

```text
nido [CARPETA…]                         una ventana, una pestaña por carpeta
nido --pick open|save|dir [opciones]    diálogo para scripts: imprime las rutas elegidas
     [--multiple] [--title T] [--name N] [CARPETA]
nido --portal                           backend del portal de archivos y de FileManager1
nido actions                            lista las acciones integradas
nido defaults <archivo>                 imprime un archivo de configuración por defecto
                                        (config, keymap, menus, layout o theme)
nido config init                        escribe ejemplos comentados en ~/.config/nido
nido shot --dir D -o x.png              dibuja la ventana a un PNG, sin Wayland
nido --version
```

Para desarrollar: `./check.sh` corre formato, clippy, tests y el presupuesto de tamaño del
binario. `RUST_LOG=nido=debug nido` muestra el log.

## Atajos principales

Son los de por defecto; `F1` (`win.help`) los muestra dentro de nido y `ctrl+p` abre la paleta
de comandos con todas las acciones. Se cambian en `keymap.toml` (ver
[`docs/config.md`](docs/config.md#keymaptoml)). Las letras sin modificadores, en el listado,
buscan por nombre.

| Atajo | Acción | Qué hace |
|---|---|---|
| `alt+up` | `nav.up` | subir una carpeta (también `backspace`) |
| `alt+left` | `nav.back` | atrás (también el botón lateral del mouse) |
| `alt+right` | `nav.forward` | adelante |
| `alt+home` | `nav.home` | carpeta personal |
| `return` | `nav.open` | abrir (también doble clic) |
| `ctrl+return` | `nav.open_new_tab` | abrir en pestaña nueva (también clic medio) |
| `ctrl+l` | `nav.edit_path` | escribir la ruta |
| `ctrl+f` | `nav.search` | buscar en la carpeta |
| `alt+1` | `nav.place` | ir al primer lugar de la barra lateral (`alt+2` … `alt+9`, los siguientes) |
| `f5` | `nav.refresh` | actualizar (también `ctrl+r`) |
| `ctrl+a` | `sel.all` | seleccionar todo |
| `ctrl+i` | `sel.invert` | invertir la selección |
| `ctrl+c` | `ops.copy` | copiar |
| `ctrl+x` | `ops.cut` | cortar |
| `ctrl+v` | `ops.paste` | pegar |
| `ctrl+shift+c` | `ops.copy_path` | copiar la ruta como texto |
| `delete` | `ops.trash` | mover a la papelera |
| `shift+delete` | `ops.delete` | borrar para siempre |
| `f2` | `ops.rename` | renombrar |
| `ctrl+shift+n` | `ops.mkdir` | carpeta nueva |
| `ctrl+alt+n` | `ops.touch` | archivo nuevo |
| `ctrl+d` | `ops.duplicate` | duplicar |
| `ctrl+z` | `ops.undo` | deshacer |
| `f4` | `open.terminal` | abrir una terminal aquí |
| `ctrl+shift+o` | `open.with_dialog` | abrir con otra aplicación |
| `alt+return` | `open.properties` | propiedades |
| `ctrl+h` | `view.toggle_hidden` | mostrar u ocultar los archivos ocultos (también `alt+period`) |
| `ctrl+1` | `view.grid` | vista de iconos |
| `ctrl+2` | `view.list` | vista de lista |
| `ctrl+equal` | `view.zoom_in` | acercar (`ctrl+minus` aleja, `ctrl+0` restablece; también `ctrl` y la rueda) |
| `f9` | `view.toggle_sidebar` | barra lateral |
| `f11` | `view.toggle_preview` | panel de vista previa |
| `ctrl+shift+i` | `view.toggle_info` | panel de información |
| `ctrl+t` | `tab.new` | pestaña nueva |
| `ctrl+w` | `tab.close` | cerrar la pestaña |
| `ctrl+tab` | `tab.next` | pestaña siguiente (`ctrl+shift+tab` la anterior) |
| `ctrl+shift+t` | `tab.reopen` | reabrir la última pestaña cerrada |
| `f3` | `pane.toggle_split` | vista dividida |
| `tab` | `pane.focus_other` | pasar el foco al otro panel |
| `f7` | `pane.copy_to_other` | copiar al otro panel |
| `f8` | `pane.move_to_other` | mover al otro panel |
| `ctrl+n` | `win.new` | ventana nueva |
| `ctrl+q` | `win.close` | cerrar la ventana |
| `ctrl+p` | `win.palette` | paleta de comandos |
| `f1` | `win.help` | ayuda y atajos |
| `ctrl+shift+r` | `win.reload_config` | recargar la configuración |
| `escape` | `win.escape` | cerrar menú, diálogo o filtro |

Con el mouse: clic derecho abre el menú contextual (sobre un archivo, una carpeta, el espacio
vacío, la barra lateral o una pestaña), clic medio sobre una carpeta la abre en una pestaña
nueva, arrastrar con el botón izquierdo en un espacio vacío dibuja el rectángulo de selección, y
arrastrar archivos los copia o mueve (configurable con `drag_same_fs` y `drag_other_fs`).

## Cómo se configura

Todo es opcional y está en `~/.config/nido/` (o `$XDG_CONFIG_HOME/nido/`). Lo que no escribas
toma el valor por defecto. Los cambios se aplican **en vivo** al guardar el archivo, y un error
nunca tumba la app: nido avisa con el archivo y la línea y se queda con la última versión
válida.

| Archivo | Qué configura |
|---|---|
| `config.toml` | vista inicial, orden, archivos ocultos, un clic, terminal, miniaturas, plugins, lugares de la barra lateral |
| `keymap.toml` | atajos de teclado y de mouse |
| `layout.toml` | partes de la ventana, columnas de la lista, barra de herramientas |
| `menus.toml` | menús contextuales |
| `theme.toml` | colores, medidas y fuente; lo genera [matugen](docs/matugen.md) |
| `plugins/<nombre>/init.lua` | plugins en Lua |

```sh
nido config init      # copia comentada de los valores por defecto en ~/.config/nido
nido defaults keymap  # imprime los atajos por defecto
nido actions          # lista las acciones disponibles
```

Cada clave, con su tipo, su valor por defecto, ejemplos y la lista completa de acciones con sus
argumentos, está en **[`docs/config.md`](docs/config.md)**. Un ejemplo mínimo de
`~/.config/nido/config.toml`:

```toml
[general]
default_view = "list"
show_hidden = true
terminal = ["foot", "--working-directory", "{dir}"]
```

## Cómo se escriben plugins

Un plugin es una carpeta `~/.config/nido/plugins/<nombre>/` con un `init.lua`. Corre en LuaJIT,
dentro de un sandbox (no escribe archivos ni lanza procesos por su cuenta) y con un límite de
tiempo por llamada, de modo que un plugin que falla se desactiva sin afectar a nido. Puede
registrar acciones, atajos, entradas de menú (también solo para ciertos tipos de archivo),
columnas para la lista y vistas previas.

```lua
-- ~/.config/nido/plugins/copiar-nombre/init.lua
nido.action.register {
  id = "copiar",
  title = "Copiar nombre",
  enabled = function(ctx) return #ctx.selection == 1 end,
  run = function(ctx)
    nido.clipboard.set_text(ctx.selection[1].name)
    nido.notify("Copiado: " .. ctx.selection[1].name)
  end,
}
nido.menu.add { context = "file", action = "plugin:copiar-nombre.copiar" }
nido.keymap.bind("ctrl+alt+c", "plugin:copiar-nombre.copiar")
```

- La referencia completa de la API, sus límites y el sandbox: **[`docs/lua-api.md`](docs/lua-api.md)**.
- Cuatro plugins de ejemplo, comentados línea por línea, en
  [`examples/plugins/`](examples/plugins/): `fondo` (poner una imagen de fondo desde el menú),
  `preview-md` (vista previa de Markdown), `lineas` (columna con la cantidad de líneas) y
  `copiar-nombre` (acción, atajo y menú). Para usar uno, copia su carpeta a
  `~/.config/nido/plugins/`.

## Limitaciones conocidas

- **Solo Linux con Wayland.** No hay versión para X11, Windows ni macOS, ni modo de terminal.
  Tampoco hay búsqueda indexada, etiquetas ni sincronización con la nube.
- **Dibuja por software.** No usa la GPU: es lo que mantiene el binario pequeño y sin
  dependencias de gráficos, a costa de usar CPU al redibujar (solo las regiones que cambian).
- **Presupuestos de rendimiento todavía ajustándose.** Al cerrar la ola 3 el binario release
  pesa 12,99 MB (tope 13 MB), la memoria en reposo es de unos 47 MB con una ventana de 1000×680
  en `$HOME` (tope 50 MB) y el primer cuadro con entradas tarda entre 122 y 141 ms en caliente
  (meta: 100 ms). Ver `PLAN.md`, §1.
- **Teléfonos, cámaras y red dependen de gvfs.** Sin `gvfs-mtp` (o el backend del protocolo
  que uses) nido lo avisa y no puede montarlos. Desbloquear discos cifrados necesita `udisks2`.
- **Los plugins son de solo lectura**: no pueden escribir archivos ni lanzar procesos directamente
  (para eso tienen `nido.cmd.run`, sin shell y asíncrono, y `nido.run` para ejecutar acciones).
  Cada llamada se corta a los 200 ms por defecto, y la carpeta `plugins/` tiene que existir al
  arrancar nido.
- **Los atajos son por posición física de la tecla** (con los nombres de una distribución US):
  `ctrl+c` funciona igual en cualquier teclado, pero en `keymap.toml` una tecla se escribe por
  el nombre que tendría en un teclado US, no por la letra que imprime en el tuyo.
- **La interfaz está solo en español.** La clave `language` de `config.toml` existe, pero por
  ahora no cambia nada.

## Cómo está hecho

| Carpeta | |
|---|---|
| `crates/nido-core` | contratos: estado, acciones, comandos, eventos, configuración |
| `crates/nido-*` | un crate por pieza (sistema de archivos, operaciones, papelera, miniaturas, discos, portal, Lua, interfaz, Wayland…); ver la tabla de la §3 de [`PLAN.md`](PLAN.md) |
| `crates/nido` | el binario que las une; contrato de módulos en `crates/nido/src/README.md` |
| `defaults/` | configuración por defecto (se compila dentro del binario) |
| `docs/` | configuración, API de plugins, matugen e instalación |
| `examples/plugins/` | plugins de ejemplo |
| `templates/` | plantilla de matugen para el tema |
| `rfcs/` | cómo proponer cambios a los contratos |

El plan de construcción completo, con las decisiones técnicas y los presupuestos, está en
[`PLAN.md`](PLAN.md).
