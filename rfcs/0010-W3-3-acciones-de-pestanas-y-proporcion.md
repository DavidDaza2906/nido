# 0010: acciones de pestañas por id y proporción de la vista dividida

- Ola y tarea: W3-3
- Qué contrato: `nido_actions` (`tab.*`, `pane.*`); la convención de argumentos de destino de
  `nido_core::action` (`tab`)

## Problema

La barra de pestañas y el arrastre de la vista dividida funcionan con las acciones de hoy, pero
con rodeos que cuestan o que no son del todo correctos. Ninguno bloquea.

1. **Activar una pestaña por id.** `tab.goto` solo recibe `n` (1-based), y `n = 9` significa
   "la última" (como en los navegadores). Un clic sobre la novena pestaña de una lista de más de
   nueve activaría la última. Rodeo: `tab.goto n=1` y ocho `tab.next` (ver
   `nido_ui::tabs::activate_actions`). Funciona, pero son nueve acciones para un clic.
2. **La proporción de la vista dividida.** El separador del esqueleto se arrastra y cambia el
   ancho de los paneles en el árbol de widgets, pero `Panes::Split::ratio` del estado no se
   entera: no hay acción que lo escriba. Consecuencia: la proporción no se guarda en el estado
   (ni en un fixture de `nido shot --save-state`), y no sobrevive a recrear la `Ui` (por ejemplo
   al recargar `layout.toml` o `theme.toml`).
3. **Mover una pestaña a un panel.** Arrastrar una pestaña a la otra mitad se resuelve hoy como
   `nav.go` (abrir su ubicación en ese panel) más `tab.close` de la pestaña de origen, y si hay un
   solo panel, además `pane.toggle_split` y `pane.focus_other`. Pierde el historial y la
   selección de la pestaña movida, y si esa pestaña tenía vista dividida solo se lleva el panel
   con foco.
4. **Reordenar a una posición.** `tab.move_left` y `tab.move_right` mueven un lugar; arrastrar
   tres lugares emite tres acciones.

## Cambio propuesto

```text
tab.goto      args: n  |  tab            # `tab` (id) gana sobre `n`; con `tab` no hay caso especial del 9
tab.move_to   args: tab (opcional), to    # posición 0-based; la activa sigue siendo la misma pestaña
pane.set_ratio args: ratio                # 0.1…0.9, el ancho de la izquierda; solo con vista dividida
tab.to_pane   args: tab, pane | side      # mueve el `Pane` entero (historial, selección) al panel destino
                                          # (o lo agrega como segundo panel si la pestaña tiene uno solo)
```

- `tab.goto { tab }`: `index_of(w, args)` ya existe en `nido-actions/src/tab.rs`.
- `pane.set_ratio`: `Panes::Split { ratio }`; la UI la manda al soltar el separador (hoy el
  esqueleto no emite nada: `SplitterState` no tiene respuesta). Requiere que `nido-ui` avise al
  soltar (`Response::actions`), lo que toca `core/` y no es de W3-3.
- Sin cambios en `nido-core`: son acciones nuevas (más ids en `BUILTIN`) y un argumento que ya
  está en la convención.

## Qué se hizo mientras tanto

- `nido_ui::tabs::{activate_actions, reorder_actions, drop_actions}` arman los rodeos de arriba
  como listas de acciones existentes; cuando existan las nuevas, cambia solo ese archivo.
- El separador sigue siendo del esqueleto; la proporción vive en el árbol hasta que exista
  `pane.set_ratio`.
