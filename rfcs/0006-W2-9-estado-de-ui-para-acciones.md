# 0006: estado de UI que las acciones integradas no pueden expresar

- Ola y tarea: W2-9
- Qué contrato: `nido_core::state` (`Window`, `Modal`) y `nido_core::command::Command`

## Problema

Cinco acciones de `BUILTIN` necesitan un estado o un comando que hoy no existe. W2-9 las
implementó con un rodeo que funciona, pero que tiene un costo; este RFC propone el cambio limpio.
Ninguna está bloqueada.

1. **`nav.edit_path`** ("barra de ruta en modo texto"). No hay dónde guardar que la barra de ruta
   está en edición. Rodeo: conmuta `State::layout.pathbar` entre `Text` y `Crumbs` (con `on` para
   forzar). Costo: es un ajuste de configuración, no un estado transitorio; la UI tiene que volver
   a mandar `nav.edit_path { on = false }` al confirmar o con Escape, y una recarga de
   `layout.toml` lo pisa.
2. **`ops.compress`** ("Comprimir…" en `menus.toml`). No hay diálogo para elegir nombre y formato.
   Rodeo: arma `<nombre>.<format>` en la carpeta del panel (`format` por defecto `zip`) o usa
   `dest`. Costo: si el archivo ya existe, el usuario ve el diálogo de conflicto de `nido-ops` en
   vez de poder elegir otro nombre antes.
3. **`ops.drop` con `action = "ask"`** (y `drag_*_fs = "ask"` de `config.toml`). No hay diálogo
   "copiar / mover / cancelar aquí". Rodeo: copia y deja un aviso `Info`.
4. **`win.help`**. No hay diálogo de ayuda. Rodeo: abre la paleta de comandos (que ya lista cada
   acción con su atajo).
5. **`win.reload_config`**. No hay un `Command` para pedir la recarga. Rodeo: manda
   `Command::Plugin { plugin: "nido", name: "reload_config" }`, un nombre reservado que el binario
   debe atender **antes** de `nido-lua` (que no tiene ningún plugin llamado `nido`).

## Cambio propuesto

```rust
// state.rs
pub struct Window { /* … */ pub editing_path: bool }          // 1
pub enum Modal {
    /* … */
    Compress { pane: PaneId, paths: Vec<PathBuf> },           // 2: la UI elige nombre y formato y
                                                              //    vuelve a llamar ops.compress {dest}
    DropAsk { pane: PaneId, dest: PathBuf, paths: Vec<PathBuf> }, // 3: la UI responde con ops.drop {action}
    Help,                                                     // 4
}
// command.rs
pub enum Command { /* … */ ReloadConfig }                     // 5
```

Con eso:

- `nav.edit_path` pone `editing_path = true`; `win.escape` y la confirmación lo apagan, y
  `layout.pathbar` queda solo como configuración.
- `ops.compress` sin `dest` empuja `Modal::Compress`; con `dest` hace el trabajo (ya es así).
- `ops.drop` con `ask` empuja `Modal::DropAsk`.
- `win.help` empuja `Modal::Help`.
- `win.reload_config` manda `Command::ReloadConfig` (lo atiende el binario).

## A quién afecta

- `nido-core`: los tres tipos de arriba (cambios aditivos; `Modal` y `Command` son `enum`s sin
  `#[non_exhaustive]`, así que los `match` exhaustivos de `nido-ui` y del binario tienen que
  cubrir las variantes nuevas).
- W2-1…W2-5 (`nido-ui`): dibujar y despachar `editing_path`.
- W3-6 (diálogos): `Compress`, `DropAsk`, `Help`.
- W3-1 (binario): `ReloadConfig`; mientras no exista, atender `Plugin { plugin: "nido" }`.
- W2-9 (`nido-actions`): cambiar los cinco rodeos por el estado nuevo (cambio de unas diez líneas
  y sus tests).

## Estado

Aplicado antes de la ola 3 (coordinador). Ver el commit "aplicar RFCs 0002, 0003 y 0006".
