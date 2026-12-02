//! Los procesos que lanza `nido.cmd.run` no deben sobrevivir al plugin que los pidió.
//!
//! Quien los lanza (`nido-open`) no devuelve el pid, así que cada uno sale marcado: el argv se
//! envuelve con `env NIDO_PLUGIN_SPAWN=<sesión>:<plugin> …`. La marca se hereda a los hijos y
//! nietos (aunque cambien de grupo o se desacoplen), y al recargar el plugin o al cerrar el
//! host se buscan en `/proc` los procesos del usuario con esa marca y se matan.

use nido_core::i18n::tr;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Variable de entorno con la marca.
pub const VARIABLE: &str = "NIDO_PLUGIN_SPAWN";

/// Una sesión por `Host`: `<pid>-<n>`, para que dos hosts del mismo proceso (los tests) no se
/// maten los procesos entre sí.
pub fn nueva_sesion() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    format!("{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))
}

/// La marca de un plugin dentro de una sesión.
pub fn marca(sesion: &str, plugin: &str) -> String {
    format!("{sesion}:{plugin}")
}

/// `argv` con la marca por delante. `env` toma como asignación cualquier palabra con `=` antes
/// del programa, así que un programa así se rechaza (no se podría lanzar tal cual).
pub fn envolver(marca: &str, argv: Vec<String>) -> mlua::Result<Vec<String>> {
    if argv.first().is_some_and(|p| p.contains('=')) {
        return Err(mlua::Error::runtime(tr("nido.cmd.run: the program name cannot contain “=”")));
    }
    let env = if Path::new("/usr/bin/env").is_file() { "/usr/bin/env" } else { "env" };
    let mut v = Vec::with_capacity(argv.len() + 2);
    v.push(env.to_string());
    v.push(format!("{VARIABLE}={marca}"));
    v.extend(argv);
    Ok(v)
}

/// El argv original de uno envuelto (para tests y mensajes).
pub fn desenvolver(argv: &[String]) -> &[String] {
    match argv {
        [_, m, resto @ ..] if m.starts_with(VARIABLE) => resto,
        _ => argv,
    }
}

/// Mata (SIGKILL) los procesos marcados con `marca` (exacta) o, si `prefijo`, con cualquier
/// marca que empiece por ella (`<sesión>:` = todos los plugins de la sesión). Devuelve cuántos.
pub fn matar(marca: &str, prefijo: bool) -> usize {
    let Ok(rd) = std::fs::read_dir("/proc") else { return 0 };
    let buscada = format!("{VARIABLE}={marca}");
    let propio = std::process::id();
    let mut n = 0;
    for d in rd.flatten() {
        let Some(pid) = d.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        if pid == propio {
            continue;
        }
        // Solo se puede leer el entorno de procesos propios; los demás fallan y se saltan.
        let Ok(env) = std::fs::read(d.path().join("environ")) else { continue };
        let marcado = env
            .split(|b| *b == 0)
            .any(|v| if prefijo { v.starts_with(buscada.as_bytes()) } else { v == buscada.as_bytes() });
        if marcado {
            // SAFETY: `kill` con un pid y una señal válidos; si el proceso ya no existe, falla.
            if unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) } == 0 {
                n += 1;
            }
        }
    }
    n
}
