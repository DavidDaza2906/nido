-- fondo: «Poner como fondo» en el menú contextual, solo para imágenes.
--
-- Registra la acción plugin:fondo.poner y la agrega al menú de archivos con la condición
-- `mime = image/*` y un solo elemento seleccionado. El fondo se cambia con `nido.cmd.run`
-- (asíncrono y sin shell): nido no se congela mientras el programa trabaja, y el resultado
-- llega a `on_done`.
--
-- El comando por defecto es `awww img <imagen>`. Para usar otro (swww, swaybg, un script
-- propio como ~/.config/quickshell/scripts/aplicar-fondo.sh), cambiar COMANDO: «{}» se
-- reemplaza por la ruta de la imagen.
--
-- Copiar a ~/.config/nido/plugins/fondo/ para usarlo.

local COMANDO = { "awww", "img", "{}" }

-- Si una entrada es una imagen: por MIME, o por extensión si el MIME todavía no se conoce.
local EXT = { png = true, jpg = true, jpeg = true, webp = true, gif = true, bmp = true, avif = true }

local function es_imagen(e)
  if e == nil or e.kind ~= "file" and e.kind ~= "link" then return false end
  if e.mime then return e.mime:match("^image/") ~= nil end
  local ext = e.name:match("%.([^.]+)$")
  return ext ~= nil and EXT[ext:lower()] == true
end

local function argv_para(ruta)
  local argv = {}
  for i, a in ipairs(COMANDO) do
    argv[i] = (a == "{}") and ruta or a
  end
  return argv
end

nido.action.register {
  id = "poner",
  title = "Set as wallpaper",
  icon = "preferences-desktop-wallpaper",
  enabled = function(ctx)
    return #ctx.selection == 1 and es_imagen(ctx.selection[1])
  end,
  run = function(ctx, _args)
    local img = ctx.selection[1]
    nido.cmd.run {
      argv = argv_para(img.path),
      cwd = ctx.cwd,
      on_done = function(res)
        if res.status == 0 then
          nido.notify("Wallpaper changed: " .. img.name)
        else
          local msg = res.stderr ~= "" and res.stderr or ("exit code " .. tostring(res.status))
          nido.notify("Could not change the wallpaper: " .. msg, "error")
        end
      end,
    }
  end,
}

nido.menu.add {
  context = "file",
  action = "plugin:fondo.poner",
  label = "Set as wallpaper",
  icon = "preferences-desktop-wallpaper",
  when = { mime = { "image/*" }, count = "1" },
}
