# 0008: acciones para plegar, ocultar y reordenar en la barra lateral

- Ola y tarea: W3-2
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

## Por qué no se hizo ahora

Agregar acciones a `BUILTIN` y campos a `SidebarState` es cambio de contrato de `nido-core`, que
W3-2 no puede tocar.
