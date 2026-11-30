-- copiar-nombre: copia al portapapeles el NOMBRE de lo seleccionado (no la ruta: para eso
-- está `ops.copy_path`, ctrl+shift+c).
--
-- Muestra, en poco código:
--   * una acción con `enabled` (se atenúa en los menús si no hay nada seleccionado),
--   * `args`: la misma acción sirve para «con extensión» y «sin extensión»,
--   * `nido.menu.add` para archivos y carpetas (aparece donde menus.toml tenga
--     `{ special = "plugins" }`, como en los menús por defecto),
--   * `nido.keymap.bind` para un atajo propio (ctrl+alt+c),
--   * `nido.clipboard.set_text` y `nido.notify`.
--
-- Con varios elementos seleccionados, copia un nombre por línea.
--
-- Copiar a ~/.config/nido/plugins/copiar-nombre/ para usarlo.

-- «informe.final.pdf» → «informe.final». Los archivos ocultos («.bashrc») y los que no tienen
-- extensión se dejan igual; las carpetas nunca pierden «extensión» (una carpeta «v1.2» es «v1.2»).
local function sin_extension(e)
  if e.kind == "dir" then return e.name end
  return (e.name:gsub("^(.-[^.])%.[^.]+$", "%1"))
end

-- `ctx.selection` ya trae la selección o, si no hay, la entrada del cursor.
local function hay_algo(ctx)
  return #ctx.selection >= 1
end

nido.action.register {
  id = "copiar",                       -- queda como plugin:copiar-nombre.copiar
  title = "Copiar nombre",
  icon = "edit-copy",
  enabled = hay_algo,
  run = function(ctx, args)
    -- `args.extension = true` conserva la extensión (viene de menu.add o de keymap.toml).
    local con_extension = args and args.extension == true
    local nombres = {}
    for i, e in ipairs(ctx.selection) do
      nombres[i] = con_extension and e.name or sin_extension(e)
    end
    nido.clipboard.set_text(table.concat(nombres, "\n"))
    if #nombres == 1 then
      nido.notify("Copiado: " .. nombres[1])
    else
      nido.notify("Copiados " .. #nombres .. " nombres")
    end
  end,
}

-- Las dos variantes en los menús de archivo y de carpeta.
for _, contexto in ipairs { "file", "dir" } do
  nido.menu.add {
    context = contexto,
    action = "plugin:copiar-nombre.copiar",
    label = "Copiar nombre",
    icon = "edit-copy",
  }
end
nido.menu.add {
  context = "file",
  action = "plugin:copiar-nombre.copiar",
  args = { extension = true },
  label = "Copiar nombre con extensión",
  icon = "edit-copy",
  when = { count = "any" },
}

-- Un atajo propio. Lo que el usuario ponga en keymap.toml gana sobre esto; si el atajo está
-- mal escrito, nido avisa y sigue (bind devuelve false).
nido.keymap.bind("ctrl+alt+c", "plugin:copiar-nombre.copiar")
