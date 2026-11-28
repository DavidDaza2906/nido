# 0005: `zbus` 6 no tiene `blocking-api` ni `async-io`

- Ola y tarea: W2-8 (afecta también a W2-6)
- Qué contrato: `[workspace.dependencies] zbus` del `Cargo.toml` raíz (PLAN.md §2, fila D-Bus)

## Problema

El `Cargo.toml` raíz declara:

```toml
zbus = { version = "6", default-features = false, features = ["blocking-api", "async-io"] }
```

Pero `zbus` 6.x (6.0.0 … 6.5.0, revisado en el índice de crates.io el 2026-11-28) es una
reescritura y sus features son `comms`, `service`, `proxy`, `default-rt`, `tokio`, … Ya no
existen `blocking-api` ni `async-io`. En cuanto un crate escribe `zbus.workspace = true`, cargo
no puede resolver **el workspace entero**:

```
package `nido-portal` depends on `zbus` with feature `async-io` but `zbus` does not have that feature.
```

Las features `blocking-api` + `async-io` (la decisión de la §2: "sin tokio") existen solo en
`zbus` 5.x (5.0 … 5.19).

## Cambio propuesto

Una de dos, a elección del coordinador:

1. **(recomendada)** fijar la serie 5, que es la que la §2 describe:
   ```toml
   zbus = { version = "5", default-features = false, features = ["blocking-api", "async-io"] }
   ```
2. o dejar `zbus` fuera: W2-8 ya no lo necesita (ver abajo).

## Cómo lo rodeó W2-8

`nido-portal` habla D-Bus con un cliente mínimo propio sobre `std::os::unix::net::UnixStream`
(`crates/nido-portal/src/dbus.rs`, ~600 líneas: autenticación `EXTERNAL`, `Hello`,
`RequestName`, serialización completa de tipos y un hilo lector bloqueante, cero CPU en
reposo). No usa ninguna dependencia nueva y no pasa por `zbus`. Si el coordinador prefiere
`zbus` 5, el cambio queda encerrado en `dbus.rs` + `server.rs`: la API pública
(`Server`, `Request`, `Reply`) no cambia.

## A quién afecta

- W2-6 (`nido-devices`, udisks2): no puede usar `zbus` hasta que se aplique la opción 1.
- W2-8: ninguno (ya rodeado).

## Estado

Aplicado en la integración de la ola 2: `zbus = { version = "6", default-features = false, features = ["default-rt", "proxy", "service"] }`. nido-portal sigue con su cliente D-Bus propio (`dbus.rs`); pasarlo a zbus queda como decisión pendiente.

Actualización (W3-9): nido-portal ya usa zbus 6 (`Builder` + `ObjectServer` con `#[interface]`, un hilo `nido-portal` que corre `zbus::block_on`); `dbus.rs` se borró. La API pública (`Server`, `Request`, `Reply`) no cambió y los tests de integración de la ola 2 pasan sin tocarlos. Decisión cerrada.
