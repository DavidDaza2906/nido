-- aero: el Explorador de Windows 7. Atajos, fechas al estilo de Windows y un saludo.
-- Parte del tema "aero".

nido.keymap.bind("alt+left", "nav.back")
nido.keymap.bind("alt+right", "nav.forward")
nido.keymap.bind("alt+up", "nav.up")
nido.keymap.bind("backspace", "nav.back")
nido.keymap.bind("f2", "ops.rename")
nido.keymap.bind("f5", "nav.refresh")
nido.keymap.bind("ctrl+shift+n", "ops.mkdir")
nido.keymap.bind("alt+return", "open.properties")
nido.keymap.bind("shift+delete", "ops.delete")

-- Fecha como Windows 7: 12/2/2026 11:38 AM.
nido.column.register {
  id = "modified",
  title = "Date modified",
  width = 150,
  value = function(entry)
    local t = entry.mtime
    if not t then return nil end
    local d = os.date("*t", t)
    local h = d.hour % 12
    if h == 0 then h = 12 end
    return ("%d/%d/%d %d:%02d %s"):format(d.month, d.day, d.year, h, d.min, d.hour < 12 and "AM" or "PM")
  end,
}

-- "Abrir en una ventana nueva", en el menú de las carpetas, como en Vista.
nido.menu.add { context = "dir", action = "nav.open_new_window" }
