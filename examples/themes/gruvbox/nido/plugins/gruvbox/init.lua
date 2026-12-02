-- gruvbox: atajos de vim/ranger y columnas como ls -l. Parte del tema "gruvbox".

-- Moverse como en ranger. Estas letras dejan de servir para la búsqueda por tipeo; las demás
-- siguen igual.
nido.keymap.bind("j", "sel.next")
nido.keymap.bind("k", "sel.prev")
nido.keymap.bind("h", "nav.up")
nido.keymap.bind("l", "nav.open")
nido.keymap.bind("g", "sel.first")
nido.keymap.bind("shift+g", "sel.last")
nido.keymap.bind("y", "ops.copy")
nido.keymap.bind("p", "ops.paste")
nido.keymap.bind("shift+d", "ops.trash")
nido.keymap.bind("z", "view.toggle_hidden")

-- Permisos como ls -l: drwxr-xr-x.
local tipo = { dir = "d", link = "l", file = "-", other = "?" }
local bits = { "r", "w", "x" }

nido.column.register {
  id = "perms",
  title = "Perms",
  width = 100,
  value = function(entry)
    local m = entry.mode
    if not m then return nil end
    local s = tipo[entry.kind] or "-"
    for i = 8, 0, -1 do
      local on = math.floor(m / 2 ^ i) % 2 == 1
      s = s .. (on and bits[(8 - i) % 3 + 1] or "-")
    end
    return s
  end,
}

-- Fecha ISO, que se ordena y se lee igual en todos lados: 2026-12-02 11:38.
nido.column.register {
  id = "date",
  title = "Modified",
  width = 140,
  value = function(entry)
    if not entry.mtime then return nil end
    return os.date("%Y-%m-%d %H:%M", entry.mtime)
  end,
}
