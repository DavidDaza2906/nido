# RFC 0010 — W3-7: menú contextual del encabezado de columnas

Estado: **aplicado** en W4-8 (ver el final).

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

## Aplicado (W4-8)

- `MenuContext::Header`, `MenuTarget::Column(ColumnId)`, `Menus::header` (con valor por defecto
  en `defaults/menus.toml`) y su caso en `Menus::for_context`/`Menus::actions`.
- `win.context_menu { header = true, column = "<id>" }` abre el menú sin tocar la selección.
- `view.toggle_column { column }`: agrega o quita una columna de la vista de lista (la de nombre
  no se quita; una columna que se agrega vuelve a su lugar según `layout.list_columns`; si se
  quita la columna por la que se ordena, el orden vuelve al nombre). `view.sort` acepta además
  `column` cuando no hay `key` (lo que aporta el menú).
- `nido_ui::list`: el encabezado informa `HitTarget::Header` y `hit_args` aporta `column`; el
  panel del binario (`views.rs`) reenvía ese `hit_args` cuando no hay entrada. `keymap.toml`:
  `mouse:right@header` → `win.context_menu { header = true }`.
- `validate.rs` de `nido-config` valida la lista `header`; `nido-lua` acepta `"header"` como
  contexto de `nido.menu.add`.
- Menú por defecto: «Ordenar por esta columna», «Orden descendente» y el submenú «Columnas»
  (tamaño, modificado, tipo, permisos).
