# 0010: el binario completo no entra en 8 MB y la RAM depende del tamaño de la ventana

- Ola y tarea: W3-1
- Qué contrato: PLAN.md §1 (presupuestos) y `[profile.release]` del `Cargo.toml` raíz

## Problema

Hasta la ola 2 el binario `nido` no enlazaba casi nada (era un stub), así que `check.sh` medía
~1 MB. Con todo cableado (W3-1), el enlazador ya no descarta los crates y el release mide:

| `opt-level` (resto del perfil igual: LTO fat, 1 CGU, strip, `panic = "unwind"`) | Tamaño |
|---|---|
| `3` (el actual) | **12,54 MB** (12 535 448 B) |
| `"s"` | 9,48 MB (9 478 920 B) |
| `"z"` | 8,83 MB (8 827 512 B) |

Medido con `CARGO_PROFILE_RELEASE_OPT_LEVEL=… CARGO_TARGET_DIR=target/size-… cargo build
--release -p nido` (sin tocar el `Cargo.toml` raíz). Ni con `"z"` se llega a 8 MB.

Desglose del `.text` (10,2 MB) por crate, con `nm -S` sobre un build sin strip (KB):

```
core 1446 (genéricos instanciados de todos)  zbus 538  harfrust 441  std 431  toml 392
nido 355  read_fonts 325  alloc 295  skrifa 279  wayland_client 260  vello_cpu 254
usvg 239  nido_core 204  image_webp 203  nido_ui 200  mlua 197  tiny_skia 191  image 191
fearless_simd 191  hashbrown 187  zune_jpeg 185  nido_px 182  nido_wl 138  nido_ops 138 …
```

Más `.eh_frame` 712 KB y `.gcc_except_table` 49 KB (por `panic = "unwind"`, que es una decisión
cerrada). Ningún crate solo explica el exceso: es la suma del stack decidido (zbus + texto con
harfrust/skrifa + SVG con usvg/resvg/tiny-skia + `image` con webp/jpeg/gif + LuaJIT + toml).
La medición de la §2.1 (2,75 MB) era solo el stack de dibujo.

En RAM pasa algo parecido: con la ventana que Hyprland le da en mosaico (1250×1306 lógicos, escala
1) el RSS en reposo en `$HOME` es ~54 MB, de los cuales:

- 6,5 MB el lienzo de `nido-px` + 6,4 MB el buffer shm de `nido-wl` (se copian uno al otro);
  crecen con el área: a 2520×1306 son 13 + 13 MB;
- ~9,4 MB las páginas del propio ejecutable (12,5 MB) que se tocan;
- ~5 MB de bibliotecas compartidas (libc, fontconfig + freetype, que arrastra fontique; glib);
- el resto (~20 MB) heap: fuentes, iconos rasterizados, textos en caché, miniaturas (tope 8 MB).

25 MB solo es alcanzable con una ventana chica (~1000×680) y sin miniaturas en memoria.

## Cambio propuesto

1. **Presupuesto de binario**: subirlo a **13 MB** con el perfil actual, o pasar a
   `opt-level = "s"` en `[profile.release]` (−24 %, 9,5 MB) y fijar el presupuesto en 10 MB. Lo
   caliente (rasterizar con `vello_cpu`, dar forma al texto) se puede dejar en 3 con
   `[profile.release.package.vello_cpu] opt-level = 3` (y `parley`, `harfrust`) si el pintado se
   resiente; habría que medirlo.
2. **Presupuesto de RAM**: medirlo con un tamaño de ventana fijo (el `general.width/height`
   por defecto, 1000×680) y con escala 1, o expresarlo como "≤ 25 MB + 2 × ancho × alto × 4 B".
   Bajar el doble buffer (pintar directo en el buffer shm de `nido-wl`) ahorraría un lienzo
   entero, pero cambia la API de `nido-px`/`nido-wl` (`Canvas` sobre memoria ajena).

## A quién afecta

- `check.sh` falla hoy en el último paso (presupuesto de binario) aunque fmt, clippy y los tests
  pasan. W3-1 no puede tocar el `Cargo.toml` raíz ni el PLAN.
- `nido-px` y `nido-wl` si se elige pintar directo en el buffer compartido.

## Estado

Aplicado por el coordinador al cerrar la etapa A de la ola 3, por decisión de la dueña del proyecto:

- Binario: el presupuesto sube a **13 MB** con el perfil actual. Recortar por crate (toml, harfrust, image) queda como mejora, no como bloqueo.
- RAM: **≤ 50 MB** medidos con una ventana de 1000×680. En la ola 4 se pinta directo en el buffer shm para no tener dos copias del cuadro; la meta es unos 30 MB.
