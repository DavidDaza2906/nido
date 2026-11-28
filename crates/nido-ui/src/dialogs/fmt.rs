//! Textos de los diálogos: fechas locales, duraciones, velocidad y permisos.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Días desde 1970-01-01 → (año, mes, día) en el calendario gregoriano (algoritmo
/// `civil_from_days` de Howard Hinnant).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Segundos al este de UTC de la hora local en ese instante. UTC si la libc no puede.
fn local_offset(secs: i64) -> i64 {
    let tt = secs as libc::time_t;
    // SAFETY: `tm` es un struct de enteros (y un puntero a texto estático) válido en cero;
    // `localtime_r` es reentrante y solo escribe en `tm`.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&tt, &mut tm).is_null() {
            return 0;
        }
        tm.tm_gmtoff
    }
}

/// `28/11/2026 10:05:07` en la hora local.
pub fn date(t: SystemTime) -> String {
    let secs = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    date_at(secs, local_offset(secs))
}

/// Igual que [`date`] con un desplazamiento horario dado (para probar sin depender de la zona).
pub fn date_at(secs: i64, offset: i64) -> String {
    let t = secs + offset;
    let (y, m, d) = civil_from_days(t.div_euclid(86_400));
    let rem = t.rem_euclid(86_400);
    format!("{d:02}/{m:02}/{y} {:02}:{:02}:{:02}", rem / 3600, (rem % 3600) / 60, rem % 60)
}

/// `1 min 20 s`, `45 s`, `2 h 5 min`.
pub fn duration(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min {} s", s / 60, s % 60)
    } else {
        format!("{} h {} min", s / 3600, (s % 3600) / 60)
    }
}

/// Permisos como `rwxr-xr-x (0755)`.
pub fn perms(mode: u32) -> String {
    let mut s = String::with_capacity(9);
    for shift in [6, 3, 0] {
        let b = (mode >> shift) & 7;
        s.push(if b & 4 != 0 { 'r' } else { '-' });
        s.push(if b & 2 != 0 { 'w' } else { '-' });
        s.push(if b & 1 != 0 { 'x' } else { '-' });
    }
    format!("{s} ({:04o})", mode & 0o7777)
}
