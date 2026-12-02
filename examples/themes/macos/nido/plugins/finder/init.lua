-- finder: atajos de Finder (con ctrl en lugar de cmd). Parte del tema "macos".
local function go(keys, path)
  nido.keymap.bind(keys, "nav.go", { path = path })
end

nido.keymap.bind("space", "view.toggle_preview")      -- Vista rápida
nido.keymap.bind("ctrl+shift+g", "nav.edit_path")     -- Ir a la carpeta…
nido.keymap.bind("ctrl+up", "nav.up")                  -- carpeta contenedora
nido.keymap.bind("ctrl+down", "nav.open")              -- abrir
nido.keymap.bind("ctrl+backspace", "ops.trash")        -- mover a la papelera
nido.keymap.bind("ctrl+i", "open.properties")          -- Obtener información
go("ctrl+shift+h", "~")
go("ctrl+shift+d", "~/Desktop")
go("ctrl+shift+o", "~/Documents")
go("ctrl+alt+l", "~/Downloads")

-- Fechas como Finder: "Today at 10:18", "Yesterday at 9:05", "2 Dec 2026 at 10:18".
local function dia(t)
  local d = os.date("*t", t)
  return os.time { year = d.year, month = d.month, day = d.day, hour = 12 }
end

nido.column.register {
  id = "modified",
  title = "Date Modified",
  width = 170,
  value = function(entry)
    local t = entry.mtime
    if not t then return nil end
    local hora = os.date("%H:%M", t):gsub("^0", "")
    local dias = math.floor((dia(os.time()) - dia(t)) / 86400 + 0.5)
    if dias == 0 then return "Today at " .. hora end
    if dias == 1 then return "Yesterday at " .. hora end
    return (os.date("%d %b %Y", t):gsub("^0", "")) .. " at " .. hora
  end,
}
