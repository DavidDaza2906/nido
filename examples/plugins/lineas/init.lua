-- lineas: columna «Líneas» para la vista de lista, con la cantidad de líneas de los archivos
-- de texto.
--
-- nido guarda el valor en caché por (columna, ruta, mtime): `value` se llama una sola vez por
-- archivo y versión, y otra vez solo si el archivo cambia. Encima de eso, el plugin recuerda
-- qué rutas no son texto para no volver a leerlas aunque cambie su fecha.
--
-- Para mostrarla, agregar a layout.toml:
--   [[list_columns]]
--   id = "plugin:lineas.lineas"
--
-- Copiar a ~/.config/nido/plugins/lineas/ para usarlo.

local MAX = 1024 * 1024 -- no se cuentan archivos de más de 1 MiB (cada llamada tiene 200 ms)

-- Rutas que ya se vieron binarias (con un byte 0 al principio).
local binarios = {}

local function es_texto(e, muestra)
  if e.mime then
    if e.mime:match("^text/") then return true end
    if e.mime:match("^application/") and (e.mime:match("json") or e.mime:match("xml")
        or e.mime:match("script") or e.mime:match("toml") or e.mime:match("yaml")) then
      return true
    end
    return false
  end
  -- Sin MIME: texto si no hay bytes 0 en el principio.
  return not muestra:sub(1, 8192):find("\0", 1, true)
end

nido.column.register {
  id = "lineas",
  title = "Líneas",
  width = 70,
  value = function(e)
    if e.kind ~= "file" or e.size == nil or e.size > MAX or binarios[e.path] then
      return nil
    end
    if e.size == 0 then return "0" end
    local s = nido.fs.read(e.path, MAX)
    if not s then return nil end
    if not es_texto(e, s) then
      binarios[e.path] = true
      return nil
    end
    local _, n = s:gsub("\n", "")
    -- La última línea cuenta aunque no termine en salto de línea.
    if s:sub(-1) ~= "\n" then n = n + 1 end
    return tostring(n)
  end,
}
