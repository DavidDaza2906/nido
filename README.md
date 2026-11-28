# nido

Explorador de archivos para Wayland, en Rust y sin toolkit: dibuja por software, pesa unos
pocos MB, se maneja igual de bien con mouse que con teclado, y se personaliza entero con TOML
y plugins Lua.

**Estado:** ola 0 terminada (contratos y esqueleto). Todavía no abre una ventana. El plan
completo está en [`PLAN.md`](PLAN.md).

```sh
./check.sh                 # fmt + clippy + tests + presupuesto de binario
cargo run -p nido -- actions
cargo run -p nido -- defaults keymap
```

| Carpeta | |
|---|---|
| `crates/nido-core` | contratos: estado, acciones, comandos, eventos, configuración |
| `crates/nido-*` | un crate por pieza; ver la tabla de la §3 de `PLAN.md` |
| `defaults/` | configuración por defecto (se compila dentro del binario) |
| `templates/` | plantilla de matugen para el tema |
| `docs/lua-api.md` | API de plugins v1 |
| `rfcs/` | cómo proponer cambios a los contratos |
