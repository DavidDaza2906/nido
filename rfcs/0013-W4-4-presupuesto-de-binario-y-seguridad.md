# RFC 0013 —: los arreglos de seguridad no entran en el presupuesto de binario

- Ola y tarea: W4-4
- Qué contrato: PLAN.md §1 (presupuesto de binario, 13 MB tras el RFC 0007) y
  `[profile.release]` del `Cargo.toml` raíz

## Problema

Al cerrar la ola 3 el release medía 13 626 696 B: **4,8 KB** por debajo del tope de 13 MB
(13 631 488 B). La revisión de seguridad de W4-4 necesita código nuevo y con todo puesto el
release mide **13 670 088 B** (+43,4 KB, 38,6 KB por encima del tope). Medido con
`cargo build --release -p nido` y `stat -c %s target/release/nido`:

| Qué | Aporte aproximado | Por qué no se puede quitar |
|---|---|---|
| Patrones de Lua con reloj (`nido-lua/src/patron.rs` + preludio) | ~23 KB | `string.find`/`gsub`… de LuaJIT corren enteros en C: `("a"):rep(2e4):find(".-.-.-.-b")` cuelga la UI para siempre, y la búsqueda literal es O(n·m) (PLAN §8 pide 200 ms por llamada). |
| Resto de `nido-lua` (ciclos en conversiones, tope de `fs.read`, colas, pila nativa) | ~7,5 KB | Cada uno es un cuelgue o un pánico que hoy un plugin puede provocar. |
| Tope de salida de `Spawn` con respuesta (`nido-open`) | ~6,9 KB | `nido.cmd.run{argv={"yes"}, on_done=…}` llenaba la memoria de nido. El hilo extra para stderr es lo caro, y sin él un hijo que llena stderr se traba. |
| Comillas de shell en `Exec=`, rutas del portal, `-spd`/`./@` en herramientas | ~4,7 KB | Inyección de comandos con nombres de archivo y metida de archivos ajenos. |

Probé a achicarlo sin quitar arreglos: los patrones pasaron de Rust entero (+50 KB) a Rust solo
para emparejar y lo demás en Lua (+23 KB); usar `Box<dyn Read>` en vez de genéricos en `Spawn`
dio más grande. Lo que queda es el mínimo razonable sin tocar el perfil.

## Cambio propuesto

Una de dos (las dos sin tocar código):

1. **`opt-level = "s"` para `zbus` y `toml`** (los dos crates más grandes que no están en el camino
   caliente del pintado):

   ```toml
   [profile.release.package.zbus]
   opt-level = "s"
   [profile.release.package.toml]
   opt-level = "s"
   ```

   Medido con W4-4 puesto (antes del último arreglo de búsqueda literal, ~0,6 KB): **13 553 416 B**
   (−116 KB; ~77 KB de margen bajo los 13 MB).
   Comando: `CARGO_TARGET_DIR=target/w44-zbus-s cargo build --release -p nido --config
   'profile.release.package.zbus.opt-level="s"' --config 'profile.release.package.toml.opt-level="s"'`.
   zbus solo atiende el portal (un pedido cada tanto) y toml solo lee la config al arrancar y al
   recargar; habría que confirmar con W4-2 que el arranque no se resiente (no lo medí).
2. Subir el tope a **13,25 MB**.

## A quién afecta

- `check.sh` falla en la rama `ola-4/W4-4` solo en el último paso (presupuesto de binario):
  fmt, clippy y todos los tests pasan.
- Las otras tareas de la ola 4 también agregan código con 4,8 KB de margen: la opción 1 les da
  aire a todas.

## Estado

Propuesto. Lo decide el coordinador al integrar la ola 4.
