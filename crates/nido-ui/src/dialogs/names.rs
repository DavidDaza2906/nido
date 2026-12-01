//! Utilidades de nombres para los diálogos: dónde termina el nombre y empieza la extensión,
//! nombres válidos y libres, y el patrón de "renombrar varios".

use nido_core::i18n::{fill, tr};

/// Extensiones de compresión que, detrás de `.tar`, cuentan como una sola (`copia.tar.gz`).
const COMPRESSED: [&str; 7] = ["gz", "xz", "bz2", "zst", "lz", "lz4", "z"];

/// Largo en bytes de la parte del nombre **sin** la extensión: lo que se preselecciona al
/// renombrar.
///
/// - `foto.png` → `foto`; `informe.final.pdf` → `informe.final`.
/// - `copia.tar.gz` → `copia` (las extensiones dobles de tar cuentan como una).
/// - `.bashrc` y `.gitignore` no tienen extensión: se selecciona todo.
/// - Una carpeta (`is_dir`) se selecciona entera, aunque tenga un punto (`v1.2`).
/// - Una "extensión" vacía (`nota.`) o con espacios (`Dr. Strange`) no lo es.
pub fn stem_len(name: &str, is_dir: bool) -> usize {
    if is_dir {
        return name.len();
    }
    let Some(dot) = name.rfind('.') else { return name.len() };
    if dot == 0 || dot + 1 == name.len() {
        return name.len();
    }
    let ext = &name[dot + 1..];
    if ext.chars().any(char::is_whitespace) {
        return name.len();
    }
    // `.tar.gz`: la extensión es todo lo que sigue al `.tar`.
    if COMPRESSED.contains(&ext.to_ascii_lowercase().as_str()) {
        let head = &name[..dot];
        if head.len() > 4
            && head.is_char_boundary(head.len() - 4)
            && head[head.len() - 4..].eq_ignore_ascii_case(".tar")
        {
            return head.len() - 4;
        }
    }
    dot
}

/// Por qué un nombre no se puede usar, si no se puede.
pub fn name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some(tr("The name can't be empty"))
    } else if name == "." || name == ".." {
        Some(tr("The name can't be . or .."))
    } else if name.contains('/') || name.contains('\0') {
        Some(tr("The name can't contain /"))
    } else if name.len() > 255 {
        Some(tr("The name is too long (255 bytes maximum)"))
    } else {
        None
    }
}

/// Un nombre que no existe todavía: `base`, y si está tomado, `base (2)`, `base (3)`… La
/// numeración va antes de la extensión (`foto (2).png`, `copia (2).tar.gz`).
pub fn unique_name(base: &str, is_dir: bool, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_string();
    }
    let at = stem_len(base, is_dir);
    let (stem, ext) = base.split_at(at);
    (2..10_000)
        .map(|n| format!("{stem} ({n}){ext}"))
        .find(|c| !taken(c))
        .unwrap_or_else(|| fill(tr("{stem} (copy){ext}"), &[("stem", stem), ("ext", ext)]))
}

/// Aplica el patrón de "renombrar varios" a un nombre.
///
/// Marcas: `{name}` (nombre sin extensión), `{ext}` (extensión con su punto, o nada), `{N}`
/// (el nombre completo), `{n}` (contador) y `{n:3}` (contador con ceros hasta 3 cifras). Lo
/// demás se copia tal cual, y una `{` sin marca conocida también.
pub fn expand(pattern: &str, name: &str, is_dir: bool, n: u64) -> String {
    let at = stem_len(name, is_dir);
    let (stem, ext) = name.split_at(at);
    let mut out = String::with_capacity(pattern.len() + name.len());
    let mut rest = pattern;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let Some(j) = tail.find('}') else {
            out.push_str(tail);
            rest = "";
            break;
        };
        let tag = &tail[1..j];
        let known = match tag {
            "name" => Some(stem.to_string()),
            "ext" => Some(ext.to_string()),
            "N" => Some(name.to_string()),
            "n" => Some(n.to_string()),
            t => t
                .strip_prefix("n:")
                .and_then(|w| w.parse::<usize>().ok())
                .filter(|w| *w <= 12)
                .map(|w| format!("{n:0w$}")),
        };
        match known {
            Some(s) => {
                out.push_str(&s);
                rest = &tail[j + 1..];
            }
            None => {
                out.push('{');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Lo que se escribe en "Renombrar varios", a un patrón de [`expand`]. Con marcas (`{…}`)
/// se usa tal cual. Si no, como en Dolphin: cada `#` seguido marca dónde va el número (`##` =
/// `01`), sin `#` el número va al final (`vacaciones 1`), y se conserva la extensión.
pub fn simple_pattern(p: &str) -> String {
    if p.contains('{') {
        return p.to_string();
    }
    let mut out = String::with_capacity(p.len() + 12);
    let mut hashes = 0usize;
    let mut numbered = false;
    let flush = |out: &mut String, h: &mut usize, numbered: &mut bool| {
        if *h > 0 {
            if *h == 1 {
                out.push_str("{n}")
            } else {
                out.push_str(&format!("{{n:{h}}}"))
            }
            *numbered = true;
            *h = 0;
        }
    };
    for c in p.chars() {
        if c == '#' {
            hashes += 1;
        } else {
            flush(&mut out, &mut hashes, &mut numbered);
            out.push(c);
        }
    }
    flush(&mut out, &mut hashes, &mut numbered);
    if !numbered {
        out.push_str(" {n}");
    }
    out.push_str("{ext}");
    out
}

/// `1 elemento` / `3 elementos`.
pub fn count_label(n: usize) -> String {
    if n == 1 { tr("1 item").into() } else { fill(tr("{n} items"), &[("n", &n.to_string())]) }
}
