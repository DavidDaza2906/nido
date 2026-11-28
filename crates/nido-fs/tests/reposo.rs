//! Cero despertares en reposo (PLAN.md §1): el hilo del watcher duerme en `poll` sin timeout
//! cuando no hay cambios pendientes. Va en su propio binario de test para que sea el único hilo
//! `nido-fs-watch` del proceso.

mod comun;

use comun::*;
use nido_core::{Command, Event, Location, Service};
use nido_fs::FsService;
use std::time::Duration;

const T: Duration = Duration::from_secs(10);

/// Cambios de contexto del hilo del watcher, leídos de `/proc` (cada despertar suma uno).
fn despertares_del_watcher() -> Option<u64> {
    for t in std::fs::read_dir("/proc/self/task").ok()?.flatten() {
        let comm = std::fs::read_to_string(t.path().join("comm")).unwrap_or_default();
        if comm.trim() == "nido-fs-watch" {
            let status = std::fs::read_to_string(t.path().join("status")).ok()?;
            let n = |k: &str| status.lines().find(|l| l.starts_with(k))?.split_whitespace().nth(1)?.parse::<u64>().ok();
            return Some(n("voluntary_ctxt_switches:")? + n("nonvoluntary_ctxt_switches:")?);
        }
    }
    None
}

#[test]
fn watcher_en_reposo_no_despierta() {
    let d = TempDir::new("reposo");
    let mut s = FsService::new();
    let (sink, rx) = canal();
    s.handle(Command::Watch { loc: Location::local(d.path()) }, &sink);
    // Un cambio, para que pase por la ventana de debounce y vuelva a dormir.
    d.file("x", b"");
    esperar(&rx, T, |e| matches!(e, Event::Changed { .. }));
    std::thread::sleep(Duration::from_millis(50));
    let Some(antes) = despertares_del_watcher() else {
        panic!("no se encontró el hilo del watcher en /proc");
    };
    std::thread::sleep(Duration::from_millis(1000));
    let despues = despertares_del_watcher().unwrap_or(antes);
    println!("watcher en reposo: {} despertares en 1 s", despues - antes);
    assert_eq!(despues, antes, "el watcher despertó sin cambios");
    s.shutdown();
}
