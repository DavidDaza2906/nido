-- catppuccin: atajos al estilo de los ricers (alt + hjkl) y una columna de edad relativa.
-- Parte del tema "catppuccin".

-- Moverse con alt + h/j/k/l, sin quitarle las letras sueltas a la búsqueda por tipeo.
nido.keymap.bind("alt+h", "nav.back")
nido.keymap.bind("alt+l", "nav.forward")
nido.keymap.bind("alt+j", "sel.next")
nido.keymap.bind("alt+k", "sel.prev")
nido.keymap.bind("alt+u", "nav.up")
nido.keymap.bind("alt+t", "open.terminal")
nido.keymap.bind("alt+y", "ops.copy_path")
nido.keymap.bind("alt+period", "view.toggle_hidden")

-- Edad relativa: "now", "5m ago", "3h ago", "yesterday", "4d ago", "2w ago", y la
-- fecha completa si pasó más de un año.
nido.column.register {
  id = "age",
  title = "Age",
  width = 110,
  value = function(entry)
    local t = entry.mtime
    if not t then return nil end
    local s = os.time() - t
    if s < 60 then return "now" end
    if s < 3600 then return ("%dm ago"):format(math.floor(s / 60)) end
    if s < 86400 then return ("%dh ago"):format(math.floor(s / 3600)) end
    local d = math.floor(s / 86400)
    if d == 1 then return "yesterday" end
    if d < 14 then return ("%dd ago"):format(d) end
    if d < 60 then return ("%dw ago"):format(math.floor(d / 7)) end
    if d < 365 then return ("%dmo ago"):format(math.floor(d / 30)) end
    return os.date("%Y-%m-%d", t)
  end,
}
