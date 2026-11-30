//! URIs `file://` de ida y vuelta, con bytes arbitrarios (rutas no UTF-8 incluidas).

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Lo que no se escapa en una ruta: no reservados + los reservados permitidos en un path
/// (igual que `g_filename_to_uri`).
fn keep(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/".contains(&b)
}

/// `/tmp/a b` → `file:///tmp/a%20b`. `None` si la ruta no es absoluta.
pub fn path_to_uri(p: &Path) -> Option<String> {
    if !p.is_absolute() {
        return None;
    }
    let mut s = String::from("file://");
    for &b in p.as_os_str().as_bytes() {
        if keep(b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    Some(s)
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

/// `file:///tmp/a%20b` (o `file://localhost/…`, o una ruta absoluta suelta) → `/tmp/a b`.
/// Cualquier otro esquema o host da `None`.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = if let Some(r) = uri.strip_prefix("file://") {
        r.strip_prefix("localhost").unwrap_or(r)
    } else if uri.starts_with('/') {
        return Some(PathBuf::from(uri));
    } else {
        return None;
    };
    if !rest.starts_with('/') {
        return None; // file://otro-host/…
    }
    // Una URI no lleva `?` ni `#` en una ruta de archivo; si vienen, se cortan.
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let b = rest.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (b.get(i + 1).and_then(|x| hex(*x)), b.get(i + 2).and_then(|x| hex(*x)))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    if out.contains(&0) {
        return None;
    }
    Some(PathBuf::from(OsStr::from_bytes(&out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ida_y_vuelta() {
        for p in ["/tmp/a b.txt", "/tmp/100%/ñandú", "/x/#?;=", "/"] {
            let u = path_to_uri(Path::new(p)).unwrap();
            assert!(u.starts_with("file:///"));
            assert_eq!(uri_to_path(&u).unwrap(), PathBuf::from(p), "{u}");
        }
        assert_eq!(path_to_uri(Path::new("/tmp/a b")).unwrap(), "file:///tmp/a%20b");
        let raro = PathBuf::from(OsStr::from_bytes(b"/tmp/\xff\xfe"));
        let u = path_to_uri(&raro).unwrap();
        assert_eq!(u, "file:///tmp/%FF%FE");
        assert_eq!(uri_to_path(&u).unwrap(), raro);
        assert!(path_to_uri(Path::new("relativa")).is_none());
    }

    #[test]
    fn variantes() {
        assert_eq!(uri_to_path("file://localhost/etc/hosts").unwrap(), PathBuf::from("/etc/hosts"));
        assert_eq!(uri_to_path("/etc/hosts").unwrap(), PathBuf::from("/etc/hosts"));
        assert!(uri_to_path("smb://servidor/x").is_none());
        assert!(uri_to_path("file://otro/x").is_none());
        assert!(uri_to_path("file:///a%00b").is_none());
        assert_eq!(uri_to_path("file:///a%2").unwrap(), PathBuf::from("/a%2"));
    }

    #[test]
    fn uris_hostiles() {
        // Otros esquemas, hosts o formas raras: nada.
        for u in [
            "http://x/etc",
            "file:/etc/passwd",
            "file:etc",
            "file://",
            "file://localhost",
            "FILE:///etc",
            "",
            "relativa/x",
            "../x",
            "~/x",
        ] {
            assert!(uri_to_path(u).is_none(), "{u}");
        }
        // `..` se queda como texto (la ruta es la que el usuario ve; no se resuelve aquí) y los
        // bytes raros pasan tal cual, sin pánico.
        assert_eq!(uri_to_path("file:///a/%2e%2e/b").unwrap(), PathBuf::from("/a/../b"));
        assert_eq!(uri_to_path("file:///%FF%C0%AF").unwrap(), PathBuf::from(OsStr::from_bytes(b"/\xff\xc0\xaf")));
        assert_eq!(uri_to_path("file:///a%2Fb").unwrap(), PathBuf::from("/a/b"));
        assert_eq!(uri_to_path("file:///a?b#c").unwrap(), PathBuf::from("/a"));
    }
}
