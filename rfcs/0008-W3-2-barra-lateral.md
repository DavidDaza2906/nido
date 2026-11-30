# 0008: acciones para plegar, ocultar y reordenar en la barra lateral

- Ola y tarea: W3-2
- Estado: **aplicado** en W4-8
- Qué contrato: `nido_core::action::BUILTIN` / `nido-actions`, `nido_core::state::SidebarState`

## Problema

La barra lateral pliega secciones, oculta lugares y reordena lugares arrastrando, pero no hay
ninguna acción integrada para eso y los widgets no escriben el `State`. Hoy:

- `SidebarState::collapsed` existe en el estado, pero nada lo modifica (solo se lee al crear el
  widget).
- `config.places` tiene `hidden`, pero solo se cambia editando `config.toml`.
- No hay dónde guardar un orden distinto de `config.places`.

## Rodeo aplicado

Los tres viven en el widget (`nido_ui::sidebar::Sidebar`) y duran lo que la ventana: plegar
(clic en el título), reordenar (arrastrar un lugar) y ocultar (`Sidebar::set_place_hidden`, sin
interfaz todavía). El widget respeta `SidebarState::collapsed` al crearse y los `hidden = true`
de `config.toml`. Nada se persiste.

## Cambio propuesto

Tres acciones (con argumentos de destino ya convencionales) y un campo:

```rust
// action.rs, BUILTIN
"sidebar.toggle_section", // args: section = "places" | "devices" | "network", on (opcional)
"sidebar.move_place",     // args: place (índice), before (índice o ausente = al final)
"sidebar.hide_place",     // args: place, on (opcional; alterna)

// state.rs
pub struct SidebarState { /* … */ pub place_order: Vec<usize> }  // permutación de config.places
```

- `sidebar.toggle_section` escribe `SidebarState::collapsed` (así también sobrevive a
  `save_state`/`load_state` y a `nido shot --accion`).
- `sidebar.move_place` y `sidebar.hide_place` reescriben `config.places` en memoria y mandan
  `Command::Plugin { plugin: "nido", name: "save_places" }` (nombre reservado, como pide
  RFC 0006 para `reload_config`) para que `nido-config` escriba el `config.toml` conservando
  comentarios, o bien solo cambian `place_order` y lo guarda `state.toml`.
- Un ítem "Ocultar" en `menus.toml` → `sidebar` llama a `sidebar.hide_place { place }`, que
  ya recibe `place` de `hit_args`.

El widget pasaría a leer `place_order`/`collapsed` del estado en vez de guardarlos, y a devolver
estas acciones en lugar de cambiar su copia local.

## Aplicado (W4-8)

- `BUILTIN` y `nido-actions/src/sidebar.rs`: `sidebar.toggle_section { section, on }` (`on = true`
  pliega, `false` despliega, sin `on` alterna), `sidebar.move_place { place, before }` (`before`
  ausente = al final) y `sidebar.hide_place { place, on }` (alterna si no hay `on`).
- `SidebarState::place_order` (con `#[serde(default)]`; un estado viejo sin el campo se lee) y
  `SidebarState::order(n)`: la permutación efectiva, o la natural si lo guardado ya no es una
  permutación de `config.places`.
- Se elige la segunda variante del RFC para el orden (`place_order` en el estado) y, para
  ocultar, se escribe `config.places[i].hidden` en memoria y se manda
  `Command::Plugin { nido, save_places }`. Todo sobrevive a `save_state`/`load_state`. Escribir
  `config.toml` en disco al recibir `save_places` **no** está hecho (el binario no lo atiende;
  llega como `Event::Plugin` sin consumidor): hace falta una edición de TOML que conserve
  comentarios.
- El widget (`nido_ui::sidebar::Sidebar`) lee plegado y orden del estado en cada layout y
  devuelve las acciones al hacer clic en un título (`sidebar.toggle_section`) o soltar un lugar
  arrastrado (`sidebar.move_place`); ya no guarda nada propio.
- `defaults/menus.toml`, menú `sidebar`: ítem «Ocultar» (`sidebar.hide_place { on = true }`).
- Integración de la ola 4: el binario atiende `nido`/`save_places` (`places::guardar_lugares`):
  edita en un hilo solo las líneas `hidden` de cada `[[places]]` de `config.toml` (conserva
  comentarios; si el archivo no define lugares, agrega la lista entera; detrás de un enlace de
  stow escribe el archivo real), y si no puede hacerlo sin riesgo, avisa.

## Por qué no se hizo ahora (W3-2)

Agregar acciones a `BUILTIN` y campos a `SidebarState` es cambio de contrato de `nido-core`, que
W3-2 no puede tocar.
