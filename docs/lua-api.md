# API de plugins Lua, v1

Un plugin es una carpeta en `~/.config/nido/plugins/<nombre>/` con un `init.lua`. Corre en
LuaJIT, en el hilo de la interfaz, y **cada llamada tiene un límite de tiempo**
(`plugins.call_timeout_ms` de `config.toml`, 200 ms por defecto): lo lento se hace con
`nido.cmd.run`, que es asíncrono.

Los plugins **no dibujan**: devuelven datos (texto, una imagen, una tabla, un valor de columna) y
nido los pinta con su tema.

La API es un contrato con los usuarios: cambiarla requiere un RFC (`rfcs/`). `nido.api_version`
vale `1`.

Hay cinco plugins de ejemplo, comentados, en [`examples/plugins/`](../examples/plugins/):
`fondo` (menú y comando externo), `preview-md` (vista previa), `lineas` (columna),
`carpetas-color` (color de carpetas) y
`copiar-nombre` (acción, atajo, menú y portapapeles). Copiar una carpeta entera a
`~/.config/nido/plugins/` basta para usarla.

## Seguridad: un plugin puede lo mismo que tú

El entorno de los plugins evita que uno **rompa o congele nido** (tiempo y memoria
limitados, sin `ffi`, `debug`, `package` ni código binario de Lua), pero **no es una frontera
de seguridad**: un plugin puede leer cualquier archivo que tú puedas leer (`io.open`,
`nido.fs.*`; también claves SSH o cookies del navegador), leer las variables de entorno
(`os.getenv`) y ejecutar cualquier programa (`nido.cmd.run`, incluido `sh -c`). Instala solo plugins en los que confíes, igual que
cualquier programa. nido solo carga plugins de `~/.config/nido/plugins/`; nunca de las
carpetas que navegas.

## Instalar y administrar plugins

- Cada subcarpeta de `plugins/` con un `init.lua` es un plugin; su nombre es el de la carpeta.
  Las carpetas que empiezan con `.` y las que no tienen `init.lua` se ignoran. El nombre `nido`
  está reservado.
- **La carpeta `plugins/` tiene que existir cuando nido arranca**: si no existe, nido ni siquiera
  carga el intérprete de Lua.
- Al guardar un `init.lua` (o agregar o quitar carpetas) los plugins se recargan solos.
- Para apagar uno sin borrarlo: `[plugins] disabled = ["nombre"]` en `config.toml`.
- Los ids de acciones y de columnas quedan con el prefijo del plugin:
  `plugin:<nombre>.<id>`. Se usan igual que las integradas en `keymap.toml`, `menus.toml`,
  `layout.toml`, la paleta de comandos y la barra de herramientas. Por eso el nombre de la
  carpeta del plugin no puede llevar `.` (un plugin así no se carga).

## Qué no hay (el sandbox)

`os.execute`, `io.popen`, `io.open` en escritura, `package.loadlib`, `require` de módulos C,
`debug`, `newproxy` y la carga de bytecode (`load` y `loadstring` solo aceptan texto). Un plugin
no puede escribir archivos ni lanzar procesos por su cuenta: para eso está `nido.cmd.run`
(sin shell y asíncrono) y, para cambiar el estado de nido, `nido.run`.

Lo que queda de la biblioteca estándar: `string` (sin `dump`), `table`, `math`, `bit`,
`coroutine`, `os.{clock, date, time, difftime, getenv}`, `io.{open (solo "r" y "rb"), lines,
type}`, `load`/`loadstring`, `require` y `print` (que va al log, igual que `nido.log`).

`require` solo carga archivos `.lua` **dentro de la carpeta del plugin**, con puntos como
separador: `require("lib.util")` → `lib/util.lua` o `lib/util/init.lua`. Se puede devolver una
tabla desde `init.lua` (el ejemplo `preview-md` lo hace para poder probar sus funciones).

### Límites

| Qué | Límite |
|---|---|
| Tiempo por llamada | `plugins.call_timeout_ms` (200 ms por defecto). El reloj se mira cada 1000 instrucciones de la VM: una sola llamada larga a una función de C (un `string.rep` enorme) termina antes de que se corte |
| Memoria | 128 MiB por plugin |
| `nido.fs.read` | 16 MiB si no se da `max_bytes` |
| `nido.fs.lines` | 1 MiB por línea; 64 archivos abiertos a la vez por plugin (los iteradores sin terminar los cierra el recolector) |
| Previews pendientes | 64 por plugin (al pasar, se descarta el más viejo) |
| Caché de columnas | 100 000 valores en total |
| Profundidad de las tablas que pasan entre Lua y nido (`args`, `payload`) | 32 niveles |

### Qué se considera un fallo

Un error de sintaxis o de ejecución en `init.lua`, en `run`, `enabled`, `render`, `value`,
`on_done` o un manejador de `nido.on`, o pasar el límite de tiempo, **desactiva el plugin entero**
con un aviso. Los demás plugins y la app siguen. Se vuelve a activar al recargarlo (guardar
`init.lua`) o al reiniciar nido. Si `init.lua` falla, no queda registrado nada de ese plugin.

El corte por tiempo **no se puede atrapar**: `pcall`, `xpcall` y `coroutine.resume` lo vuelven a
lanzar.

Cada plugin tiene su propio intérprete: no comparte globales, metatablas ni `string` con los
demás.

### Registrar solo al cargar

`nido.action.register`, `nido.keymap.bind`, `nido.menu.add`, `nido.preview.register` y
`nido.column.register` **solo valen mientras corre `init.lua`** (y los módulos que este cargue
con `require`). Llamarlos después —por ejemplo desde `run`— es un error. `nido.on` y todo lo
demás valen siempre.

---

## `nido.action.register(spec)`

Registra una acción con id `plugin:<nombre>.<id>`.

```lua ejemplo
nido.action.register {
  id = "copiar-nombre",            -- queda como plugin:<tu-plugin>.copiar-nombre
  title = "Copiar nombre sin extensión",
  icon = "edit-copy",              -- opcional
  enabled = function(ctx, args)    -- opcional: atenúa en menús y bloquea la acción
    return #ctx.selection == 1
  end,
  run = function(ctx, args)
    local e = ctx.selection[1]
    nido.clipboard.set_text((e.name:gsub("%.[^.]+$", "")))
  end,
}
```

| Campo | Tipo | |
|---|---|---|
| `id` | texto | obligatorio; sin espacios |
| `title` | texto | lo que se ve en menús y en la paleta; por defecto, el `id` |
| `icon` | texto | nombre de icono del tema |
| `enabled` | `function(ctx, args) → bool` | si falta, siempre disponible |
| `run` | `function(ctx, args)` | lo que hace |

### `ctx` (solo lectura)

Es una **copia**: cambiar sus campos no cambia nada en nido. Es el contexto del panel donde
ocurrió la acción (el del clic o el del foco).

| Campo | Tipo | |
|---|---|---|
| `ctx.cwd` | texto o nil | carpeta del panel (nil en la papelera o en una red sin montar; en una búsqueda, la carpeta donde se busca) |
| `ctx.location` | texto | `"/ruta"`, `"trash:"`, `"search:/ruta?texto"`, `"smb://…"` |
| `ctx.selection` | array de `entry` | lo seleccionado, o la entrada del cursor si no hay selección |
| `ctx.cursor` | `entry` o nil | |
| `ctx.entries` | función → array de `entry` | todo el listado visible, ya ordenado (puede ser grande). Solo vale durante la llamada a `run` o `enabled` |
| `ctx.other_pane` | tabla o nil | `{ cwd, location, selection }` del otro panel, con la vista dividida |
| `ctx.window` | entero | id de la ventana |

### `entry`

| Campo | Tipo | |
|---|---|---|
| `name` | texto | nombre (los nombres pueden no ser UTF-8: son bytes) |
| `path` | texto | ruta completa |
| `kind` | `"file"` \| `"dir"` \| `"link"` \| `"other"` | |
| `size` | entero | bytes |
| `mtime` | número | segundos unix |
| `mode` | entero | permisos |
| `hidden` | booleano | |
| `mime` | texto o nil | puede faltar si todavía no se resolvió |
| `link_target` | texto | solo si `kind = "link"` |

### `args`

La tabla `args` de `keymap.toml`, de `menus.toml` o de `nido.menu.add`. Los valores son textos,
números, booleanos, o arrays y tablas de esos. `enabled` también la recibe, como segundo
argumento. Sin `args`, llega una tabla vacía.

## `nido.run(action_id, args?)`

Ejecuta cualquier acción, integrada o de plugin: `nido.run("nav.go", { path = "~/Descargas" })`.
No corre en el momento: se encola y se ejecuta apenas termina la llamada Lua actual (así se
puede usar dentro de `run`, `on_done` o `nido.on`). Varias llamadas se ejecutan en orden.
Es la **única** forma de cambiar el estado desde Lua. Las acciones disponibles están en
[config.md](config.md#acciones). El argumento `confirmed` se descarta: solo lo pone el diálogo
de confirmación, así que borrar desde un plugin siempre pregunta (si la configuración lo pide).

## `nido.keymap.bind(keys, action_id, args?, when?)`

```lua ejemplo
nido.action.register { id = "hola", title = "Hola", run = function() nido.notify("hola") end }
nido.keymap.bind("ctrl+alt+h", "plugin:ejemplo.hola")
nido.keymap.bind("ctrl+alt+g", "nav.go", { path = "~/Descargas" })
nido.keymap.bind("ctrl+return", "pick.accept", nil, "pick")
```

Mismas reglas de sintaxis que `keymap.toml` (ver [config.md](config.md#keymaptoml)). `when` es
`"list"` (por defecto), `"text"`, `"dialog"`, `"menu"` o `"pick"`. Devuelve `true` si el atajo
quedó registrado; uno mal escrito se avisa y se ignora (devuelve `false`) sin desactivar el
plugin.

Lo que el usuario escriba en `keymap.toml` gana: los atajos de plugins son una capa entre la del
usuario y los de por defecto, y un `unbind` del usuario también los quita.

## `nido.menu.add(spec)`

```lua ejemplo
nido.action.register { id = "ver", title = "Ver", run = function() end }

-- Una entrada solo para imágenes, cuando hay una sola seleccionada.
nido.menu.add {
  context = "file",
  action = "plugin:ejemplo.ver",
  label = "Ver aquí",                              -- opcional
  icon = "image-x-generic",                        -- opcional
  args = { modo = "rapido" },                      -- opcional
  when = { mime = { "image/*" }, count = "1" },    -- opcional
}
```

| Campo | Tipo | |
|---|---|---|
| `context` | `"file"`, `"dir"`, `"empty"`, `"sidebar"`, `"tab"` o `"trash"` | en qué menú aparece. Obligatorio |
| `action` | texto | id de una acción (integrada o de plugin). Obligatorio |
| `label`, `icon` | texto | si faltan, los de la acción |
| `args` | tabla | argumentos de la acción |
| `when` | tabla | condiciones, las mismas de `menus.toml` |

**Condiciones `when`** (todas opcionales; deben cumplirse todas):

- `mime`: lista de tipos o patrones (`"image/png"`, `"image/*"`, `"*"`). Basta con que coincida
  uno, **para todos los seleccionados**. Así un plugin agrega entradas solo para un tipo de
  archivo.
- `count`: `"1"`, `"many"` o `"any"`.
- `clipboard`: `true` = solo si el portapapeles tiene archivos.
- `writable`: `true` = solo en ubicaciones donde se puede escribir.

Las entradas aparecen donde `menus.toml` tenga `{ special = "plugins" }` (los menús por defecto
la tienen en `file`, `dir` y `empty`). Si reemplazas un menú en tu `menus.toml` y quieres ver lo
de los plugins, incluye esa entrada.

## `nido.preview.register(spec)`

```lua ejemplo
nido.preview.register {
  mime = { "text/markdown" },
  render = function(path, width, height)
    local f = nido.fs.read(path, 64 * 1024)
    return { kind = "text", text = f, language = "markdown" }
  end,
}
```

`mime` es una lista de tipos o patrones (`"text/markdown"`, `"image/*"`). `render(path, width,
height)` recibe la ruta y el tamaño del panel en píxeles, y devuelve una de:

| Resultado | |
|---|---|
| `{ kind = "text", text = "...", language = "rust" }` | texto; con `language` (`"rust"`, `"python"`…) se resalta la sintaxis, y `"markdown"` se pinta como Markdown |
| `{ kind = "image", path = "/ruta/a/imagen.png" }` | nido carga la imagen |
| `{ kind = "table", rows = { { "Clave", "Valor" }, ... } }` | tabla de dos columnas |
| `{ kind = "error", text = "..." }` | un error mostrable |
| `{ kind = "empty" }` | nada que mostrar |
| `{ kind = "pending" }` | ver abajo |
| un texto suelto | equivale a `kind = "text"` sin lenguaje |
| `nil` | pasa al siguiente plugin que registró ese tipo, y al final al preview integrado |

Un `render` que devuelve algo mal formado (un `kind` desconocido, una imagen sin `path`) muestra
un error en el panel **sin desactivar el plugin**. Uno que falla o pasa el tiempo sí lo
desactiva.

### Previews lentos: `pending` y `nido.preview.update`

Para lo que tarda (por ejemplo `pdftotext`), `render` devuelve `{ kind = "pending" }` y lanza el
trabajo con `nido.cmd.run`; cuando termina, llama a `nido.preview.update(path, contenido)`:

```lua ejemplo
nido.preview.register {
  mime = { "application/pdf" },
  render = function(path, width, height)
    nido.cmd.run {
      argv = { "pdftotext", "-l", "1", path, "-" },
      on_done = function(res)
        if res.status == 0 then
          nido.preview.update(path, { kind = "text", text = res.stdout })
        else
          nido.preview.update(path, { kind = "error", text = res.stderr })
        end
      end,
    }
    return { kind = "pending" }
  end,
}
```

`nido.preview.update(path, contenido)` completa **todos** los previews pendientes de esa ruta de
ese plugin y devuelve `true` si había alguno. `contenido` es lo mismo que devuelve `render`.
Mientras tanto el panel muestra que está cargando.

## `nido.column.register(spec)`

```lua ejemplo
nido.column.register {
  id = "lineas",                   -- se usa como "plugin:<tu-plugin>.lineas" en layout.toml
  title = "Líneas",
  width = 70,                      -- opcional; 80 si falta
  value = function(entry)          -- texto, número, booleano o nil
    if entry.kind ~= "file" or entry.size > 1e6 then return nil end
    local n = 0
    for _ in nido.fs.lines(entry.path) do n = n + 1 end
    return tostring(n)
  end,
}
```

Para mostrarla, en `layout.toml`: `list_columns = [ …, { id = "plugin:<tu-plugin>.lineas", width = 70.0 } ]`.

`value(entry)` devuelve el texto de la celda; `nil` la deja vacía. **El valor se guarda en caché
por `(columna, path, mtime)`** hasta que se recarga el plugin: se calcula una vez por archivo y
versión, así que puede ser algo costoso; pero cada llamada tiene el límite de tiempo.

## `nido.on(evento, fn)`

```lua ejemplo
nido.on("dir_changed", function(ev)
  nido.log("ahora en", ev.location)
end)

nido.on("job_done", function(ev)
  if ev.kind == "copy" and ev.ok then
    nido.notify("Se copiaron " .. #ev.created .. " elementos")
  end
end)
```

`nido.on` vale en cualquier momento y se puede llamar varias veces por evento.

| Evento | Argumento |
|---|---|
| `startup` | `{}` (cuando nido termina de arrancar) |
| `dir_changed` | `{ window, location }` (`location` como `ctx.location`) |
| `selection_changed` | `{ window, count }` |
| `job_done` | `{ job, kind, ok, created = { paths } }` |
| `config_reloaded` | `{ file }`: `"config"`, `"keymap"`, `"menus"`, `"layout"` o `"theme"` |

`job_done.kind` es uno de `copy`, `move`, `link`, `trash`, `restore`, `delete_from_trash`,
`empty_trash`, `delete`, `rename`, `mkdir`, `touch`, `extract`, `compress`, `chmod`, `download`,
`write_data` o `undo`.

`nido.on(nombre, fn)` también recibe los mensajes que otras partes de nido dirigen a este
plugin por su nombre: `fn` se llama con la carga convertida a una tabla de Lua.

## `nido.cmd.run(spec)`

```lua ejemplo
nido.action.register {
  id = "contar",
  title = "Contar líneas",
  run = function(ctx)
    nido.cmd.run {
      argv = { "wc", "-l", ctx.selection[1].path },    -- sin shell
      cwd = ctx.cwd,                                   -- opcional
      on_done = function(res)                          -- opcional
        nido.notify(res.stdout)
      end,
    }
  end,
}
```

`argv` es la lista del programa y sus argumentos: **no hay shell** (nada de pipes, `*` ni
variables; si lo necesitas, `argv = { "sh", "-c", … }` y cuida las comillas). Devuelve un número
(el id de la petición). `on_done` recibe `{ status, stdout, stderr }`; `status` es `nil` si el
proceso murió por una señal. Si el plugin se recarga antes de que termine, su `on_done` ya no
corre y el proceso (con sus hijos) se mata; lo mismo al cerrar nido.

## `nido.fs` (solo lectura)

| Función | Devuelve |
|---|---|
| `nido.fs.read(path, max_bytes?)` | el contenido (hasta 16 MiB si no se da `max_bytes`), o `nil, error` |
| `nido.fs.lines(path)` | un iterador de líneas (sin `\n` ni `\r\n`); si no se puede abrir, no da líneas |
| `nido.fs.stat(path)` | una `entry`, o `nil`. No sigue enlaces (`kind = "link"` con `link_target`) y no rellena `mime` |
| `nido.fs.list(dir)` | un array de `entry` ordenado por ruta, o `nil, error` |
| `nido.fs.exists(path)` | booleano (un enlace roto cuenta como que existe) |

Las rutas son bytes (pueden no ser UTF-8) y `~/` se expande. **Los FIFOs y sockets no se abren**
(abrir un FIFO sin escritor bloquearía dentro de C, donde el reloj no corta): `read` y `io.open`
devuelven `nil, error`, `lines` no da líneas e `io.lines` lanza un error. `io.lines` necesita
una ruta.

## Otros

- `nido.clipboard.set_text(s)`, `nido.clipboard.set_files(paths, cut?)`: se aplican como
  `nido.run`, al terminar la llamada Lua actual (usan la acción interna `plugin:nido.clipboard`;
  por eso el nombre de plugin `nido` está reservado).
- `nido.notify(texto, nivel?)`: un aviso en la ventana; `nivel` es `"info"` (por defecto),
  `"warning"` o `"error"`.
- `nido.config`: tabla de solo lectura con el `config.toml` efectivo (`nido.config.general.zoom`,
  `nido.config.plugins.disabled`…). Al cargar el plugin tiene los valores por defecto; se
  actualiza con la configuración real en el primer evento y cada vez que cambia.
- `nido.plugin`: `{ name, dir }` de este plugin (`dir` es la carpeta con su `init.lua`).
- `nido.log(...)`: va al log de nido (`RUST_LOG=nido_lua=info nido`).
- `nido.api_version`: `1`.

## Un plugin completo, paso a paso

`~/.config/nido/plugins/abrir-en-codigo/init.lua`:

```lua ejemplo
-- Abre la carpeta actual (o la carpeta seleccionada) en un editor.
nido.action.register {
  id = "abrir",
  title = "Abrir en el editor",
  enabled = function(ctx) return ctx.cwd ~= nil end,
  run = function(ctx)
    local e = ctx.selection[1]
    local dir = (e and e.kind == "dir") and e.path or ctx.cwd
    nido.cmd.run { argv = { "code", dir }, cwd = ctx.cwd }
  end,
}

nido.menu.add { context = "dir", action = "plugin:abrir-en-codigo.abrir" }
nido.menu.add { context = "empty", action = "plugin:abrir-en-codigo.abrir" }
nido.keymap.bind("ctrl+alt+e", "plugin:abrir-en-codigo.abrir")
```

Guarda el archivo: nido recarga el plugin solo. Si algo falla, el aviso dice qué plugin y qué
línea; el resto de nido sigue funcionando.
