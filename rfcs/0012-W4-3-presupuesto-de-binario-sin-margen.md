# RFC 0012 —: el presupuesto de binario no tiene margen y su medida depende del `target/`

- Ola y tarea: W4-3
- Qué contrato: PLAN.md §1 (binario ≤ 13 MB) y el último paso de `check.sh`

## Problema

Al cerrar la ola 3 el binario medía 12,99 MB: quedaban **~9,6 KB** de margen bajo 13 MB
(13 631 488 B). Con eso, la medida deja de ser confiable:

| Mismo código (rama `ola-4/W4-3`) | Tamaño de `target/release/nido` |
|---|---|
| `target/` del worktree con artefactos de builds anteriores | 13 663 560 B (**se pasa**) |
| el mismo `target/` tras `cargo clean --release` | 13 627 464 B (pasa) |
| `CARGO_TARGET_DIR` nuevo en el scratchpad | 13 627 464 B |

La diferencia (≈ 36 KB, casi todo `.text`) no viene del código: con un `target/` "sucio" el
enlazador recibe funciones de más (el listado de FDE de `.eh_frame` muestra ~12 KB de
funciones que no están en el build limpio). La base `88f2b45` mide además 13 621 864 B o
13 626 696 B según la carpeta (las rutas de los fuentes entran en `.rodata`).

O sea: con 4–10 KB de margen, que `check.sh` pase o no depende de qué se compiló antes en ese
`target/`, y siete tareas de la ola 4 suman código a la vez.

## Cambio propuesto

1. `check.sh` mide el binario en un `CARGO_TARGET_DIR` propio y limpio (por ejemplo
   `target/presupuesto`, borrado antes de medir), o al menos hace `cargo clean --release -p nido`
   antes del `build`.
2. Subir el tope a 13,25 MB, o recortar por crate (lo que el RFC 0007 dejó como mejora:
   `toml`, `harfrust`, `image`), para tener un margen que no se coma una sola tarea.

## Qué hizo W4-3 mientras tanto

- Midió en un `target/` limpio (`cargo clean --release`): 13 627 464 B, +0,8 a +5,6 KB sobre la
  base según con cuál se compare.
- Compensó lo que agrega (pintar directo en el shm, LRU de miniaturas, soltar buffers) quitando
  código: tiny-skia se elige al construir el lienzo (con `Backend::Vello` constante el binario
  ya no lleva su rasterizador), y las podas LRU ordenan un `Vec<u64>` en vez de tuplas (un
  `sort` genérico menos por caché).

## A quién afecta

- Al coordinador (PLAN §1, `check.sh`) y a cualquier tarea que agregue código en la ola 4.
