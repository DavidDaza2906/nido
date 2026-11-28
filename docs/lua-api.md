# API de plugins Lua, v1

> Contrato con los usuarios. Se congela en la ola 0; cambiarlo requiere un RFC (`rfcs/`).
> W2-7 la implementa en `nido-lua`.

Un plugin es una carpeta en `~/.config/nido/plugins/<nombre>/` con un `init.lua`. Corre en
LuaJIT, en su propio entorno, en el hilo de la UI. **Cada llamada tiene un límite de tiempo**
(`config.plugins.call_timeout_ms`, 200 ms por defecto): lo lento se hace con `nido.cmd.run`,
que es asíncrono.

Los plugins **no dibujan**: devuelven datos y nido los pinta con su tema.

## Qué no hay

`os.execute`, `io.popen`, `io.open` en escritura, `package.loadlib`, `require` de módulos C,
`debug`. `require` de archivos `.lua` dentro de la carpeta del plugin sí funciona.

## `nido.action.register(spec)`

Registra una acción con id `plugin:<nombre>.<id>`. Se puede usar en `keymap.toml`, en
`menus.toml`, en la paleta de comandos y en `nido.menu.add`.

```lua
nido.action.register {
  id = "copiar-nombre",            -- queda como plugin:mi-plugin.copiar-nombre
  title = "Copiar nombre sin extensión",
  icon = "edit-copy",              -- opcional
  enabled = function(ctx)          -- opcional: atenúa en menús
    return #ctx.selection == 1
  end,
  run = function(ctx, args)
    local e = ctx.selection[1]
    nido.clipboard.set_text((e.name:gsub("%.[^.]+$", "")))
  end,
}
```

### `ctx` (solo lectura)

| Campo | Tipo | |
|---|---|---|
| `ctx.cwd` | string o nil | carpeta del panel con foco (nil en papelera o red sin montar) |
| `ctx.location` | string | `"/ruta"`, `"trash:"`, `"search:/ruta?texto"`, `"smb://…"` |
| `ctx.selection` | array de `entry` | lo seleccionado, o la entrada del cursor si no hay selección |
| `ctx.cursor` | `entry` o nil | |
| `ctx.entries` | función → array de `entry` | todo el listado visible, ya ordenado (puede ser grande) |
| `ctx.other_pane` | tabla o nil | `{ cwd, location, selection }` del otro panel en vista dividida |
| `ctx.window` | entero | id de la ventana |

### `entry`

`{ name, path, kind = "file"|"dir"|"link"|"other", size, mtime (segundos unix), mode, hidden,
mime (puede ser nil), link_target }`

### `args`

La tabla `args` de `keymap.toml` o `menus.toml`. Los valores son strings, números, booleanos o
arrays de esos.

## `nido.run(action_id, args?)`

Ejecuta cualquier acción, integrada o de plugin: `nido.run("nav.go", { path = "~/Descargas" })`.
No corre en el momento: se encola y se ejecuta apenas termina la llamada Lua actual (así se
puede usar dentro de `run`, `on_done` o `nido.on`). Varias llamadas se ejecutan en orden.
Es la **única** forma de cambiar el estado desde Lua.

## `nido.keymap.bind(keys, action_id, args?, when?)`

`nido.keymap.bind("ctrl+alt+c", "plugin:mi-plugin.copiar-nombre")`. Mismas reglas que
`keymap.toml`; lo que el usuario escriba en `keymap.toml` gana (los atajos de plugins son una
capa entre la del usuario y los defaults, y `unbind` del usuario también los quita).

## `nido.menu.add(spec)`

```lua
nido.menu.add {
  context = "file",                -- file | dir | empty | sidebar | tab | trash
  action = "plugin:mi-plugin.copiar-nombre",
  label = "Copiar nombre",         -- opcional
  when = { mime = { "image/*" }, count = "1" },   -- mismas condiciones que menus.toml
}
```

Aparecen donde `menus.toml` tenga `{ special = "plugins" }`.

## `nido.preview.register(spec)`

```lua
nido.preview.register {
  mime = { "text/markdown" },
  render = function(path, width, height)
    local f = nido.fs.read(path, 64 * 1024)
    return { kind = "text", text = f, language = "markdown" }
  end,
}
```

`render` devuelve una de:

- `{ kind = "text", text = "...", language = "rust" }`
- `{ kind = "image", path = "/ruta/a/imagen.png" }` (nido la carga)
- `{ kind = "pending" }` (ver abajo)
- `{ kind = "table", rows = { { "Clave", "Valor" }, ... } }`
- `{ kind = "error", text = "..." }`
- `nil` → sigue con el siguiente preview registrado o el integrado.

Para previews lentos (por ejemplo `pdftotext`), devolver `{ kind = "pending" }` y llamar a
`nido.preview.update(path, contenido)` cuando termine `nido.cmd.run`.

## `nido.column.register(spec)`

```lua
nido.column.register {
  id = "lineas",                   -- se usa como "plugin:mi-plugin.lineas" en layout.toml
  title = "Líneas",
  width = 70,
  value = function(entry)          -- string o nil; se cachea por (path, mtime)
    if entry.kind ~= "file" or entry.size > 1e6 then return nil end
    local n = 0
    for _ in nido.fs.lines(entry.path) do n = n + 1 end
    return tostring(n)
  end,
}
```

## `nido.on(evento, fn)`

| Evento | Argumento |
|---|---|
| `dir_changed` | `{ window, location }` |
| `selection_changed` | `{ window, count }` |
| `job_done` | `{ job, kind = "copy"|"move"|"trash"|…, ok, created = { paths } }` |
| `config_reloaded` | `{ file }` |
| `startup` | `{}` |

## `nido.cmd.run(spec)`

```lua
nido.cmd.run {
  argv = { "pdftotext", "-l", "1", path, "-" },   -- sin shell
  cwd = ctx.cwd,                                   -- opcional
  on_done = function(res)                          -- opcional
    -- res = { status = 0, stdout = "...", stderr = "..." }
  end,
}
```

## `nido.fs` (solo lectura)

`nido.fs.read(path, max_bytes?)`, `nido.fs.lines(path)`, `nido.fs.stat(path)` → `entry` o nil,
`nido.fs.list(dir)` → array de `entry`, `nido.fs.exists(path)`.

## Otros

- `nido.clipboard.set_text(s)`, `nido.clipboard.set_files(paths, cut?)`
- `nido.notify(texto, nivel?)`: nivel `"info"` (por defecto), `"warning"` o `"error"`.
- `nido.config`: tabla de solo lectura con `config.toml` efectivo.
- `nido.plugin`: `{ name, dir }` de este plugin.
- `nido.log(...)`: va al log de nido (`RUST_LOG=nido_lua=debug`).
- `nido.api_version` = `1`.
