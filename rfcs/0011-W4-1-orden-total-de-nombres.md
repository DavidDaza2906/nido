# RFC 0011 — W4-1: `natural_cmp` no es un orden total con nombres UTF-8 inválidos

Estado: aplicado en la integración de la ola 4 (los dos tests que lo reproducen ya no son `#[ignore]`).

## Problema

`nido_core::sort::natural_cmp` compara por caracteres (con plegado de acentos) cuando los dos
nombres son UTF-8 válido y por bytes (`natural_bytes`) cuando alguno no lo es. Mezclados, el
resultado no es transitivo. Ejemplo (los tres en la misma carpeta):

- `é` < `f` (por caracteres: `é` pliega a `e`),
- `f` < `g\xff` (por bytes: `f` < `g`),
- `g\xff` < `é` (por bytes: `0x67` < `0xc3`).

`slice::sort_by` (Rust >= 1.81) puede entrar en **pánico** ("user-provided comparison function
does not correctly implement a total order") o dejar la lista en un orden arbitrario. Basta un
archivo con un nombre en Latin-1 (un `.zip` viejo extraído, un USB con otra codificación) para
exponerlo al ordenar una carpeta. El test es
`crates/nido-fs/tests/adversario.rs::orden_por_nombre_es_total_con_utf8_invalido` (hoy `ignore`).

## Cambio propuesto (en `crates/nido-core/src/sort.rs`, de solo lectura para W4-1)

Usar siempre la misma clave: el nombre decodificado con `to_string_lossy` (los bytes inválidos
pasan a U+FFFD) y desempatar por bytes. Una clave fija por nombre da un preorden y el desempate
lo vuelve total. Además se puede borrar `natural_bytes`.

```rust
pub fn natural_cmp(a: &OsStr, b: &OsStr) -> Ordering {
    natural_chars(&a.to_string_lossy(), &b.to_string_lossy()).then_with(|| a.as_bytes().cmp(b.as_bytes()))
}
```

Para nombres válidos (el caso normal) `to_string_lossy` no copia (`Cow::Borrowed`). Después de
aplicarlo, quitar el `#[ignore]` del test.
