# bench/

Mediciones de nido fuera del workspace (no inflan el `Cargo.lock` del proyecto).

## `presupuestos.sh`: los presupuestos de PLAN.md §1

```sh
bench/presupuestos.sh                          # todo; sale con 1 si algún presupuesto se rompe
SIN_BANCO=1 bench/presupuestos.sh              # sin las medidas sin compositor (10k, scroll)
NIDO_BIN=target/release/nido bench/presupuestos.sh   # medir ese binario (no compila nido)
CORRIDAS=9 TOPE_CUADRO_MS=80 bench/presupuestos.sh  # más corridas, otro tope
```

Corre desde cualquier carpeta. Necesita una sesión Wayland para el primer cuadro, la RAM y los
despertares (en Hyprland además fija la ventana en 1000×680 con `hyprctl dispatch`, solo a esa
ventana); sin sesión mide solo el binario, las 10 000 entradas y el scroll. Usa `jq` para leer
`hyprctl clients -j`.

| # | Qué | Cómo | Tope |
|---|---|---|---|
| 1 | binario release | `cargo build --release -p nido`, tamaño del archivo | 13 MB |
| 2 | primer cuadro con entradas en `$HOME`, en caliente | 1 vuelta de calentamiento + 5, `NIDO_TIEMPOS=1`, mediana | 100 ms |
| 3 | RSS en reposo | `VmRSS` a los 3,5 s, ventana de 1000×680, mediana de 3 (sale bimodal: ~30 o ~41 MB) | 50 MB |
| 4 | despertares propios en reposo | `RUST_LOG=nido::run=trace` + `WAYLAND_DEBUG=1` en una carpeta quieta: un despertar sin nada de Wayland ni de la app antes | 0 |
| 5 | 10 000 entradas | `nido-bench app-10k`: navegar a la carpeta → primer cuadro con entradas, mediana de 5 | 60 ms |
| 6 | scroll en 10 000 (lista) | `nido-bench app-scroll`: 400 pasos de rueda, mediana por paso | 16,7 ms |

Los topes se cambian con `TOPE_BIN_MB`, `TOPE_CUADRO_MS`, `TOPE_RSS_MB`, `TOPE_10K_MS` y
`TOPE_SCROLL_MS`.

Seguridad: nido corre con `XDG_CONFIG_HOME`, `XDG_CACHE_HOME` y `XDG_DATA_HOME` en una carpeta
propia bajo `target/` que se borra al salir. Del usuario solo se lee: el nombre del tema de
iconos (GTK), la configuración de fontconfig (se copia) y sus fuentes e iconos de
`~/.local/share` (enlaces). Cada nido termina solo (`--salir-tras`).

Las medidas de tiempo dependen de la carga de la máquina: el resumen final imprime
`/proc/loadavg`. Con otros procesos compilando, el primer cuadro puede salir varias veces más
lento; para comparar dos binarios, intercalar sus corridas.

## `nido-bench`

`cargo run --release --features <f> -- <medida>`; ver la cabecera de `src/main.rs`. Las de la
app entera (`app-10k`, `app-scroll`, `app-pintar`) van con `--features app` y usan la misma
`App` que la ventana real, con `NullPlat` (pinta en memoria, sin compositor).

`run.sh` corre las comparaciones de pilas de texto y raster de PLAN.md §2.1.
