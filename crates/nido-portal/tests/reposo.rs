//! Cero CPU en reposo (PLAN.md §1): con el servidor quieto, su hilo no se despierta.
//! Va en su propio binario de test para que ningún otro test comparta el proceso.

mod common;

use common::bus::PrivateBus;
use nido_portal::Server;
use std::time::Duration;

/// `(despertares voluntarios + involuntarios, ticks de CPU)` del hilo llamado `nido-portal`.
fn hilo_portal() -> Option<(u64, u64)> {
    for e in std::fs::read_dir("/proc/self/task").ok()?.flatten() {
        let comm = std::fs::read_to_string(e.path().join("comm")).unwrap_or_default();
        if comm.trim() != "nido-portal" {
            continue;
        }
        let status = std::fs::read_to_string(e.path().join("status")).ok()?;
        let ctx: u64 = status
            .lines()
            .filter(|l| l.contains("ctxt_switches"))
            .filter_map(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
            .sum();
        let stat = std::fs::read_to_string(e.path().join("stat")).ok()?;
        let f: Vec<&str> = stat.rsplit(')').next()?.split_whitespace().collect();
        let ticks = f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?;
        return Some((ctx, ticks));
    }
    None
}

#[test]
fn quieto_no_se_despierta() {
    let bus = PrivateBus::new();
    let _s = Server::start_on(&bus.address, |_| {}).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let (c0, t0) = hilo_portal().expect("hilo nido-portal");
    std::thread::sleep(Duration::from_secs(2));
    let (c1, t1) = hilo_portal().expect("hilo nido-portal");
    println!("en 2 s quieto: {} despertares, {} ticks de CPU", c1 - c0, t1 - t0);
    assert_eq!(c1 - c0, 0, "el hilo del portal se despertó sin tráfico");
    assert_eq!(t1 - t0, 0);
}
