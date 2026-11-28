//! Base de datos MIME de shared-mime-info: globs, magic, alias y subclases.
//!
//! Se leen `globs2`, `magic`, `aliases` y `subclasses` de cada `$XDG_DATA_DIRS/mime` y de
//! `~/.local/share/mime`; las del usuario pisan a las del sistema. Parser propio, sin
//! dependencias. El orden de decisión imita al de GLib (`g_content_type_guess`):
//!
//! 1. carpetas y archivos especiales por `stat` (`inode/*`);
//! 2. glob por nombre (patrón más largo, luego peso);
//! 3. solo si se pide (`deep`) y hace falta: magic sobre el contenido; y si no hay nada,
//!    texto plano u `application/octet-stream`.

use crate::paths::OpenPaths;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::Path;

/// Tope de lo que se lee de un archivo para el magic (la regla más lejana ronda los 70 KB).
const MAX_SNIFF: usize = 128 * 1024;
/// Prefijo que se mira para decidir "texto o binario" cuando el magic no dice nada.
const TEXT_SNIFF: usize = 512;

#[derive(Debug, Clone)]
struct GlobEntry {
    weight: u32,
    mime: String,
    /// El patrón tal cual está en el archivo (para comparar si es sensible a mayúsculas).
    pattern: String,
    cs: bool,
    /// Orden de aparición: desempata entre globs del mismo peso.
    seq: usize,
    /// Solo para los globs generales: el patrón ya partido en caracteres, tal cual y en
    /// minúsculas (así no se reasigna por cada nombre que se consulta).
    chars: Vec<char>,
    chars_lower: Vec<char>,
}

#[derive(Debug)]
struct MagicRule {
    start: usize,
    value: Vec<u8>,
    mask: Option<Vec<u8>>,
    range: usize,
    children: Vec<MagicRule>,
}

#[derive(Debug)]
struct MagicEntry {
    priority: u32,
    mime: String,
    rules: Vec<MagicRule>,
}

/// Todo lo que se sabe de tipos MIME en este sistema.
#[derive(Debug, Default)]
pub struct MimeDb {
    /// Nombre completo en minúsculas → globs literales (`Makefile`, `README`).
    literals: HashMap<String, Vec<GlobEntry>>,
    /// Sufijo con punto en minúsculas (`.tar.gz`) → globs `*.tar.gz`.
    suffixes: HashMap<String, Vec<GlobEntry>>,
    /// El resto (`README*`, `*~`, `*.[1-9]`).
    others: Vec<GlobEntry>,
    aliases: HashMap<String, String>,
    parents: HashMap<String, Vec<String>>,
    magic: Vec<MagicEntry>,
    max_extent: usize,
    seq: usize,
}

impl MimeDb {
    /// Carga la base desde los directorios de `paths` (el del usuario manda).
    pub fn load(paths: &OpenPaths) -> Self {
        let dirs: Vec<_> = paths.all_data().map(|d| d.join("mime")).collect();
        Self::load_dirs(&dirs)
    }

    /// Como `load` pero con directorios `mime/` explícitos, del de mayor prioridad al menor.
    pub fn load_dirs(dirs: &[std::path::PathBuf]) -> Self {
        let mut db = MimeDb::default();
        // De menor a mayor prioridad: lo posterior pisa a lo anterior.
        for d in dirs.iter().rev() {
            db.read_globs(d);
            db.read_aliases(d);
            db.read_subclasses(d);
            db.read_magic(d);
        }
        // Magic: las prioridades altas primero; el orden estable respeta el del archivo.
        db.magic.sort_by_key(|m| std::cmp::Reverse(m.priority));
        db.max_extent = db.magic.iter().flat_map(|m| m.rules.iter()).map(rule_extent).max().unwrap_or(0).min(MAX_SNIFF);
        db
    }

    fn read_globs(&mut self, dir: &Path) {
        let (text, v2) = match fs::read_to_string(dir.join("globs2")) {
            Ok(t) => (t, true),
            Err(_) => match fs::read_to_string(dir.join("globs")) {
                Ok(t) => (t, false),
                Err(_) => return,
            },
        };
        for line in text.lines() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let mut it = line.splitn(4, ':');
            let (weight, mime, pat, flags) = if v2 {
                let w = it.next().and_then(|w| w.parse().ok()).unwrap_or(50);
                (w, it.next(), it.next(), it.next().unwrap_or(""))
            } else {
                // `globs` viejo: `mime:glob`
                (50, it.next(), it.next(), "")
            };
            let (Some(mime), Some(pat)) = (mime, pat) else { continue };
            if pat == "__NOGLOBS__" {
                self.remove_globs_of(mime);
                continue;
            }
            self.seq += 1;
            let entry = GlobEntry {
                weight,
                mime: mime.to_string(),
                pattern: pat.to_string(),
                cs: flags.split(',').any(|f| f == "cs"),
                seq: self.seq,
                chars: pat.chars().collect(),
                chars_lower: pat.to_lowercase().chars().collect(),
            };
            self.add_glob(entry);
        }
    }

    fn remove_globs_of(&mut self, mime: &str) {
        for v in self.literals.values_mut().chain(self.suffixes.values_mut()) {
            v.retain(|e| e.mime != mime);
        }
        self.others.retain(|e| e.mime != mime);
    }

    fn add_glob(&mut self, e: GlobEntry) {
        let has_wild = |s: &str| s.contains(['*', '?', '[']);
        let key = e.pattern.to_lowercase();
        if !has_wild(&e.pattern) {
            self.literals.entry(key).or_default().push(e);
        } else if let Some(rest) = e.pattern.strip_prefix('*').filter(|r| r.starts_with('.') && !has_wild(r)) {
            let k = rest.to_lowercase();
            self.suffixes.entry(k).or_default().push(e);
        } else {
            self.others.push(e);
        }
    }

    fn read_aliases(&mut self, dir: &Path) {
        let Ok(t) = fs::read_to_string(dir.join("aliases")) else { return };
        for l in t.lines() {
            if let Some((a, c)) = l.split_once(' ') {
                self.aliases.insert(a.trim().to_string(), c.trim().to_string());
            }
        }
    }

    fn read_subclasses(&mut self, dir: &Path) {
        let Ok(t) = fs::read_to_string(dir.join("subclasses")) else { return };
        for l in t.lines() {
            if let Some((s, p)) = l.split_once(' ') {
                let v = self.parents.entry(s.trim().to_string()).or_default();
                let p = p.trim().to_string();
                if !v.contains(&p) {
                    v.push(p);
                }
            }
        }
    }

    fn read_magic(&mut self, dir: &Path) {
        let Ok(data) = fs::read(dir.join("magic")) else { return };
        parse_magic(&data, &mut self.magic);
    }

    /// El nombre canónico de un tipo (resuelve alias).
    pub fn canonical<'a>(&'a self, mime: &'a str) -> &'a str {
        self.aliases.get(mime).map(String::as_str).unwrap_or(mime)
    }

    /// Antepasados de un tipo, del más cercano al más lejano, sin `application/octet-stream`.
    /// `text/*` siempre desciende de `text/plain`, como manda la especificación.
    pub fn ancestors(&self, mime: &str) -> Vec<String> {
        let start = self.canonical(mime).to_string();
        let mut out: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::from([start.clone()]);
        let mut queue = std::collections::VecDeque::from([start.clone()]);
        while let Some(m) = queue.pop_front() {
            let mut ps: Vec<String> = self.parents.get(&m).cloned().unwrap_or_default();
            if m.starts_with("text/") && m != "text/plain" && !ps.iter().any(|p| p == "text/plain") && ps.is_empty() {
                ps.push("text/plain".into());
            }
            for p in ps {
                let p = self.canonical(&p).to_string();
                if p != "application/octet-stream" && seen.insert(p.clone()) {
                    out.push(p.clone());
                    queue.push_back(p);
                }
            }
        }
        if start.starts_with("text/") && start != "text/plain" && !out.iter().any(|p| p == "text/plain") {
            out.push("text/plain".into());
        }
        out
    }

    /// `a` es el mismo tipo que `b` o desciende de él.
    pub fn is_a(&self, a: &str, b: &str) -> bool {
        let (a, b) = (self.canonical(a), self.canonical(b));
        a == b || b == "application/octet-stream" || self.ancestors(a).iter().any(|p| p == b)
    }

    /// Los globs que aplican a un nombre, según el algoritmo de la especificación: primero se
    /// prueba el nombre tal cual contra todos los patrones; si nada coincide, el nombre en
    /// minúsculas contra los patrones que no son sensibles a mayúsculas. Entre varios se
    /// queda con los del patrón más largo (`.tar.gz` gana a `.gz`), por peso y orden.
    /// Con más de un tipo (`*.html` es `text/html` y `application/xhtml+xml`) el llamador
    /// desempata con el contenido.
    pub fn glob_candidates(&self, name: &str) -> Vec<String> {
        let mut hits = self.glob_hits(name, true);
        if hits.is_empty() {
            hits = self.glob_hits(name, false);
        }
        let Some(longest) = hits.iter().map(|e| e.pattern.len()).max() else {
            return Vec::new();
        };
        hits.retain(|e| e.pattern.len() == longest);
        hits.sort_by_key(|e| (std::cmp::Reverse(e.weight), e.seq));
        let mut out: Vec<String> = Vec::new();
        for e in hits {
            let m = self.canonical(&e.mime).to_string();
            if !out.contains(&m) {
                out.push(m);
            }
        }
        out
    }

    /// `exact`: el nombre tal cual contra cualquier patrón. Si no, el nombre en minúsculas
    /// contra los patrones insensibles a mayúsculas.
    fn glob_hits(&self, name: &str, exact: bool) -> Vec<&GlobEntry> {
        let lower = name.to_lowercase();
        let probe = |e: &&GlobEntry| exact || !e.cs;
        let mut hits: Vec<&GlobEntry> = Vec::new();
        if let Some(v) = self.literals.get(&lower) {
            hits.extend(v.iter().filter(probe).filter(|e| !exact || e.pattern == name));
        }
        for (i, _) in name.match_indices('.') {
            let suffix = &name[i..];
            if let Some(v) = self.suffixes.get(&suffix.to_lowercase()) {
                hits.extend(v.iter().filter(probe).filter(|e| !exact || &e.pattern[1..] == suffix));
            }
        }
        if !self.others.is_empty() {
            let (n_exact, n_lower): (Vec<char>, Vec<char>) = (name.chars().collect(), lower.chars().collect());
            hits.extend(
                self.others
                    .iter()
                    .filter(probe)
                    .filter(|e| if exact { fnmatch(&e.chars, &n_exact) } else { fnmatch(&e.chars_lower, &n_lower) }),
            );
        }
        hits
    }

    /// Tipo por nombre únicamente. `None` si el glob no sabe (o si empata entre varios: en ese
    /// caso devuelve el primero, que es lo que haría cualquier lector sin contenido).
    pub fn mime_for_name(&self, name: &str) -> Option<String> {
        self.glob_candidates(name).into_iter().next()
    }

    /// Cuántos bytes hay que leer para evaluar todo el magic.
    pub fn sniff_len(&self) -> usize {
        self.max_extent.max(TEXT_SNIFF)
    }

    /// Mejor coincidencia de magic en `data`. Con `among`, solo cuentan esos tipos exactos.
    fn magic_lookup(&self, data: &[u8], among: Option<&[String]>) -> Option<(u32, &str)> {
        self.magic
            .iter()
            .filter(|m| among.is_none_or(|a| a.iter().any(|x| x == self.canonical(&m.mime))))
            .find(|m| m.rules.iter().any(|r| rule_matches(r, data)))
            .map(|m| (m.priority, m.mime.as_str()))
    }

    /// Decide el tipo de un archivo regular. `data` es el comienzo del contenido (como mucho
    /// [`sniff_len`](Self::sniff_len) bytes) o `None` si no se leyó. Mismo orden que GLib:
    /// un único glob manda aunque el contenido diga otra cosa; si hay varios gana el que el
    /// contenido confirme, y si no hay ninguno el contenido decide.
    pub fn decide(&self, name: &str, data: Option<&[u8]>) -> Option<String> {
        let globs = self.glob_candidates(name);
        let Some(data) = data else {
            return globs.into_iter().next();
        };
        match globs.len() {
            1 => return globs.into_iter().next(),
            0 => {
                if let Some((_, m)) = self.magic_lookup(data, None) {
                    return Some(self.canonical(m).to_string());
                }
            }
            _ => {
                // Como GLib: lo olfateado es la mejor coincidencia de magic o, si no hay y
                // parece texto, `text/plain`. Con prioridad >= 80 manda eso; si no, gana el
                // primer candidato del glob que sea ese tipo o descienda de él (un `*.pub` de
                // texto es `text/x-ssh-public-key`, subclase de `text/plain`, y no
                // `vnd.ms-publisher`); si ninguno, el primer candidato. GLib solo mira los 10
                // primeros candidatos (un `.pem` de texto le sale `pkcs7-mime`); aquí se miran
                // todos, como KDE (`x-pem-file`).
                let sniffed = match self.magic_lookup(data, None) {
                    Some((p, m)) => Some((p, self.canonical(m))),
                    None if !data.is_empty() && looks_like_text(data) => Some((0, "text/plain")),
                    None => None,
                };
                if let Some((prio, s)) = sniffed {
                    if prio >= 80 {
                        return Some(s.to_string());
                    }
                    if let Some(g) = globs.iter().find(|g| self.is_a(g, s)) {
                        return Some(g.clone());
                    }
                }
                return globs.into_iter().next();
            }
        }
        if data.is_empty() {
            return Some("application/x-zerosize".into());
        }
        Some(if looks_like_text(data) { "text/plain" } else { "application/octet-stream" }.into())
    }

    /// El tipo de una ruta. `deep = false`: solo `stat` y glob (`None` si el glob no resuelve
    /// un archivo regular). `deep = true`: además lee el principio del archivo.
    /// `None` si la ruta no existe o no se puede leer.
    pub fn mime_for_path(&self, path: &Path, deep: bool) -> Option<String> {
        use std::os::unix::fs::FileTypeExt;
        let meta = match fs::metadata(path) {
            Ok(m) => m,
            // Enlace roto: el propio enlace.
            Err(_) => return fs::symlink_metadata(path).ok().map(|_| "inode/symlink".to_string()),
        };
        let ft = meta.file_type();
        if ft.is_dir() {
            return Some("inode/directory".into());
        } else if ft.is_char_device() {
            return Some("inode/chardevice".into());
        } else if ft.is_block_device() {
            return Some("inode/blockdevice".into());
        } else if ft.is_fifo() {
            return Some("inode/fifo".into());
        } else if ft.is_socket() {
            return Some("inode/socket".into());
        }
        let name = path.file_name()?.to_string_lossy();
        if !deep {
            return self.mime_for_name(&name);
        }
        // Los globs sin ambigüedad no necesitan el contenido, salvo para desmentir la
        // extensión; leer ~unos KB es barato y este modo es el "seguro".
        let data = read_head(path, self.sniff_len());
        match data {
            Ok(d) => self.decide(&name, Some(&d)),
            // Sin permiso de lectura: lo que diga el nombre.
            Err(_) => self.mime_for_name(&name),
        }
    }
}

fn read_head(path: &Path, n: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(n.min(8192));
    fs::File::open(path)?.take(n as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Heurística de texto: ni NUL ni controles raros en el prefijo.
fn looks_like_text(data: &[u8]) -> bool {
    let head = &data[..data.len().min(TEXT_SNIFF)];
    !head.iter().any(|&b| b == 0 || (b < 32 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0c | 0x08 | 0x1b)) || b == 0x7f)
}

fn rule_extent(r: &MagicRule) -> usize {
    let own = r.start + r.range + r.value.len();
    r.children.iter().map(rule_extent).max().map_or(own, |c| c.max(own))
}

fn rule_matches(r: &MagicRule, data: &[u8]) -> bool {
    let n = r.value.len();
    let hit = (r.start..=r.start + r.range).any(|off| {
        let Some(win) = data.get(off..off + n) else { return false };
        match &r.mask {
            None => win == r.value.as_slice(),
            Some(m) => win.iter().zip(&r.value).zip(m).all(|((d, v), m)| d & m == v & m),
        }
    });
    hit && (r.children.is_empty() || r.children.iter().any(|c| rule_matches(c, data)))
}

/// Parser del binario `magic` ("MIME-Magic\0\n" y secciones `[prio:tipo]`).
fn parse_magic(data: &[u8], out: &mut Vec<MagicEntry>) {
    const HEAD: &[u8] = b"MIME-Magic\0\n";
    if !data.starts_with(HEAD) {
        return;
    }
    let mut pos = HEAD.len();
    // Pila de reglas abiertas: (indent, regla). Al cerrar un nivel se cuelga del padre, o, si
    // no tiene, pasa a `done` (reglas de primer nivel, que se combinan con OR).
    let mut stack: Vec<(usize, MagicRule)> = Vec::new();
    let mut done: Vec<MagicRule> = Vec::new();
    let mut cur: Option<MagicEntry> = None;

    fn collapse(stack: &mut Vec<(usize, MagicRule)>, done: &mut Vec<MagicRule>, to: usize) {
        while stack.last().is_some_and(|l| l.0 >= to) {
            let Some((_, r)) = stack.pop() else { break };
            match stack.last_mut() {
                Some(parent) => parent.1.children.push(r),
                None => done.push(r),
            }
        }
    }
    fn flush(
        cur: &mut Option<MagicEntry>,
        stack: &mut Vec<(usize, MagicRule)>,
        done: &mut Vec<MagicRule>,
        out: &mut Vec<MagicEntry>,
    ) {
        collapse(stack, done, 0);
        let rules = std::mem::take(done);
        if let Some(mut e) = cur.take() {
            e.rules = rules;
            out.push(e);
        }
    }

    while pos < data.len() {
        if data[pos] == b'[' {
            flush(&mut cur, &mut stack, &mut done, out);
            let Some(end) = data[pos..].iter().position(|&b| b == b'\n') else { break };
            let line = String::from_utf8_lossy(&data[pos + 1..pos + end]);
            let line = line.trim_end_matches(']');
            if let Some((p, m)) = line.split_once(':') {
                cur = Some(MagicEntry { priority: p.parse().unwrap_or(50), mime: m.to_string(), rules: Vec::new() });
            }
            pos += end + 1;
            continue;
        }
        // Línea de regla.
        let mut p = pos;
        let num = |p: &mut usize| {
            let s = *p;
            while *p < data.len() && data[*p].is_ascii_digit() {
                *p += 1;
            }
            std::str::from_utf8(&data[s..*p]).ok().and_then(|t| t.parse::<usize>().ok())
        };
        let indent = num(&mut p).unwrap_or(0);
        if data.get(p) != Some(&b'>') {
            // Línea ilegible: saltarla.
            match data[pos..].iter().position(|&b| b == b'\n') {
                Some(e) => pos += e + 1,
                None => break,
            }
            continue;
        }
        p += 1;
        let start = num(&mut p).unwrap_or(0);
        if data.get(p) != Some(&b'=') || p + 3 > data.len() {
            break;
        }
        p += 1;
        let vlen = ((data[p] as usize) << 8) | data[p + 1] as usize;
        p += 2;
        if p + vlen > data.len() {
            break;
        }
        let value = data[p..p + vlen].to_vec();
        p += vlen;
        let mut mask = None;
        let mut range = 0;
        while p < data.len() && data[p] != b'\n' {
            match data[p] {
                b'&' => {
                    mask = data.get(p + 1..p + 1 + vlen).map(<[u8]>::to_vec);
                    p += 1 + vlen;
                }
                b'~' => {
                    p += 1;
                    let _ = num(&mut p); // tamaño de palabra: solo importa en máquinas big endian
                }
                b'+' => {
                    p += 1;
                    range = num(&mut p).unwrap_or(0);
                }
                _ => p += 1,
            }
        }
        pos = p + 1;
        if cur.is_some() {
            collapse(&mut stack, &mut done, indent);
            stack.push((indent, MagicRule { start, value, mask, range, children: Vec::new() }));
        }
    }
    flush(&mut cur, &mut stack, &mut done, out);
}

/// `fnmatch` mínimo: `*`, `?`, `[abc]`, `[a-z]`, `[!x]`.
fn fnmatch(p: &[char], s: &[char]) -> bool {
    match p.split_first() {
        None => s.is_empty(),
        Some(('*', rest)) => (0..=s.len()).any(|i| fnmatch(rest, &s[i..])),
        Some(('?', rest)) => !s.is_empty() && fnmatch(rest, &s[1..]),
        Some(('[', _)) => {
            let Some(c) = s.first() else { return false };
            let Some(close) = p.iter().skip(2).position(|&x| x == ']').map(|i| i + 2) else {
                return p[0] == *c && fnmatch(&p[1..], &s[1..]);
            };
            let mut set = &p[1..close];
            let neg = matches!(set.first(), Some('!' | '^'));
            if neg {
                set = &set[1..];
            }
            let mut found = false;
            let mut i = 0;
            while i < set.len() {
                if i + 2 < set.len() && set[i + 1] == '-' {
                    found |= (set[i]..=set[i + 2]).contains(c);
                    i += 3;
                } else {
                    found |= set[i] == *c;
                    i += 1;
                }
            }
            found != neg && fnmatch(&p[close + 1..], &s[1..])
        }
        Some((c, rest)) => s.first() == Some(c) && fnmatch(rest, &s[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    #[test]
    fn fnmatch_basico() {
        assert!(fnmatch(&c("README*"), &c("README.md")));
        assert!(fnmatch(&c("*.[1-9]"), &c("ls.1")));
        assert!(!fnmatch(&c("*.[1-9]"), &c("ls.a")));
        assert!(fnmatch(&c("a?c"), &c("abc")));
        assert!(fnmatch(&c("[!a]x"), &c("bx")));
        assert!(!fnmatch(&c("[!a]x"), &c("ax")));
    }

    #[test]
    fn globs_y_pesos_sinteticos() {
        let mut db = MimeDb::default();
        for (w, m, p, cs) in [
            (50, "application/gzip", "*.gz", false),
            (50, "application/x-compressed-tar", "*.tar.gz", false),
            (50, "text/x-makefile", "Makefile", true),
            (50, "text/x-readme", "README*", false),
            (10, "text/x-bajo", "*.txt", false),
            (50, "text/plain", "*.txt", false),
        ] {
            db.seq += 1;
            let seq = db.seq;
            db.add_glob(GlobEntry {
                weight: w,
                mime: m.into(),
                pattern: p.into(),
                cs,
                seq,
                chars: p.chars().collect(),
                chars_lower: p.to_lowercase().chars().collect(),
            });
        }
        assert_eq!(db.mime_for_name("a.tar.GZ").as_deref(), Some("application/x-compressed-tar"));
        assert_eq!(db.mime_for_name("a.gz").as_deref(), Some("application/gzip"));
        assert_eq!(db.mime_for_name("Makefile").as_deref(), Some("text/x-makefile"));
        assert_eq!(db.mime_for_name("makefile"), None, "cs distingue mayúsculas");
        assert_eq!(db.mime_for_name("readme.md").as_deref(), Some("text/x-readme"));
        assert_eq!(db.mime_for_name("n.txt").as_deref(), Some("text/plain"));
        assert_eq!(db.mime_for_name("sin_extension"), None);
    }

    #[test]
    fn magic_sintetico_con_hijos_y_mascara() {
        let mut raw = b"MIME-Magic\0\n[50:application/x-prueba]\n".to_vec();
        raw.extend_from_slice(b">0=\x00\x02AB\n1>2=\x00\x01C&\xdf\n");
        raw.extend_from_slice(b"[60:image/x-otro]\n>4=\x00\x02ZZ+3\n");
        let mut out = Vec::new();
        parse_magic(&raw, &mut out);
        assert_eq!(out.len(), 2);
        let db = MimeDb { magic: out, ..Default::default() };
        assert_eq!(db.magic_lookup(b"ABc", None).map(|m| m.1), Some("application/x-prueba"));
        assert_eq!(db.magic_lookup(b"ABx", None), None, "el hijo debe cumplirse");
        assert_eq!(db.magic_lookup(b"....xZZ", None).map(|m| m.1), Some("image/x-otro"), "rango");
        assert_eq!(db.magic_lookup(b"....xxxxZZ", None), None);
    }

    #[test]
    fn varios_globs_desempata_por_subclase_como_glib() {
        let mut db = MimeDb::default();
        for (m, seq) in [("application/vnd.ms-publisher", 1), ("text/x-ssh-public-key", 2)] {
            db.add_glob(GlobEntry {
                weight: 50,
                mime: m.into(),
                pattern: "*.pub".into(),
                cs: false,
                seq,
                chars: Vec::new(),
                chars_lower: Vec::new(),
            });
        }
        db.parents.insert("text/x-ssh-public-key".into(), vec!["text/plain".into()]);
        // Texto sin magic: lo olfateado es text/plain y gana el candidato que desciende de él.
        assert_eq!(db.decide("k.pub", Some(b"ssh-nuevo AAAA user@host\n")).as_deref(), Some("text/x-ssh-public-key"));
        // Binario sin magic: el primer candidato.
        assert_eq!(db.decide("k.pub", Some(&[0, 1, 2, 0xff])).as_deref(), Some("application/vnd.ms-publisher"));
    }

    #[test]
    fn texto_o_binario() {
        assert!(looks_like_text("hola, ñandú\n".as_bytes()));
        assert!(!looks_like_text(&[0x89, 0, 1, 2]));
    }
}
