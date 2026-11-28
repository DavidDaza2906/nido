//! Textos de las celdas de la lista: tamaño legible, fecha local, tipo y permisos.
//!
//! Todo es puro salvo [`mtime`], que pregunta la zona horaria a la libc.

use nido_core::entry::{Entry, EntryKind};
use std::time::{SystemTime, UNIX_EPOCH};

/// `532 B`, `12,4 kB`, `3,1 MB`, `120 GB` (unidades SI, coma decimal).
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["kB", "MB", "GB", "TB", "PB", "EB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64;
    let mut u = 0;
    v /= 1000.0;
    while v >= 999.95 && u + 1 < UNITS.len() {
        v /= 1000.0;
        u += 1;
    }
    let s = if v >= 100.0 { format!("{v:.0}") } else { format!("{v:.1}") };
    format!("{} {}", s.replace('.', ","), UNITS[u])
}

/// Lo que va en la columna de tamaño. Las carpetas no tienen (se calcula aparte, si se pide).
pub fn size_cell(e: &Entry) -> String {
    if e.is_dir_like() {
        return String::new();
    }
    e.size.map(size).unwrap_or_default()
}

/// Partes de una fecha en la hora local.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

/// Días desde 1970-01-01 → (año, mes, día), calendario gregoriano proléptico (algoritmo de
/// Howard Hinnant, `civil_from_days`).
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

/// Segundos Unix + desplazamiento (segundos al este de UTC) → fecha civil.
pub fn civil(secs: i64, offset: i64) -> Civil {
    let t = secs + offset;
    let days = t.div_euclid(86_400);
    let rem = t.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    Civil { year, month, day, hour: (rem / 3600) as u32, minute: ((rem % 3600) / 60) as u32 }
}

/// Desplazamiento de la hora local respecto de UTC en ese instante (con horario de verano).
/// Si la libc no puede, UTC.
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

/// `28/11/2026 10:05` en la hora local.
pub fn mtime(t: SystemTime) -> String {
    let secs = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    let c = civil(secs, local_offset(secs));
    format!("{:02}/{:02}/{} {:02}:{:02}", c.day, c.month, c.year, c.hour, c.minute)
}

pub fn mtime_cell(e: &Entry) -> String {
    e.mtime.map(mtime).unwrap_or_default()
}

/// Nombre legible del tipo: `Carpeta`, `Imagen PNG`, `Documento PDF`, `Texto`.
pub fn kind_cell(e: &Entry) -> String {
    match &e.kind {
        EntryKind::Dir => return "Carpeta".into(),
        EntryKind::Symlink { broken: true, .. } => return "Enlace roto".into(),
        EntryKind::Symlink { target_kind: Some(k), .. } if k.is_dir_like() => return "Enlace a carpeta".into(),
        EntryKind::Other => return "Especial".into(),
        _ => {}
    }
    match &e.mime {
        Some(m) => mime_label(&m.0),
        None => "Archivo".into(),
    }
}

/// `image/png` → `Imagen PNG`; `application/pdf` → `Documento PDF`.
pub fn mime_label(m: &str) -> String {
    let known = match m {
        "inode/directory" => Some("Carpeta"),
        "text/plain" => Some("Texto"),
        "application/pdf" => Some("Documento PDF"),
        "application/zip" => Some("Archivo ZIP"),
        "application/x-tar" => Some("Archivo TAR"),
        "application/gzip" | "application/x-gzip" => Some("Archivo GZIP"),
        "application/x-7z-compressed" => Some("Archivo 7z"),
        "application/vnd.rar" | "application/x-rar" => Some("Archivo RAR"),
        "application/json" => Some("JSON"),
        "application/x-executable" | "application/x-pie-executable" => Some("Ejecutable"),
        "application/x-shellscript" => Some("Script de shell"),
        "application/octet-stream" => Some("Binario"),
        "text/markdown" => Some("Markdown"),
        "text/html" => Some("Página HTML"),
        "text/x-rust" => Some("Código Rust"),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => Some("Documento de Word"),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => Some("Hoja de cálculo de Excel"),
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
            Some("Presentación de PowerPoint")
        }
        "application/vnd.oasis.opendocument.text" => Some("Documento ODF"),
        "application/vnd.oasis.opendocument.spreadsheet" => Some("Hoja de cálculo ODF"),
        "application/vnd.oasis.opendocument.presentation" => Some("Presentación ODF"),
        "inode/symlink" => Some("Enlace"),
        _ => None,
    };
    if let Some(k) = known {
        return k.into();
    }
    let (top, sub) = m.split_once('/').unwrap_or((m, ""));
    let sub = sub.trim_start_matches("x-").trim_start_matches("vnd.");
    let sub = sub.split(['+', ';']).next().unwrap_or("");
    // `vnd.empresa.formato.algo` → `algo`: lo último suele ser lo que dice qué es.
    let sub = sub.rsplit('.').next().unwrap_or(sub);
    let sub = if sub.len() <= 5 { sub.to_uppercase() } else { sub.to_string() };
    let top = match top {
        "image" => "Imagen",
        "video" => "Vídeo",
        "audio" => "Audio",
        "text" => "Texto",
        "font" => "Fuente",
        "application" => "",
        other => other,
    };
    match (top.is_empty(), sub.is_empty()) {
        (true, true) => "Archivo".into(),
        (true, false) => sub,
        (false, true) => top.into(),
        (false, false) => format!("{top} {sub}"),
    }
}

/// `drwxr-xr-x`.
pub fn perms_cell(e: &Entry) -> String {
    let t = match &e.kind {
        EntryKind::Dir => 'd',
        EntryKind::Symlink { .. } => 'l',
        EntryKind::Other => 's',
        EntryKind::File => '-',
    };
    let mut s = String::with_capacity(10);
    s.push(t);
    for shift in [6, 3, 0] {
        let b = (e.mode >> shift) & 7;
        s.push(if b & 4 != 0 { 'r' } else { '-' });
        s.push(if b & 2 != 0 { 'w' } else { '-' });
        s.push(if b & 1 != 0 { 'x' } else { '-' });
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tamanos() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1000), "1,0 kB");
        assert_eq!(size(12_400), "12,4 kB");
        assert_eq!(size(3_100_000), "3,1 MB");
        assert_eq!(size(120_000_000_000), "120 GB");
        assert_eq!(size(999_999), "1,0 MB");
        assert_eq!(size(u64::MAX), "18,4 EB");
    }

    #[test]
    fn fechas_civiles() {
        assert_eq!(civil(0, 0), Civil { year: 1970, month: 1, day: 1, hour: 0, minute: 0 });
        // 2026-11-28 10:05 UTC
        assert_eq!(civil(1_795_860_300, 0), Civil { year: 2026, month: 11, day: 28, hour: 10, minute: 5 });
        // con UTC-5 cae el día anterior a medianoche
        assert_eq!(civil(1_795_824_000, -5 * 3600).day, 27);
        // bisiesto
        assert_eq!(civil(951_782_400, 0), Civil { year: 2000, month: 2, day: 29, hour: 0, minute: 0 });
        assert_eq!(civil(-86_400, 0).year, 1969);
    }

    #[test]
    fn tipos() {
        assert_eq!(mime_label("image/png"), "Imagen PNG");
        assert_eq!(mime_label("application/pdf"), "Documento PDF");
        assert_eq!(mime_label("video/x-matroska"), "Vídeo matroska");
        assert_eq!(mime_label("application/vnd.oasis.opendocument.text"), "Documento ODF");
        assert_eq!(mime_label("application/vnd.ms-excel.sheet.macroenabled.12"), "12");
        assert_eq!(mime_label("application/vnd.android.package-archive"), "package-archive");
        assert_eq!(mime_label("audio/mpeg"), "Audio MPEG");
        assert_eq!(mime_label("raro"), "raro");
    }
}
