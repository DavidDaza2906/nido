# RFC 0010 — W3-7: menú contextual del encabezado de columnas

Estado: propuesta (sin aplicar). Se rodeó omitiendo la función.

## Problema

`PLAN.md` pide un menú en `mouse:right@header` (elegir qué columnas se ven, ordenar por la
columna). `nido_core::state::MenuContext` solo tiene `File`, `Dir`, `Empty`, `Sidebar`, `Tab` y
`Trash`, y `Menus` (`config.rs`) solo tiene una lista por cada uno. Sin un `Header` no hay dónde
guardar la lista en `menus.toml` ni cómo abrirlo con `win.context_menu`.

## Cambio propuesto (en nido-core, de solo lectura para W3-7)

1. `MenuContext::Header` y `OpenMenu::target = Some(MenuTarget::Column(ColumnId))` para saber
   sobre qué columna se hizo clic.
2. `Menus::header: Vec<MenuItem>` (con valor por defecto en `defaults/menus.toml`) y su caso
   en `Menus::for_context`.
3. `win.context_menu` acepta `header = true` (y `column = "<id>"`).
4. Acciones para el contenido: `view.toggle_column { column }` y `view.sort { key }` (esta ya
   existe).
5. `validate.rs` de `nido-config`: aceptar la clave `header` en `menus.toml`.

`W3-7` solo tendría que agregar `{ label = "Columnas", submenu = [...] }` al `menus.toml` por
defecto; el armado, los atajos y el atenuado ya los hace `MenuBuilder`.

## Mientras tanto

Nada: el clic derecho sobre el encabezado no abre ningún menú.
