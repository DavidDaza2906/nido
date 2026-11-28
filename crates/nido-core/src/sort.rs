//! Orden de entradas. Vive en el núcleo para que la vista, la búsqueda y los tests ordenen
//! igual. `nido-fs` (W1-1) puede optimizarlo, pero sin cambiar el resultado.

use crate::entry::Entry;
use crate::ids::ColumnId;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortKey {
    Name,
    Size,
    Mtime,
    /// Por tipo MIME, y después por nombre.
    Kind,
    /// Por extensión, y después por nombre.
    Extension,
    /// Por una columna de plugin: usar [`sorted_with`] con sus valores. Con [`sorted`] cae a
    /// nombre.
    Column(ColumnId),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sort {
    pub key: SortKey,
    pub desc: bool,
    pub folders_first: bool,
}

/// Quita acentos y pasa a minúsculas una letra latina (`Á` → `a`, `ñ` → `n`, `Ø` → `o`).
/// Cubre Latin-1 y Latin Extended-A, que es lo que aparece en nombres de archivo en español,
/// portugués, francés, alemán y polaco. El resto solo pasa a minúsculas.
pub fn fold_char(c: char) -> char {
    let c = if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) };
    match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' => 's',
        'ţ' | 'ť' | 'ŧ' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        c => c,
    }
}

/// [`fold_char`] sobre un texto (para el filtro rápido y la búsqueda).
pub fn fold_str(s: &str) -> String {
    s.chars().map(fold_char).collect()
}

/// Orden "natural": `a2 < a10`, sin distinguir mayúsculas ni acentos (`Ábaco < zeta`), con
/// desempate estable por bytes. Si algún nombre no es UTF-8 válido, compara por bytes con
/// plegado ASCII.
pub fn natural_cmp(a: &OsStr, b: &OsStr) -> Ordering {
    match (a.to_str(), b.to_str()) {
        (Some(x), Some(y)) => natural_chars(x, y),
        _ => natural_bytes(a.as_bytes(), b.as_bytes()),
    }
    .then_with(|| a.as_bytes().cmp(b.as_bytes()))
}

fn natural_chars(a: &str, b: &str) -> Ordering {
    let mut x = a.chars().peekable();
    let mut y = b.chars().peekable();
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let na = take_digits(&mut x);
                let nb = take_digits(&mut y);
                let o = cmp_numbers(na.as_bytes(), nb.as_bytes());
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = fold_char(c).cmp(&fold_char(d));
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

fn take_digits(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut s = String::new();
    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
        s.push(c);
        it.next();
    }
    s
}

/// Compara dos cadenas de dígitos como números, de cualquier largo.
fn cmp_numbers(a: &[u8], b: &[u8]) -> Ordering {
    let a = trim_zeros(a);
    let b = trim_zeros(b);
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn natural_bytes(a: &[u8], b: &[u8]) -> Ordering {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let (x, y) = (a[i], b[j]);
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let si = i;
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let o = cmp_numbers(&a[si..i], &b[sj..j]);
            if o != Ordering::Equal {
                return o;
            }
        } else {
            let o = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
            if o != Ordering::Equal {
                return o;
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j))
}

fn trim_zeros(s: &[u8]) -> &[u8] {
    let k = s.iter().take_while(|&&c| c == b'0').count();
    &s[k.min(s.len().saturating_sub(1))..]
}

fn extension(e: &Entry) -> &[u8] {
    let n = e.name.as_bytes();
    match n.iter().rposition(|&c| c == b'.') {
        Some(0) | None => b"",
        Some(i) => &n[i + 1..],
    }
}

/// Ordena los índices `idx` de `entries` según `sort`. Una columna de plugin cae a nombre.
pub fn sorted(entries: &[Entry], idx: Vec<usize>, sort: &Sort) -> Vec<usize> {
    sorted_with(entries, idx, sort, None)
}

/// Compara dos entradas como lo hace [`sorted_with`]: carpetas primero, la clave, desempate
/// por nombre y `desc`. `column` son los valores de una columna de plugin para `a` y `b`
/// (solo se usan con `SortKey::Column`). Sirve para intercalar entradas nuevas con búsqueda
/// binaria sin reordenar todo (RFC 0002).
pub fn compare(a: &Entry, b: &Entry, sort: &Sort, column: Option<(Option<&str>, Option<&str>)>) -> Ordering {
    if sort.folders_first {
        let o = b.is_dir_like().cmp(&a.is_dir_like());
        if o != Ordering::Equal {
            return o;
        }
    }
    let by_name = || natural_cmp(&a.name, &b.name);
    let o = match &sort.key {
        SortKey::Name => by_name(),
        SortKey::Column(_) => match column {
            Some((Some(x), Some(y))) => natural_cmp(OsStr::new(x), OsStr::new(y)).then_with(by_name),
            Some((Some(_), None)) => Ordering::Less,
            Some((None, Some(_))) => Ordering::Greater,
            _ => by_name(),
        },
        SortKey::Size => a.size.cmp(&b.size).then_with(by_name),
        SortKey::Mtime => a.mtime.cmp(&b.mtime).then_with(by_name),
        SortKey::Kind => a.mime.cmp(&b.mime).then_with(by_name),
        SortKey::Extension => {
            natural_cmp(OsStr::from_bytes(extension(a)), OsStr::from_bytes(extension(b))).then_with(by_name)
        }
    };
    if sort.desc { o.reverse() } else { o }
}

/// Ordena los índices `idx` de `entries`. `column` da el valor de una columna de plugin para
/// el índice en `entries` (solo con `SortKey::Column`). Los valores que parecen números se
/// comparan como números; los `None` van al final.
pub fn sorted_with(
    entries: &[Entry],
    mut idx: Vec<usize>,
    sort: &Sort,
    column: Option<&dyn Fn(usize) -> Option<String>>,
) -> Vec<usize> {
    let values: Option<Vec<Option<String>>> = match (&sort.key, column) {
        (SortKey::Column(_), Some(f)) => {
            let mut v = vec![None; entries.len()];
            for &i in &idx {
                v[i] = f(i);
            }
            Some(v)
        }
        _ => None,
    };
    idx.sort_by(|&a, &b| {
        let col = values.as_ref().map(|v| (v[a].as_deref(), v[b].as_deref()));
        compare(&entries[a], &entries[b], sort, col)
    });
    idx
}

/// Patrones del diálogo de archivos: `*.png` o `*.[jJ][pP][gG]` (glob, sin distinguir
/// mayúsculas) o `image/*` (MIME, necesita `entry.mime`).
pub fn matches_any_glob(e: &Entry, pats: &[String]) -> bool {
    pats.iter().any(|p| {
        if p.contains('/') && !p.starts_with('*') {
            e.mime.as_ref().is_some_and(|m| m.matches(p))
        } else {
            glob_match(p.as_bytes(), e.name.as_bytes())
        }
    })
}

/// Glob con `*`, `?` y clases `[abc]`, `[a-z]`, `[!abc]`, sin distinguir mayúsculas ASCII.
pub fn glob_match(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while si < s.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            mark = si;
            pi += 1;
            continue;
        }
        if pi < p.len()
            && let Some((ok, len)) = match_one(&p[pi..], s[si])
            && ok
        {
            pi += len;
            si += 1;
            continue;
        }
        match star {
            Some(st) => {
                pi = st + 1;
                mark += 1;
                si = mark;
            }
            None => return false,
        }
    }
    p[pi..].iter().all(|&c| c == b'*')
}

/// ¿El primer elemento del patrón (`?`, una clase o un carácter) acepta `c`? Devuelve
/// `(acepta, largo del elemento en el patrón)`. `None` si es `*`.
fn match_one(p: &[u8], c: u8) -> Option<(bool, usize)> {
    let c = c.to_ascii_lowercase();
    match p[0] {
        b'*' => None,
        b'?' => Some((true, 1)),
        b'[' => {
            let Some(end) = p.iter().skip(2).position(|&x| x == b']').map(|i| i + 2) else {
                return Some((c == b'[', 1));
            };
            let body = &p[1..end];
            let (neg, body) = match body.first() {
                Some(b'!' | b'^') => (true, &body[1..]),
                _ => (false, body),
            };
            let mut hit = false;
            let mut i = 0;
            while i < body.len() {
                let lo = body[i].to_ascii_lowercase();
                if i + 2 < body.len() && body[i + 1] == b'-' {
                    let hi = body[i + 2].to_ascii_lowercase();
                    hit |= (lo..=hi).contains(&c);
                    i += 3;
                } else {
                    hit |= lo == c;
                    i += 1;
                }
            }
            Some((hit != neg, end + 1))
        }
        x => Some((x.to_ascii_lowercase() == c, 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    fn cmp(a: &str, b: &str) -> Ordering {
        natural_cmp(OsStr::new(a), OsStr::new(b))
    }

    #[test]
    fn natural() {
        assert_eq!(cmp("a2", "a10"), Ordering::Less);
        assert_eq!(cmp("A2", "a10"), Ordering::Less);
        assert_eq!(cmp("foto 007", "foto 7"), Ordering::Less); // empate numérico: desempate estable por bytes
        assert_eq!(cmp("abc", "abd"), Ordering::Less);
        assert_eq!(cmp("abc", "ab"), Ordering::Greater);
        assert_eq!(cmp("Zeta", "alfa"), Ordering::Greater);
        assert_eq!(cmp("x99999999999999999999999", "x100000000000000000000000"), Ordering::Less);
        let raro = OsString::from_vec(vec![b'a', 0xff]);
        assert_eq!(natural_cmp(&raro, OsStr::new("a")), Ordering::Greater);
    }

    #[test]
    fn acentos() {
        assert_eq!(cmp("Ábaco", "zeta"), Ordering::Less);
        assert_eq!(cmp("Él", "Zoe"), Ordering::Less);
        assert_eq!(cmp("ñandú", "oso"), Ordering::Less);
        assert_eq!(cmp("canción 2", "Cancion 10"), Ordering::Less);
        assert_ne!(cmp("año", "ano"), Ordering::Equal, "el desempate por bytes mantiene el orden estable");
        assert_eq!(fold_str("ÉLÉCTRICO Łódź"), "electrico lodz");
    }

    #[test]
    fn globs() {
        assert!(glob_match(b"*.png", b"Foto.PNG"));
        assert!(glob_match(b"a?c", b"abc"));
        assert!(!glob_match(b"*.png", b"foto.jpg"));
        assert!(glob_match(b"*", b""));
        assert!(glob_match(b"*a*b", b"xxaxxb"));
        assert!(glob_match(b"*.[jJ][pP][gG]", b"foto.JPG"));
        assert!(glob_match(b"img[0-9].png", b"img7.png"));
        assert!(!glob_match(b"img[!0-9].png", b"img7.png"));
        assert!(glob_match(b"[ab]*", b"beta"));
    }

    #[test]
    fn columna_de_plugin() {
        let mk = |n: &str| crate::Entry {
            id: crate::EntryId::fresh(),
            name: n.into(),
            path: n.into(),
            kind: crate::EntryKind::File,
            size: None,
            mtime: None,
            mode: 0,
            hidden: false,
            mime: None,
            trash: None,
        };
        let es = vec![mk("a"), mk("b"), mk("c")];
        let vals = ["10", "2", ""];
        let f = |i: usize| (!vals[i].is_empty()).then(|| vals[i].to_string());
        let s = Sort { key: SortKey::Column(ColumnId("plugin:x.lineas".into())), desc: false, folders_first: true };
        assert_eq!(sorted_with(&es, vec![0, 1, 2], &s, Some(&f)), vec![1, 0, 2]);
    }
}
