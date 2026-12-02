//! Nombres: temporales, nombres libres (`foto (2).jpg`), validación y extensiones de archivos
//! comprimidos.

use nido_core::{FsError, JobId};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// Extensiones dobles que se tratan como una sola al buscar un nombre libre o la raíz.
const DOUBLE_EXT: &[&str] = &[".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst", ".tar.lz", ".tar.lzma", ".tar.Z"];

/// Extensiones de archivos comprimidos (de la más larga a la más corta), para la raíz al extraer.
const ARCHIVE_EXT: &[&str] = &[
    ".tar.gz",
    ".tar.xz",
    ".tar.bz2",
    ".tar.zst",
    ".tar.lz",
    ".tar.lzma",
    ".tar.Z",
    ".tgz",
    ".txz",
    ".tbz2",
    ".tbz",
    ".tzst",
    ".tar",
    ".zip",
    ".7z",
    ".rar",
    ".iso",
    ".cpio",
    ".jar",
    ".deb",
    ".rpm",
    ".gz",
    ".xz",
    ".bz2",
    ".zst",
];

/// Ruta temporal junto a `dst` donde se escribe antes del `rename` final:
/// `.nombre.<id>-<n>-<azar>.nido-part`. Si el nombre es muy largo, `.nido-part-<id>-<n>-<azar>`.
/// La parte al azar impide adivinar el nombre (y prepararle un enlace o un archivo que lo ocupe).
pub(crate) fn temp_for(dst: &Path, job: JobId, n: u64) -> PathBuf {
    marked(dst, job, n, "nido-part")
}

/// Ruta donde se aparta algo del usuario mientras dura una operación (lo reemplazado, un
/// renombrado en ciclo): `.nombre.<id>-<n>-<azar>.nido-aside`. Distinta de [`temp_for`] porque lo
/// apartado puede ser el único ejemplar de algo y la limpieza de restos nunca lo toca.
pub(crate) fn aside_for(dst: &Path, job: JobId, n: u64) -> PathBuf {
    marked(dst, job, n, "nido-aside")
}

fn marked(dst: &Path, job: JobId, n: u64, mark: &str) -> PathBuf {
    let parent = dst.parent().unwrap_or(Path::new("."));
    let name = dst.file_name().map(OsStr::as_bytes).unwrap_or(b"");
    let tag = format!("{:x}-{n}-{:08x}", job.0, azar());
    let suffix = format!(".{tag}.{mark}");
    let mut out = Vec::with_capacity(name.len() + suffix.len() + 1);
    if name.len() + suffix.len() < 250 {
        out.push(b'.');
        out.extend_from_slice(name);
        out.extend_from_slice(suffix.as_bytes());
    } else {
        out.extend_from_slice(format!(".{mark}-{tag}").as_bytes());
    }
    parent.join(OsString::from_vec(out))
}

/// 32 bits al azar del núcleo (`getrandom`); si no hay, la hora y el pid mezclados.
fn azar() -> u32 {
    let mut b = [0u8; 4];
    // SAFETY: `b` es un búfer propio de 4 bytes.
    let r = unsafe { libc::getrandom(b.as_mut_ptr().cast(), b.len(), libc::GRND_NONBLOCK) };
    if r == 4 {
        return u32::from_ne_bytes(b);
    }
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    (t as u32) ^ ((t >> 32) as u32) ^ std::process::id().rotate_left(16)
}

/// Un nombre con forma de temporal de copia de nido (`.….nido-part` o `.nido-part-…`): lo único
/// que la limpieza de restos puede borrar.
pub(crate) fn is_temp_name(name: &OsStr) -> bool {
    let b = name.as_bytes();
    b.first() == Some(&b'.') && (b.ends_with(b".nido-part") || b.starts_with(b".nido-part-"))
}

/// Separa `foto.jpg` en (`foto`, `.jpg`). Las carpetas y los archivos ocultos sin extensión no
/// se separan; `a.tar.gz` da (`a`, `.tar.gz`).
fn split_ext(name: &[u8], is_dir: bool) -> (&[u8], &[u8]) {
    if is_dir {
        return (name, b"");
    }
    for d in DOUBLE_EXT {
        let d = d.as_bytes();
        if name.len() > d.len() && name.ends_with(d) {
            let cut = name.len() - d.len();
            return (&name[..cut], &name[cut..]);
        }
    }
    match name.iter().rposition(|&b| b == b'.') {
        Some(0) | None => (name, b""),
        Some(i) => (&name[..i], &name[i..]),
    }
}

/// Quita un ` (n)` final: `foto (3)` → (`foto`, 3).
fn split_counter(stem: &[u8]) -> (&[u8], u64) {
    if stem.ends_with(b")")
        && let Some(open) = stem.iter().rposition(|&b| b == b'(')
        && open >= 1
        && stem[open - 1] == b' '
    {
        let digits = &stem[open + 1..stem.len() - 1];
        if !digits.is_empty()
            && digits.iter().all(u8::is_ascii_digit)
            && let Ok(n) = std::str::from_utf8(digits).unwrap_or("x").parse::<u64>()
        {
            return (&stem[..open - 1], n);
        }
    }
    (stem, 1)
}

/// Largo máximo de un componente de ruta en Linux.
const MAX_NAME: usize = 255;

/// Un nombre libre junto a `dst`: `foto.jpg` → `foto (2).jpg`, `foto (2).jpg` → `foto (3).jpg`.
#[inline(never)]
pub(crate) fn free_name(dst: &Path, is_dir: bool) -> Result<PathBuf, FsError> {
    let parent = dst.parent().unwrap_or(Path::new("."));
    let name = dst.file_name().map(OsStr::as_bytes).unwrap_or(b"");
    let (stem, ext) = split_ext(name, is_dir);
    let (base, start) = split_counter(stem);
    for n in start + 1..start + 10_000 {
        let suffix = format!(" ({n})");
        // Un componente mide como mucho 255 bytes: si no cabe, se recorta la raíz del nombre
        // (sin partir un carácter UTF-8) y, en el caso absurdo de una extensión enorme, ésta.
        let mut corte = ext.len().min(MAX_NAME - suffix.len().min(MAX_NAME));
        while corte > 0 && corte < ext.len() && (ext[corte] & 0xC0) == 0x80 {
            corte -= 1;
        }
        let ext = &ext[..corte];
        let room = MAX_NAME.saturating_sub(suffix.len() + ext.len());
        let mut cut = base.len().min(room);
        while cut > 0 && cut < base.len() && (base[cut] & 0xC0) == 0x80 {
            cut -= 1;
        }
        let mut v = Vec::with_capacity(MAX_NAME);
        v.extend_from_slice(&base[..cut]);
        v.extend_from_slice(suffix.as_bytes());
        v.extend_from_slice(ext);
        let cand = parent.join(OsString::from_vec(v));
        match std::fs::symlink_metadata(&cand) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(cand),
            Err(e) => return Err(FsError::from_io(&e, &cand)),
            Ok(_) => continue,
        }
    }
    Err(FsError::AlreadyExists(dst.into()))
}

/// Un nombre de archivo válido: sin `/`, sin NUL, no vacío, ni `.` ni `..`, ≤ 255 bytes.
pub(crate) fn valid_name(name: &OsStr) -> Result<(), FsError> {
    let b = name.as_bytes();
    if b.is_empty() || b == b"." || b == b".." || b.contains(&b'/') || b.contains(&0) || b.len() > MAX_NAME {
        return Err(FsError::InvalidName(name.to_string_lossy().into_owned()));
    }
    Ok(())
}

/// La raíz de un archivo comprimido: `fotos.tar.gz` → `fotos`.
pub(crate) fn archive_stem(path: &Path) -> OsString {
    let name = path.file_name().map(OsStr::as_bytes).unwrap_or(b"extraido");
    let lower = name.to_ascii_lowercase();
    for e in ARCHIVE_EXT {
        let e = e.to_ascii_lowercase();
        if lower.len() > e.len() && lower.ends_with(e.as_bytes()) {
            return OsString::from_vec(name[..name.len() - e.len()].to_vec());
        }
    }
    match name.iter().rposition(|&b| b == b'.') {
        Some(i) if i > 0 => OsString::from_vec(name[..i].to_vec()),
        _ => OsString::from_vec([name, b".d"].concat()),
    }
}

/// La raíz de un archivo comprimido convertida en un nombre de carpeta válido: `...zip` daría
/// `..` (la carpeta padre) y `.zip` daría vacío; esos se vuelven `nombre.d`.
pub(crate) fn archive_dir_name(path: &Path) -> OsString {
    let stem = archive_stem(path);
    if valid_name(&stem).is_ok() && stem.as_bytes() != b"." {
        return stem;
    }
    let name = path.file_name().map(OsStr::as_bytes).unwrap_or(b"extraido");
    let d = OsString::from_vec([name, b".d"].concat());
    if valid_name(&d).is_ok() { d } else { OsString::from("extraido") }
}

/// Un argumento de ruta seguro para programas externos: si empieza con `-` se antepone `./`
/// para que no se lea como opción.
pub(crate) fn arg_path(p: &Path) -> OsString {
    if p.as_os_str().as_bytes().first() == Some(&b'-') {
        Path::new(".").join(p).into_os_string()
    } else {
        p.as_os_str().to_owned()
    }
}

/// Decodifica `%20` y compañía (para el nombre que sale de una URL).
pub(crate) fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// El último segmento de la ruta de una URL, sin `?…` ni `#…` (todavía codificado).
pub(crate) fn url_file_segment(url: &str) -> Option<&str> {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (_, path) = rest.split_once('/')?;
    let last = path.rsplit('/').next()?;
    (!last.is_empty()).then_some(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn free_in(dir: &Path, name: &str, is_dir: bool) -> String {
        free_name(&dir.join(name), is_dir).unwrap().file_name().unwrap().to_string_lossy().into_owned()
    }

    #[test]
    fn nombres_libres() {
        let d = Path::new("/nido-ops-no-existe");
        assert_eq!(free_in(d, "foto.jpg", false), "foto (2).jpg");
        assert_eq!(free_in(d, "foto (2).jpg", false), "foto (3).jpg");
        assert_eq!(free_in(d, "a.tar.gz", false), "a (2).tar.gz");
        assert_eq!(free_in(d, ".bashrc", false), ".bashrc (2)");
        assert_eq!(free_in(d, "carpeta.d", true), "carpeta.d (2)");
        assert_eq!(free_in(d, "x (y)", false), "x (y) (2)");
        // Nombres de 255 bytes: se recorta la raíz para que quepa el contador.
        let largo = "n".repeat(255);
        let l = free_in(d, &largo, false);
        assert_eq!(l.len(), 255);
        assert!(l.ends_with(" (2)"));
        let con_ext = format!("{}.txt", "e".repeat(251));
        let l = free_in(d, &con_ext, false);
        assert_eq!((l.len(), l.ends_with(" (2).txt")), (255, true));
        // Multibyte: no se parte un carácter.
        let jp = "日".repeat(85);
        assert!(free_in(d, &jp, false).len() <= 255);
        // Una extensión multibyte que no cabe se recorta sin partir un carácter.
        let ext_jp = format!("x.{}", "日".repeat(84));
        let p = free_name(&d.join(&ext_jp), false).unwrap();
        let b = p.file_name().unwrap().as_bytes();
        assert!(b.len() <= 255 && std::str::from_utf8(b).is_ok(), "{:?}", p);
    }

    #[test]
    fn raices_y_nombres() {
        assert_eq!(archive_stem(Path::new("/a/fotos.tar.gz")), "fotos");
        assert_eq!(archive_stem(Path::new("/a/Doc.ZIP")), "Doc");
        assert_eq!(archive_stem(Path::new("/a/raro")), "raro.d");
        assert!(valid_name(OsStr::new("a/b")).is_err());
        assert!(valid_name(OsStr::new("..")).is_err());
        assert!(valid_name(OsStr::new("bien.txt")).is_ok());
        assert_eq!(arg_path(Path::new("-rf")), "./-rf");
        assert_eq!(percent_decode("mi%20foto%2.jpg"), b"mi foto%2.jpg");
        assert_eq!(url_file_segment("https://x.org/a/b%20c.png?x=1"), Some("b%20c.png"));
        assert_eq!(url_file_segment("https://x.org/"), None);
        assert_eq!(url_file_segment("https://x.org"), None);
        let t = temp_for(Path::new("/d/foto.jpg"), JobId(255), 1);
        let n = t.file_name().unwrap().to_str().unwrap();
        assert!(n.starts_with(".foto.jpg.ff-1-") && n.ends_with(".nido-part"), "{n}");
        assert!(is_temp_name(t.file_name().unwrap()));
        // Dos temporales iguales no se repiten: no se puede adivinar el nombre.
        assert_ne!(t, temp_for(Path::new("/d/foto.jpg"), JobId(255), 1));
        let a = aside_for(Path::new("/d/foto.jpg"), JobId(255), 1);
        assert!(!is_temp_name(a.file_name().unwrap()), "lo apartado no se limpia nunca");
        assert!(!is_temp_name(OsStr::new("foto.nido-part")));
    }

    #[test]
    fn raiz_de_extraccion_no_sale_de_la_carpeta() {
        assert_eq!(archive_dir_name(Path::new("/a/...zip")), "...zip.d");
        assert_eq!(archive_dir_name(Path::new("/a/..zip")), "..zip.d");
        assert_eq!(archive_dir_name(Path::new("/a/fotos.zip")), "fotos");
    }
}
