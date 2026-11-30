-- carpetas-color: los iconos de carpeta toman el color de acento del tema de nido.
--
-- Con la plantilla de matugen (docs/matugen.md), ese color sale del fondo de pantalla: al
-- cambiarlo, matugen reescribe ~/.config/nido/theme.toml y las carpetas cambian solas. Las
-- sombras y los símbolos blancos de las carpetas (Descargas, Música…) se conservan.
--
-- Para un color fijo, cambiar COLOR por uno "#rrggbb" (por ejemplo "#e0a060").
--
-- Copiar a ~/.config/nido/plugins/carpetas-color/ para usarlo. Sin este plugin, las carpetas
-- quedan del color de tu tema de iconos.

local COLOR = "accent"

nido.on("startup", function()
  nido.run("view.folder_color", { color = COLOR })
end)
