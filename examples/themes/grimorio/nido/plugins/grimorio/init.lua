-- grimorio: runas, fechas contadas en lunas y conjuros. Parte del tema "grimorio".

-- Una runa del futhark antiguo según la clase de archivo.
-- La runa y su clase, como en la ficha de un objeto: "ᛟ Hall", "ᚱ Chronicle".
local runas = {
  dir = "ᛟ  Hall",                               -- othala: heredad, la casa
  image = "ᛋ  Vision", video = "ᛋ  Vision",      -- sowilo: el sol, lo que se ve
  audio = "ᛚ  Song",                             -- laguz: el agua, lo que fluye
  text = "ᚨ  Lore",                              -- ansuz: la palabra
  archive = "ᛒ  Hoard",                          -- berkano: lo que guarda
  code = "ᚲ  Rune-craft",                        -- kaunan: la antorcha, el oficio
  pdf = "ᚱ  Chronicle",                          -- raido: el viaje, la crónica
}
local ext_clase = {
  zip = "archive", tar = "archive", gz = "archive", xz = "archive", ["7z"] = "archive", rar = "archive",
  rs = "code", py = "code", lua = "code", js = "code", ts = "code", c = "code", h = "code", sh = "code", go = "code",
  pdf = "pdf", md = "text", txt = "text", csv = "text", doc = "text", odt = "text",
}

nido.column.register {
  id = "sigil",
  title = "Kind",
  width = 140,
  value = function(entry)
    if entry.kind == "dir" then return runas.dir end
    local ext = entry.name:match("%.([%w]+)$")
    local clase = ext and ext_clase[ext:lower()]
    if not clase and entry.mime then clase = entry.mime:match("^(%a+)/") end
    return runas[clase or ""] or "ᛁ  Relic"     -- isa: hielo, lo quieto
  end,
}

-- La edad contada como en las crónicas.
local numeros = { "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve" }
local function n(k) return numeros[k] or tostring(k) end

nido.column.register {
  id = "age",
  title = "Inscribed",
  width = 190,
  value = function(entry)
    local t = entry.mtime
    if not t then return nil end
    local s = os.time() - t
    if s < 3600 then return "within the hour" end
    if s < 86400 then return "this very day" end
    local d = math.floor(s / 86400)
    if d == 1 then return "yestereve" end
    if d < 7 then return n(d) .. " days past" end
    if d < 29 then return n(math.floor(d / 7)) .. (d < 14 and " sennight past" or " sennights past") end
    if d < 365 then return n(math.floor(d / 29.5)) .. (d < 59 and " moon past" or " moons past") end
    return "in the year " .. os.date("%Y", t)
  end,
}

-- Conjuros.
nido.keymap.bind("ctrl+shift+n", "ops.mkdir")           -- alzar una cámara nueva
nido.keymap.bind("ctrl+h", "view.toggle_hidden")         -- revelar lo oculto
nido.keymap.bind("shift+delete", "ops.delete")           -- desterrar para siempre
nido.keymap.bind("alt+up", "nav.up")
nido.keymap.bind("alt+left", "nav.back")
nido.keymap.bind("alt+right", "nav.forward")
