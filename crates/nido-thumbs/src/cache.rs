//! La caché compartida de miniaturas (freedesktop thumbnail spec).
//!
//! `<raíz>/{normal,large,x-large,xx-large}/<md5 de la URI>.png`, con los chunks `tEXt`
//! `Thumb::URI` y `Thumb::MTime` (y `Thumb::Size`). Las que fallaron van a
//! `<raíz>/fail/nido/<md5>.png`. Todo lo de este módulo es síncrono: lo llaman los hilos del
//! pool, nunca `handle`.

use crate::png;
use image::RgbaImage;
use md5::{Digest, Md5};
use nido_core::i18n::tr;
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Subdirectorio de `fail/` que usa nido.
pub const FAIL_APP: &str = "nido";

/// Los tamaños de la spec.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    Normal,
    Large,
    XLarge,
    XXLarge,
}

impl Tier {
    pub const TODOS: [Tier; 4] = [Tier::Normal, Tier::Large, Tier::XLarge, Tier::XXLarge];

    /// El menor que alcanza para `px` píxeles (lado mayor).
    pub fn para(px: u32) -> Tier {
        match px {
            0..=128 => Tier::Normal,
            129..=256 => Tier::Large,
            257..=512 => Tier::XLarge,
            _ => Tier::XXLarge,
        }
    }

    pub fn dir(self) -> &'static str {
        match self {
            Tier::Normal => "normal",
            Tier::Large => "large",
            Tier::XLarge => "x-large",
            Tier::XXLarge => "xx-large",
        }
    }

    pub fn px(self) -> u32 {
        match self {
            Tier::Normal => 128,
            Tier::Large => 256,
            Tier::XLarge => 512,
            Tier::XXLarge => 1024,
        }
    }
}

/// `$XDG_CACHE_HOME/thumbnails`, o `~/.cache/thumbnails`. `None` si no hay ni `HOME`.
pub fn raiz_por_defecto() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_CACHE_HOME") {
        Some(v) if !v.is_empty() && Path::new(&v).is_absolute() => PathBuf::from(v),
        _ => PathBuf::from(std::env::var_os("HOME").filter(|h| !h.is_empty())?).join(".cache"),
    };
    Some(base.join("thumbnails"))
}

// ---- URI y nombre ----

fn sin_escapar_glib(b: u8) -> bool {
    // Lo que `g_filename_to_uri` deja sin escapar en la ruta: no reservados, `/` y
    // `!$&'()*+,;=:@`. Es lo que escriben Nautilus y la mayoría de las apps GTK; Qt (Dolphin)
    // coincide para los nombres corrientes.
    b.is_ascii_alphanumeric() || b"-._~/!$&'()*+,;=:@".contains(&b)
}

fn sin_escapar_estricto(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-._~/".contains(&b)
}

fn codificar(ruta: &Path, ok: fn(u8) -> bool) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut s = String::from("file://");
    for &b in ruta.as_os_str().as_bytes() {
        if ok(b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

/// La URI con la que nido escribe (estilo GLib).
pub fn uri(ruta: &Path) -> String {
    codificar(ruta, sin_escapar_glib)
}

/// Todas las URIs plausibles de una ruta, la propia primero. Para buscar miniaturas de otras
/// apps que escapan distinto (p. ej. `:` o `'`).
pub fn uris_candidatas(ruta: &Path) -> Vec<String> {
    let mut v = vec![uri(ruta)];
    let e = codificar(ruta, sin_escapar_estricto);
    if !v.contains(&e) {
        v.push(e);
    }
    v
}

pub fn nombre_de_uri(uri: &str) -> String {
    let mut h = Md5::new();
    h.update(uri.as_bytes());
    let d = h.finalize();
    let mut s = String::with_capacity(36);
    for b in d {
        s.push_str(&format!("{b:02x}"));
    }
    s.push_str(".png");
    s
}

#[cfg(test)]
pub fn decodificar_uri(uri: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let r = uri.strip_prefix("file://")?;
    let r = r.strip_prefix("localhost").unwrap_or(r);
    let b = r.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%' && i + 2 < b.len())
            .then(|| std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()))
            .flatten();
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

// ---- lectura ----

/// Datos del archivo original contra los que se valida una miniatura.
#[derive(Clone, Copy, Debug)]
pub struct Origen {
    /// Segundos desde la época (lo que escribe `Thumb::MTime`).
    pub mtime: u64,
    pub tamano: u64,
}

const MAX_PNG_CACHE: u64 = 32 * 1024 * 1024;

/// Si el PNG de la caché sigue valiendo para este origen: `Thumb::MTime` igual y, si lo trae,
/// `Thumb::Size` igual.
fn vigente(bytes: &[u8], o: Origen) -> bool {
    let t = png::leer_texto(bytes);
    match png::texto(&t, "Thumb::MTime").and_then(|v| v.trim().parse::<u64>().ok()) {
        Some(m) if m == o.mtime => {}
        _ => return false,
    }
    match png::texto(&t, "Thumb::Size").and_then(|v| v.trim().parse::<u64>().ok()) {
        Some(s) => s == o.tamano,
        None => true,
    }
}

fn leer_png(ruta: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(ruta).ok()?;
    if !meta.is_file() || meta.len() > MAX_PNG_CACHE {
        return None;
    }
    std::fs::read(ruta).ok()
}

/// Busca una miniatura vigente para `ruta` en la caché: primero el tamaño pedido, luego los
/// mayores (la UI la reduce). Solo lee. Devuelve la imagen y el tamaño de donde salió.
pub fn buscar(raiz: &Path, ruta: &Path, o: Origen, pedido: Tier) -> Option<(RgbaImage, Tier)> {
    let nombres: Vec<String> = uris_candidatas(ruta).iter().map(|u| nombre_de_uri(u)).collect();
    for t in Tier::TODOS.into_iter().filter(|t| *t >= pedido) {
        for n in &nombres {
            let Some(bytes) = leer_png(&raiz.join(t.dir()).join(n)) else { continue };
            if !vigente(&bytes, o) {
                continue;
            }
            if let Ok(img) = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png) {
                return Some((img.to_rgba8(), t));
            }
        }
    }
    None
}

/// Si ya hay un registro de fallo vigente (mismo `Thumb::MTime`) de nido para este archivo.
pub fn falla_registrada(raiz: &Path, ruta: &Path, o: Origen) -> bool {
    let n = nombre_de_uri(&uri(ruta));
    leer_png(&raiz.join("fail").join(FAIL_APP).join(n)).is_some_and(|b| vigente(&b, o))
}

// ---- escritura ----

static CONTADOR: AtomicU64 = AtomicU64::new(0);

pub fn crear_dir(d: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(d)
}

/// Escribe `bytes` en `destino` de forma atómica (temporal en el mismo directorio + rename),
/// con permisos 0600 como pide la spec.
pub fn escribir_atomico(destino: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = destino.parent().ok_or_else(|| std::io::Error::other(tr("no directory")))?;
    crear_dir(dir)?;
    let tmp = dir.join(format!(".nido-{}-{}.tmp", std::process::id(), CONTADOR.fetch_add(1, Ordering::Relaxed)));
    let r = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        std::fs::rename(&tmp, destino)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

fn codificar_png(img: &RgbaImage, texto: &[(&str, String)]) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    image::DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .map_err(std::io::Error::other)?;
    png::con_texto(&buf, texto).ok_or_else(|| std::io::Error::other("PNG inesperado"))
}

/// Guarda la miniatura en `<raíz>/<tier>/`.
pub fn guardar(
    raiz: &Path,
    ruta: &Path,
    tier: Tier,
    img: &RgbaImage,
    o: Origen,
    mime: Option<&str>,
    original: (u32, u32),
) -> std::io::Result<()> {
    let u = uri(ruta);
    let mut t = vec![
        ("Software", "nido".to_string()),
        ("Thumb::URI", u.clone()),
        ("Thumb::MTime", o.mtime.to_string()),
        ("Thumb::Size", o.tamano.to_string()),
    ];
    if let Some(m) = mime {
        t.push(("Thumb::Mimetype", m.to_string()));
    }
    if original.0 > 0 {
        t.push(("Thumb::Image::Width", original.0.to_string()));
        t.push(("Thumb::Image::Height", original.1.to_string()));
    }
    let bytes = codificar_png(img, &t)?;
    escribir_atomico(&raiz.join(tier.dir()).join(nombre_de_uri(&u)), &bytes)
}

/// Marca el archivo como no miniaturizable (PNG de 1×1 con los mismos metadatos).
pub fn guardar_fallo(raiz: &Path, ruta: &Path, o: Origen) -> std::io::Result<()> {
    let u = uri(ruta);
    let t = vec![
        ("Software", "nido".to_string()),
        ("Thumb::URI", u.clone()),
        ("Thumb::MTime", o.mtime.to_string()),
        ("Thumb::Size", o.tamano.to_string()),
    ];
    let bytes = codificar_png(&RgbaImage::new(1, 1), &t)?;
    escribir_atomico(&raiz.join("fail").join(FAIL_APP).join(nombre_de_uri(&u)), &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_del_ejemplo_de_la_spec() {
        // https://specifications.freedesktop.org/thumbnail-spec/latest/: la URI de ejemplo.
        assert_eq!(nombre_de_uri("file:///home/jens/photos/me.png"), "c6ee772d9e49320e97ec29a7eb5b1697.png");
    }

    #[test]
    fn uri_escapa_y_decodifica() {
        let r = Path::new("/home/a b/ñ#%.png");
        let u = uri(r);
        assert_eq!(u, "file:///home/a%20b/%C3%B1%23%25.png");
        assert_eq!(decodificar_uri(&u).as_deref(), Some(r));
        assert_eq!(uri(Path::new("/x/it's:1.png")), "file:///x/it's:1.png");
        assert_eq!(uris_candidatas(Path::new("/x/it's:1.png")).len(), 2);
        assert_eq!(uris_candidatas(Path::new("/x/y.png")).len(), 1);
    }

    #[test]
    fn tiers() {
        assert_eq!(Tier::para(1), Tier::Normal);
        assert_eq!(Tier::para(128), Tier::Normal);
        assert_eq!(Tier::para(129), Tier::Large);
        assert_eq!(Tier::para(300), Tier::XLarge);
        assert_eq!(Tier::para(4000), Tier::XXLarge);
    }
}
