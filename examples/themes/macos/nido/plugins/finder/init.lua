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
