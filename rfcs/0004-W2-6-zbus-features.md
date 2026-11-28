# 0004: la dependencia `zbus` del workspace no compila

- Ola y tarea: W2-6 (también afecta a W2-8, `nido-portal`)
- Qué contrato: `Cargo.toml` raíz, `[workspace.dependencies]`

## Problema
El workspace declara:

```toml
zbus = { version = "6", default-features = false, features = ["blocking-api", "async-io"] }
```

zbus 6.x ya no tiene las features `blocking-api` ni `async-io` (el API bloqueante siempre está
y el ejecutor ya viene con `default-rt`). Cualquier crate que escriba `zbus.workspace = true`
falla al resolver: `depends on zbus with feature async-io but zbus does not have that feature`.
Además zbus 6 **no tiene API bloqueante** (`zbus::blocking` desapareció): el equivalente es el
API asíncrono con `zbus::block_on(...)` desde hilos propios, sin tokio. Así lo usa `nido-devices`;
`nido-portal` (que además sirve objetos) debería hacer lo mismo o correr su conexión en un hilo
con `block_on`. Las tareas no pueden tocar el `Cargo.toml` raíz, así que W2-6 desarrolló y probó contra una copia
de scratch con la línea corregida.

## Cambio propuesto
En el `Cargo.toml` raíz:

```toml
zbus = { version = "6", default-features = false, features = ["default-rt", "proxy", "service"] }
```

- `default-rt`: conexión y ejecutor interno (async-io, sin tokio). Imprescindible.
- `proxy`: macro `#[proxy]` y `blocking::Proxy`.
- `service`: macro `#[interface]`. Solo la usan los tests de `nido-devices` (un udisks falso en un
  bus privado).

## A quién afecta
`nido-devices` (W2-6) y `nido-portal` (W2-8). Hasta que se aplique, `cargo build` del workspace
con `zbus.workspace = true` no resuelve.

## Estado

Aplicado en la integración de la ola 2: `zbus = { version = "6", default-features = false, features = ["default-rt", "proxy", "service"] }`. nido-portal sigue con su cliente D-Bus propio (`dbus.rs`); pasarlo a zbus queda como decisión pendiente.
