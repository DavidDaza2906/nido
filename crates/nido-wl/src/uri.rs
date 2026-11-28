//! Formatos de portapapeles y de arrastrar y soltar: `text/uri-list` (RFC 2483),
//! `x-special/gnome-copied-files` (Nautilus), `application/x-kde-cutselection` (Dolphin) y
//! `text/plain`.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

pub const URI_LIST: &str = "text/uri-list";
pub const GNOME_COPIED: &str = "x-special/gnome-copied-files";
pub const KDE_CUT: &str = "application/x-kde-cutselection";
pub const TEXT_UTF8: &str = "text/plain;charset=utf-8";
pub const TEXT: &str = "text/plain";
pub const UTF8_STRING: &str = "UTF8_STRING";

/// Lo que nido publica en el portapapeles o en un arrastre.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Payload {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
    pub text: Option<String>,
}

impl Payload {
    /// Los MIME que se ofrecen, en orden de preferencia.
    pub fn mimes(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if !self.paths.is_empty() {
            v.extend([URI_LIST, GNOME_COPIED, KDE_CUT]);
        }
        if !self.paths.is_empty() || self.text.is_some() {
            v.extend([TEXT_UTF8, TEXT, UTF8_STRING]);
        }
        v
    }

    /// Los bytes para un MIME pedido; `None` si no se ofrece.
    pub fn bytes_for(&self, mime: &str) -> Option<Vec<u8>> {
        match mime {
            URI_LIST if !self.paths.is_empty() => Some(uri_list(&self.paths).into_bytes()),
            GNOME_COPIED if !self.paths.is_empty() => {
                let mut s = String::from(if self.cut { "cut" } else { "copy" });
                for p in &self.paths {
                    s.push('\n');
                    s.push_str(&path_to_uri(p));
                }
                Some(s.into_bytes())
            }
            KDE_CUT if !self.paths.is_empty() => Some(if self.cut { b"1".to_vec() } else { b"0".to_vec() }),
            TEXT_UTF8 | TEXT | UTF8_STRING => {
                if let Some(t) = &self.text {
                    return Some(t.clone().into_bytes());
                }
                if self.paths.is_empty() {
                    return None;
                }
                let mut out = Vec::new();
                for (i, p) in self.paths.iter().enumerate() {
                    if i > 0 {
                        out.push(b'\n');
                    }
                    out.extend_from_slice(p.as_os_str().as_bytes());
                }
                Some(out)
            }
            _ => None,
        }
    }
}

fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/')
}

/// `/home/a b` → `file:///home/a%20b`. Los bytes que no son UTF-8 se codifican igual.
pub fn path_to_uri(p: &Path) -> String {
    let mut s = String::from("file://");
    for &b in p.as_os_str().as_bytes() {
        if is_unreserved(b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

/// `text/uri-list` con CRLF, como pide el RFC 2483.
pub fn uri_list(paths: &[PathBuf]) -> String {
    let mut s = String::new();
    for p in paths {
        s.push_str(&path_to_uri(p));
        s.push_str("\r\n");
    }
    s
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// `file:///home/a%20b` → `/home/a b`. Acepta host vacío, `localhost` o `local_host`; con otro
/// host o con otro esquema devuelve `None` (no es un archivo local).
pub fn uri_to_path(uri: &str, local_host: Option<&str>) -> Option<PathBuf> {
    let (host, path) = match uri.strip_prefix("file://") {
        Some(rest) => {
            let i = rest.find('/')?;
            (&rest[..i], &rest[i..])
        }
        // `file:/ruta` (sin autoridad, RFC 8089) lo usan algunas apps de KDE y Java.
        None => ("", uri.strip_prefix("file:").filter(|p| p.starts_with('/'))?),
    };
    if !(host.is_empty() || host.eq_ignore_ascii_case("localhost") || Some(host) == local_host) {
        return None;
    }
    // Un fragmento o una consulta no son parte de la ruta.
    let path = path.split(['#', '?']).next().unwrap_or(path);
    Some(PathBuf::from(OsString::from_vec(percent_decode(path))))
}

/// Separa una lista de URIs en rutas locales y URIs remotas. Ignora comentarios (`#`) y líneas
/// vacías. Tolera rutas absolutas sueltas (algunas apps las ponen en `text/plain`).
pub fn parse_uri_list(data: &[u8], local_host: Option<&str>) -> (Vec<PathBuf>, Vec<String>) {
    let text = String::from_utf8_lossy(data);
    let mut paths = Vec::new();
    let mut uris = Vec::new();
    for line in text.lines() {
        let line = line.trim_matches(['\r', '\0', ' ', '\t']);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with("file:") {
            match uri_to_path(line, local_host) {
                Some(p) => paths.push(p),
                None => uris.push(line.to_string()),
            }
        } else if line.starts_with('/') {
            paths.push(PathBuf::from(line));
        } else if line.contains("://") || line.contains(':') {
            uris.push(line.to_string());
        }
    }
    (paths, uris)
}

/// `x-special/gnome-copied-files`: primera línea `copy` o `cut`, después URIs.
pub fn parse_gnome_copied(data: &[u8], local_host: Option<&str>) -> (Vec<PathBuf>, bool) {
    let text = String::from_utf8_lossy(data);
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("").trim();
    let (cut, rest): (bool, String) = match first {
        "cut" => (true, lines.collect::<Vec<_>>().join("\n")),
        "copy" => (false, lines.collect::<Vec<_>>().join("\n")),
        // Sin encabezado: todo son URIs.
        _ => (false, text.to_string()),
    };
    (parse_uri_list(rest.as_bytes(), local_host).0, cut)
}

/// `application/x-kde-cutselection`: `1` es cortar.
pub fn parse_kde_cut(data: &[u8]) -> bool {
    data.first() == Some(&b'1')
}

/// El nombre de esta máquina, para aceptar `file://<host>/…`.
pub fn hostname() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// ¿Qué MIME de una oferta se lee al soltar? `text/uri-list` primero; si no, el de Nautilus;
/// si no, la primera imagen.
pub fn pick_drop_mime(mimes: &[String]) -> Option<String> {
    for want in [URI_LIST, GNOME_COPIED] {
        if mimes.iter().any(|m| m == want) {
            return Some(want.to_string());
        }
    }
    mimes.iter().find(|m| m.starts_with("image/")).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ida_y_vuelta() {
        let raro = PathBuf::from(OsString::from_vec(b"/tmp/a b/\xff\xfe%#?\xc3\xb1".to_vec()));
        for p in [PathBuf::from("/home/u/Documentos/año 2026.txt"), raro] {
            let u = path_to_uri(&p);
            assert!(u.is_ascii(), "{u}");
            assert_eq!(uri_to_path(&u, None), Some(p));
        }
    }

    #[test]
    fn lista_mixta() {
        let data =
            b"# comentario\r\nfile:///a%20b\r\nfile://localhost/c\r\nhttps://x.org/i.png\r\nfile://otra/d\r\n\r\n";
        let (paths, uris) = parse_uri_list(data, Some("mia"));
        assert_eq!(paths, vec![PathBuf::from("/a b"), PathBuf::from("/c")]);
        assert_eq!(uris, vec!["https://x.org/i.png".to_string(), "file://otra/d".to_string()]);
        let (paths, _) = parse_uri_list(b"file://mia/e\n", Some("mia"));
        assert_eq!(paths, vec![PathBuf::from("/e")]);
        let (paths, uris) = parse_uri_list(b"file:/f%20g\n", None);
        assert_eq!((paths, uris), (vec![PathBuf::from("/f g")], vec![]));
    }

    #[test]
    fn nautilus_y_dolphin() {
        let p = Payload { paths: vec!["/x/1".into(), "/x/2 y".into()], cut: true, text: None };
        let g = p.bytes_for(GNOME_COPIED).unwrap();
        assert_eq!(g, b"cut\nfile:///x/1\nfile:///x/2%20y");
        assert_eq!(parse_gnome_copied(&g, None), (p.paths.clone(), true));
        assert!(parse_kde_cut(&p.bytes_for(KDE_CUT).unwrap()));
        assert_eq!(p.bytes_for(TEXT).unwrap(), b"/x/1\n/x/2 y");
        let l = p.bytes_for(URI_LIST).unwrap();
        assert_eq!(parse_uri_list(&l, None).0, p.paths);
        assert!(p.mimes().contains(&URI_LIST));
        let copia = Payload { cut: false, ..p };
        assert!(!parse_kde_cut(&copia.bytes_for(KDE_CUT).unwrap()));
        assert!(!parse_gnome_copied(&copia.bytes_for(GNOME_COPIED).unwrap(), None).1);
    }

    #[test]
    fn solo_texto() {
        let p = Payload { paths: vec![], cut: false, text: Some("hola".into()) };
        assert_eq!(p.mimes(), vec![TEXT_UTF8, TEXT, UTF8_STRING]);
        assert_eq!(p.bytes_for(URI_LIST), None);
        assert_eq!(p.bytes_for(TEXT_UTF8).unwrap(), b"hola");
        assert!(Payload::default().mimes().is_empty());
    }

    #[test]
    fn mime_al_soltar() {
        let m = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(pick_drop_mime(&m(&["text/plain", "text/uri-list"])), Some(URI_LIST.into()));
        assert_eq!(pick_drop_mime(&m(&["text/html", "image/png"])), Some("image/png".into()));
        assert_eq!(pick_drop_mime(&m(&["text/html"])), None);
    }
}
