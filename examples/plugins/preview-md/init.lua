-- preview-md: vista previa de Markdown para el panel de preview.
--
-- Lee como mucho 64 KiB del archivo y lo devuelve como texto «limpio»: los títulos quedan
-- subrayados, las listas con viñetas, y se quitan las marcas de énfasis, de código en línea y
-- de enlaces (el texto del enlace queda, la URL va entre ‹›). Los bloques de código (```) se
-- dejan tal cual. El panel lo pinta con el tema de nido; el plugin no dibuja nada.
--
-- Copiar a ~/.config/nido/plugins/preview-md/ para usarlo.

local MAX = 64 * 1024

-- El ancho en caracteres de un texto UTF-8 (aproximado: cuenta puntos de código).
local function width(s)
  local _, n = s:gsub("[^\128-\191]", "")
  return n
end

-- Quita las marcas de una línea de texto normal.
local function inline(s)
  s = s:gsub("!%[([^%]]*)%]%(([^)]*)%)", "[imagen: %1]")
  s = s:gsub("%[([^%]]+)%]%(([^)]*)%)", "%1 ‹%2›")
  s = s:gsub("`([^`]+)`", "%1")
  s = s:gsub("%*%*(.-)%*%*", "%1")
  s = s:gsub("__(.-)__", "%1")
  s = s:gsub("%*([^%s*][^*]-)%*", "%1")
  s = s:gsub("~~(.-)~~", "%1")
  return s
end

local M = {}

-- Convierte el texto Markdown en texto para mostrar. Es pública para poder probarla.
function M.render_text(src)
  local out = {}
  local in_code = false
  for line in (src .. "\n"):gmatch("(.-)\r?\n") do
    if line:match("^%s*```") then
      in_code = not in_code
      out[#out + 1] = in_code and "┌────" or "└────"
    elseif in_code then
      out[#out + 1] = "│ " .. line
    else
      local hashes, title = line:match("^(#+)%s+(.-)%s*#*%s*$")
      if hashes then
        title = inline(title)
        out[#out + 1] = title
        if #hashes == 1 then
          out[#out + 1] = string.rep("═", width(title))
        elseif #hashes == 2 then
          out[#out + 1] = string.rep("─", width(title))
        end
      elseif line:match("^%s*[-*_][-*_%s]*$") and select(2, line:gsub("[-*_]", "")) >= 3 then
        out[#out + 1] = string.rep("─", 24)
      elseif line:match("^%s*[-*+]%s+%[[ xX]%]%s") then
        local indent, mark, rest = line:match("^(%s*)[-*+]%s+%[([ xX])%]%s+(.*)$")
        out[#out + 1] = indent .. (mark == " " and "☐ " or "☑ ") .. inline(rest)
      elseif line:match("^%s*[-*+]%s+") then
        local indent, rest = line:match("^(%s*)[-*+]%s+(.*)$")
        out[#out + 1] = indent .. "• " .. inline(rest)
      elseif line:match("^%s*>%s?") then
        out[#out + 1] = "▍ " .. inline(line:gsub("^%s*>%s?", ""))
      else
        out[#out + 1] = inline(line)
      end
    end
  end
  -- Sin la línea vacía que agrega el "\n" final.
  if out[#out] == "" then out[#out] = nil end
  return table.concat(out, "\n")
end

nido.preview.register {
  mime = { "text/markdown", "text/x-markdown" },
  render = function(path, _width, _height)
    local src, err = nido.fs.read(path, MAX + 1)
    if not src then
      return { kind = "error", text = err }
    end
    local cut = #src > MAX
    if cut then src = src:sub(1, MAX) end
    local text = M.render_text(src)
    if cut then text = text .. "\n\n… (se muestran los primeros 64 KiB)" end
    return { kind = "text", text = text, language = "markdown" }
  end,
}

return M
