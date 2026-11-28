# 0001: `Widget::hit_args`, los argumentos de destino que conoce una hoja

- Ola y tarea: W2-1
- Qué contrato: `nido-ui::Widget` (trait congelado en la ola 0)
- Estado: **aplicado en `ola-2/W2-1` como adición compatible** (método nuevo con
  implementación por defecto). Este RFC lo deja asentado para que el coordinador lo apruebe o
  lo revierta; nadie tiene que cambiar código por él.

## Problema
`Ui::event` resuelve los botones del mouse con el keymap (`mouse:middle@entry` →
`nav.open_new_tab`) y, según la convención de `nido_core::action`, la UI tiene que agregar
`pane` y `entry` a los argumentos. `pane` lo sabe el núcleo (cada panel es un nodo del
árbol), pero **qué entrada** hay bajo el puntero solo lo sabe la vista (W2-2/W2-3), y
`Widget::hit` devuelve únicamente la zona (`HitTarget`), sin datos. Lo mismo pasa con `tab`
(barra de pestañas), `device` y `place` (barra lateral).

Sin esto, `mouse:middle@entry` llega a `nav.open_new_tab` sin `entry` y la acción abriría la
selección o el cursor en vez de lo que está bajo el puntero.

## Cambio propuesto
Un método más en `Widget`, con cuerpo por defecto (no rompe a quien no lo implementa):

```rust
/// Argumentos de destino que esta hoja conoce en `p` (`entry`, `tab`, `device`, `place`…).
/// La UI los agrega, sin pisar lo que trae el keymap, a la acción que dispara un botón del
/// mouse o la rueda sobre `p`; `pane` lo pone la UI sola.
fn hit_args(&self, _p: Point, _bounds: Rect) -> ActionArgs {
    ActionArgs::new()
}
```

`Ui` lo usa en el hit-test (`nido_ui::Hit::args`) y lo combina con `with_default`, así el
keymap siempre gana.

## A quién afecta
- W2-2 (lista) y W2-3 (cuadrícula): implementar `hit_args` devolviendo
  `ActionArgs::new().with("entry", ActionArgs::id_value(id.0))` para la entrada bajo `p`.
- W3-2 (barra lateral): `device` / `place`. W3-3 (pestañas): `tab`.
- Nadie más; quien no lo implementa sigue compilando igual.

## Estado

Aplicado en la ola 2 (método con cuerpo por defecto, compatible).
