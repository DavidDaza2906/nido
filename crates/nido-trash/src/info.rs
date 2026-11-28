//! Formato `.trashinfo`: ruta codificada en URL (a nivel de bytes) y fecha local.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Codifica bytes como pide la spec: se dejan `A-Za-z0-9-_.~` y `/`; el resto va como `%XX`.
/// Funciona con bytes que no son UTF-8 válido.
pub fn encode_bytes(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len());
    for &c in b {
        if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b'~' | b'/') {
            s.push(c as char);
        } else {
            s.push_str(&format!("%{c:02X}"));
        }
    }
    s
}

pub fn encode_path(p: &Path) -> String {
    encode_bytes(p.as_os_str().as_bytes())
}

/// Inversa de [`encode_bytes`]. Un `%` mal formado se conserva tal cual.
pub fn decode_bytes(s: &[u8]) -> Vec<u8> {
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%'
            && i + 2 < s.len()
            && let (Some(h), Some(l)) = (hex(s[i + 1]), hex(s[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(s[i]);
        i += 1;
    }
    out
}

pub fn decode_path(s: &[u8]) -> PathBuf {
    PathBuf::from(OsString::from_vec(decode_bytes(s)))
}

/// Contenido ya interpretado de un `.trashinfo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    /// Tal como está escrita: absoluta (papelera del home) o relativa al `topdir`.
    pub path: PathBuf,
    pub deleted: Option<SystemTime>,
}

/// Interpreta el archivo. Devuelve `None` si no tiene `[Trash Info]` o no tiene `Path`.
pub fn parse_info(text: &[u8]) -> Option<Info> {
    let mut in_group = false;
    let mut path = None;
    let mut deleted = None;
    for line in text.split(|&c| c == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.starts_with(b"[") {
            in_group = line == b"[Trash Info]";
            continue;
        }
        if !in_group {
            continue;
        }
        if let Some(v) = line.strip_prefix(b"Path=") {
            if path.is_none() {
                path = Some(decode_path(v));
            }
        } else if let Some(v) = line.strip_prefix(b"DeletionDate=")
            && deleted.is_none()
        {
            deleted = std::str::from_utf8(v).ok().and_then(parse_date);
        }
    }
    path.map(|path| Info { path, deleted })
}

pub fn render_info(path: &Path, when: SystemTime) -> String {
    format!("[Trash Info]\nPath={}\nDeletionDate={}\n", encode_path(path), format_date(when))
}

/// `YYYY-MM-DDThh:mm:ss` en hora local.
pub fn format_date(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let tt = secs as libc::time_t;
    // SAFETY: `tm` es un struct de enteros (y un puntero) válido en cero; `localtime_r` solo
    // escribe en el que le pasamos y lee `tt`, ambos locales.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&tt, &mut tm).is_null() {
            return "1970-01-01T00:00:00".into();
        }
        tm
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// Inversa de [`format_date`] (hora local).
pub fn parse_date(s: &str) -> Option<SystemTime> {
    let s = s.trim();
    let (d, t) = s.split_once('T')?;
    let mut dp = d.split('-');
    let (y, mo, da) = (dp.next()?, dp.next()?, dp.next()?);
    let t = t.split(['Z', '+']).next()?;
    let mut tp = t.split(':');
    let (h, mi, se) = (tp.next()?, tp.next()?, tp.next().unwrap_or("0"));
    // SAFETY: igual que en `format_date`; `mktime` solo lee y normaliza el `tm` local.
    let secs = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        tm.tm_year = y.parse::<i32>().ok()? - 1900;
        tm.tm_mon = mo.parse::<i32>().ok()? - 1;
        tm.tm_mday = da.parse().ok()?;
        tm.tm_hour = h.parse().ok()?;
        tm.tm_min = mi.parse().ok()?;
        tm.tm_sec = se.split('.').next()?.parse().ok()?;
        tm.tm_isdst = -1;
        libc::mktime(&mut tm)
    };
    if secs < 0 {
        return None;
    }
    Some(UNIX_EPOCH + Duration::from_secs(secs as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codifica_espacios_porcentaje_y_bytes_invalidos() {
        let p = PathBuf::from(OsString::from_vec(b"/home/a b/50%/\xff\xfe.txt".to_vec()));
        let e = encode_path(&p);
        assert_eq!(e, "/home/a%20b/50%25/%FF%FE.txt");
        assert_eq!(decode_path(e.as_bytes()), p);
    }

    #[test]
    fn decodifica_porcentaje_mal_formado_sin_perder_nada() {
        assert_eq!(decode_bytes(b"a%zz%4"), b"a%zz%4");
        assert_eq!(decode_bytes(b"%41%"), b"A%");
    }

    #[test]
    fn fecha_ida_y_vuelta() {
        let t = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let s = format_date(t);
        assert_eq!(s.len(), 19);
        assert_eq!(parse_date(&s), Some(t));
    }

    #[test]
    fn interpreta_archivo_de_otras_apps() {
        let txt = b"[Trash Info]\nPath=/home/x/a%20b.txt\nDeletionDate=2024-05-01T10:20:30\n";
        let i = parse_info(txt).unwrap();
        assert_eq!(i.path, PathBuf::from("/home/x/a b.txt"));
        assert!(i.deleted.is_some());
        assert!(parse_info(b"[Otra]\nPath=/x\n").is_none());
        assert!(parse_info(b"[Trash Info]\nDeletionDate=2024-05-01T10:20:30\n").is_none());
    }
}
