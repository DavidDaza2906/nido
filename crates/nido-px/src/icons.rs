//! Búsqueda de iconos según la especificación freedesktop (Icon Theme Specification 0.13):
//! `index.theme`, `Inherits`, `hicolor` al final, tamaños `Fixed`/`Scalable`/`Threshold` y
//! escala (`Scale=2`, `ScaledDirectories`).
//!
//! Solo lectura del sistema: nunca escribe nada.

use nido_core::image::{Rgba, SharedImage};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Entradas en caché de iconos ya cargados, por defecto.
const DEFAULT_LIMIT: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Fixed,
    Scalable,
    Threshold,
}

#[derive(Clone, Debug)]
struct SubDir {
    path: String,
    size: u32,
    scale: u32,
    min: u32,
    max: u32,
    threshold: u32,
    kind: Kind,
    symbolic: bool,
}

impl SubDir {
    /// DirectoryMatchesSize de la especificación, en píxeles físicos (tamaño × escala).
    fn matches(&self, px: u32) -> bool {
        let s = self.scale.max(1);
        match self.kind {
            Kind::Fixed => self.size.saturating_mul(s) == px,
            Kind::Scalable => self.min.saturating_mul(s) <= px && px <= self.max.saturating_mul(s),
            Kind::Threshold => {
                self.size.saturating_sub(self.threshold).saturating_mul(s) <= px
                    && px <= self.size.saturating_add(self.threshold).saturating_mul(s)
            }
        }
    }

    /// DirectorySizeDistance de la especificación, en píxeles físicos.
    fn distance(&self, px: u32) -> u32 {
        let s = self.scale.max(1);
        let (lo, hi) = match self.kind {
            Kind::Fixed => (self.size.saturating_mul(s), self.size.saturating_mul(s)),
            Kind::Scalable => (self.min.saturating_mul(s), self.max.saturating_mul(s)),
            Kind::Threshold => (
                self.size.saturating_sub(self.threshold).saturating_mul(s),
                self.size.saturating_add(self.threshold).saturating_mul(s),
            ),
        };
        lo.saturating_sub(px).max(px.saturating_sub(hi))
    }
}

#[derive(Debug)]
struct Theme {
    /// Carpetas `<base>/<nombre>` que existen.
    roots: Vec<Root>,
    inherits: Vec<String>,
    dirs: Vec<SubDir>,
}

#[derive(Debug)]
struct Root {
    path: PathBuf,
    /// El `icon-theme.cache` de GTK, si existe y está al día.
    cache: Option<GtkCache>,
    /// Sin caché de GTK (o viejo): qué hay en cada carpeta, leído una vez con `read_dir` (en
    /// el hilo que arma la cadena). Sin esto, cada nombre que falta costaba un `stat` por
    /// carpeta y extensión: con `~/.local/share/icons/hicolor` y su caché viejo, 1300 por
    /// nombre.
    index: Option<DirIndex>,
}

/// Nombre de icono → `(carpeta del tema, flags como los del caché de GTK)`.
#[derive(Debug, Default)]
struct DirIndex(HashMap<Box<str>, Vec<(u16, u16)>>);

/// Un índice más grande que esto (un tema enorme sin caché) no se guarda: se busca a mano.
const INDEX_MAX: usize = 100_000;

impl DirIndex {
    /// Lee las carpetas de `dirs` que existan bajo `root`. `None` si es demasiado grande.
    fn build(root: &Path, dirs: &[SubDir]) -> Option<DirIndex> {
        let mut map: HashMap<Box<str>, Vec<(u16, u16)>> = HashMap::new();
        let mut n = 0usize;
        for (i, d) in dirs.iter().enumerate().take(u16::MAX as usize) {
            let Ok(rd) = std::fs::read_dir(root.join(&d.path)) else { continue };
            for e in rd.flatten() {
                let name = e.file_name();
                let Some(name) = name.to_str() else { continue };
                let Some((stem, ext)) = name.rsplit_once('.') else { continue };
                let flag = match ext {
                    "png" => GTK_PNG,
                    "svg" => GTK_SVG,
                    _ => continue,
                };
                let v = map.entry(stem.into()).or_default();
                match v.iter_mut().find(|(dir, _)| *dir == i as u16) {
                    Some(x) => x.1 |= flag,
                    None => v.push((i as u16, flag)),
                }
                n += 1;
                if n > INDEX_MAX {
                    return None;
                }
            }
        }
        Some(DirIndex(map))
    }

    fn lookup<'a>(&self, name: &str, dirs: &'a [SubDir]) -> Vec<(&'a str, u16)> {
        self.0
            .get(name)
            .map(|v| v.iter().filter_map(|&(i, f)| dirs.get(i as usize).map(|d| (d.path.as_str(), f))).collect())
            .unwrap_or_default()
    }
}

/// Lector del `icon-theme.cache` de GTK (lo genera `gtk-update-icon-cache`; Papirus, breeze y
/// hicolor lo traen). Responde "¿en qué carpetas está este icono?" con unas pocas lecturas
/// puntuales del archivo en vez de cientos de `stat`. No lo carga entero en memoria.
///
/// Formato (todo big-endian): cabecera `u16 mayor, u16 menor, u32 hash, u32 carpetas`;
/// carpetas `u32 n, u32 desplazamiento[n]` (cadenas C); hash `u32 cubetas, u32 icono[cubetas]`;
/// icono `u32 siguiente, u32 nombre, u32 imágenes`; imágenes `u32 n, (u16 carpeta, u16 flags,
/// u32 datos)[n]`. Flags: 1 XPM, 2 SVG, 4 PNG.
#[derive(Debug)]
struct GtkCache {
    file: std::fs::File,
    dirs: Vec<String>,
    hash: u32,
    buckets: u32,
}

const GTK_SVG: u16 = 2;
const GTK_PNG: u16 = 4;

impl GtkCache {
    /// Abre el caché si es más nuevo que la carpeta del tema (si no, GTK también lo ignora).
    fn open(root: &Path) -> Option<GtkCache> {
        let path = root.join("icon-theme.cache");
        let file = std::fs::File::open(&path).ok()?;
        let cm = file.metadata().ok()?.modified().ok()?;
        let dm = std::fs::metadata(root).ok()?.modified().ok()?;
        if cm < dm {
            log::debug!("nido-px: {} está viejo; se ignora", path.display());
            return None;
        }
        let mut c = GtkCache { file, dirs: Vec::new(), hash: 0, buckets: 0 };
        if c.u16_at(0)? != 1 {
            return None;
        }
        c.hash = c.u32_at(4)?;
        let dir_list = c.u32_at(8)? as u64;
        c.buckets = c.u32_at(c.hash as u64)?;
        let n = c.u32_at(dir_list)?.min(1 << 16) as u64;
        for i in 0..n {
            let off = c.u32_at(dir_list + 4 + 4 * i)?;
            c.dirs.push(c.str_at(off as u64)?);
        }
        (c.buckets > 0).then_some(c)
    }

    fn read(&self, off: u64, buf: &mut [u8]) -> Option<()> {
        use std::os::unix::fs::FileExt;
        self.file.read_exact_at(buf, off).ok()
    }

    fn u16_at(&self, off: u64) -> Option<u16> {
        let mut b = [0; 2];
        self.read(off, &mut b)?;
        Some(u16::from_be_bytes(b))
    }

    fn u32_at(&self, off: u64) -> Option<u32> {
        let mut b = [0; 4];
        self.read(off, &mut b)?;
        Some(u32::from_be_bytes(b))
    }

    fn str_at(&self, off: u64) -> Option<String> {
        use std::os::unix::fs::FileExt;
        let mut out = Vec::new();
        let mut buf = [0u8; 128];
        let mut pos = off;
        loop {
            let n = self.file.read_at(&mut buf, pos).ok()?;
            if n == 0 {
                return None;
            }
            if let Some(z) = buf[..n].iter().position(|b| *b == 0) {
                out.extend_from_slice(&buf[..z]);
                return String::from_utf8(out).ok();
            }
            out.extend_from_slice(&buf[..n]);
            pos += n as u64;
            if out.len() > 4096 {
                return None;
            }
        }
    }

    /// El hash de GTK (`icon_name_hash`): con `signed char`.
    fn hash_name(name: &str) -> u32 {
        let mut it = name.bytes().map(|b| b as i8 as i32 as u32);
        let Some(mut h) = it.next() else { return 0 };
        for c in it {
            h = (h << 5).wrapping_sub(h).wrapping_add(c);
        }
        h
    }

    /// `Some(lista de (carpeta, flags))` si el caché responde (vacía = no está); `None` si
    /// no se pudo leer (entonces se busca a mano).
    fn lookup(&self, name: &str) -> Option<Vec<(&str, u16)>> {
        let bucket = Self::hash_name(name) % self.buckets;
        // Desplazamientos en u64: un caché corrupto no puede desbordar la suma.
        let mut off = self.u32_at(self.hash as u64 + 4 + 4 * bucket as u64)?;
        let mut guard = 0;
        while off != u32::MAX && guard < 10_000 {
            guard += 1;
            let o = off as u64;
            let next = self.u32_at(o)?;
            let name_off = self.u32_at(o + 4)?;
            if self.str_at(name_off as u64)? == name {
                let list = self.u32_at(o + 8)? as u64;
                let n = self.u32_at(list)?.min(4096) as u64;
                let mut out = Vec::with_capacity(n as usize);
                for i in 0..n {
                    let dir = self.u16_at(list + 4 + 8 * i)? as usize;
                    let flags = self.u16_at(list + 6 + 8 * i)?;
                    if let Some(d) = self.dirs.get(dir) {
                        out.push((d.as_str(), flags));
                    }
                }
                return Some(out);
            }
            off = next;
        }
        Some(Vec::new())
    }
}

/// Lee un `index.theme`. Tolerante: lo que no entiende lo ignora.
fn parse_index(text: &str) -> (Vec<String>, Vec<SubDir>) {
    let mut sections: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut cur = String::new();
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if let Some(name) = l.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            cur = name.to_string();
            continue;
        }
        if let Some((k, v)) = l.split_once('=') {
            sections.entry(cur.clone()).or_default().insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    let head = sections.get("Icon Theme");
    let list = |k: &str| -> Vec<String> {
        head.and_then(|h| h.get(k))
            .map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default()
    };
    let inherits = list("Inherits");
    let mut names = list("Directories");
    names.extend(list("ScaledDirectories"));
    let mut dirs = Vec::new();
    for n in names {
        let Some(sec) = sections.get(&n) else { continue };
        let num = |k: &str| sec.get(k).and_then(|v| v.parse::<u32>().ok());
        let Some(size) = num("Size") else { continue };
        let kind = match sec.get("Type").map(String::as_str) {
            Some("Fixed") => Kind::Fixed,
            Some("Scalable") => Kind::Scalable,
            _ => Kind::Threshold,
        };
        let symbolic = n.contains("symbolic");
        dirs.push(SubDir {
            size,
            scale: num("Scale").unwrap_or(1).max(1),
            min: num("MinSize").unwrap_or(size),
            max: num("MaxSize").unwrap_or(size),
            threshold: num("Threshold").unwrap_or(2),
            kind,
            symbolic,
            path: n,
        });
    }
    (inherits, dirs)
}

/// Lee `clave=valor` de un `.ini` simple, en la sección `section`.
fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines() {
        let l = line.trim();
        if let Some(name) = l.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            inside = name == section;
            continue;
        }
        if inside
            && let Some((k, v)) = l.split_once('=')
            && k.trim() == key
        {
            let v = v.trim().trim_matches('"');
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// El tema de iconos del usuario: GTK (`settings.ini`), si no KDE (`kdeglobals`), si no
/// `hicolor`. Solo lee archivos.
pub(crate) fn detect_theme() -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let cfg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.as_ref().map(|h| h.join(".config")));
    if let Some(cfg) = cfg {
        for f in ["gtk-4.0/settings.ini", "gtk-3.0/settings.ini"] {
            if let Ok(t) = std::fs::read_to_string(cfg.join(f))
                && let Some(v) = ini_value(&t, "Settings", "gtk-icon-theme-name")
            {
                return v;
            }
        }
        if let Ok(t) = std::fs::read_to_string(cfg.join("kdeglobals"))
            && let Some(v) = ini_value(&t, "Icons", "Theme")
        {
            return v;
        }
    }
    "hicolor".to_string()
}

/// Las carpetas base de iconos, en el orden de la especificación.
pub(crate) fn default_search_paths() -> Vec<PathBuf> {
    let mut v = Vec::new();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(h) = &home {
        v.push(h.join(".icons"));
    }
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.as_ref().map(|h| h.join(".local/share")));
    if let Some(d) = data_home {
        v.push(d.join("icons"));
    }
    let dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|s| !s.is_empty());
    for d in dirs.as_deref().unwrap_or("/usr/local/share:/usr/share").split(':') {
        let p = PathBuf::from(d);
        if p.is_absolute() {
            v.push(p.join("icons"));
        }
    }
    v.push(PathBuf::from("/usr/share/pixmaps"));
    v
}

/// Lee un tema (`index.theme` y el caché de GTK de cada carpeta base). `None` si no existe.
fn load_theme(name: &str, search: &[PathBuf]) -> Option<Arc<Theme>> {
    let mut roots = Vec::new();
    let mut parsed = None;
    for base in search {
        let root = base.join(name);
        if !root.is_dir() {
            continue;
        }
        if parsed.is_none()
            && let Ok(text) = std::fs::read_to_string(root.join("index.theme"))
        {
            parsed = Some(parse_index(&text));
        }
        let cache = GtkCache::open(&root);
        roots.push(Root { path: root, cache, index: None });
    }
    let (inherits, dirs) = parsed?;
    for r in &mut roots {
        if r.cache.is_none() {
            r.index = DirIndex::build(&r.path, &dirs);
        }
    }
    Some(Arc::new(Theme { roots, inherits, dirs }))
}

/// El tema pedido, sus padres (en anchura, sin repetir) y `hicolor` al final.
fn build_chain(theme: &str, search: &[PathBuf]) -> Vec<Arc<Theme>> {
    let mut out = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut queue = std::collections::VecDeque::from([theme.to_string()]);
    while let Some(name) = queue.pop_front() {
        if seen.contains(&name) || name == "hicolor" {
            continue;
        }
        if let Some(t) = load_theme(&name, search) {
            queue.extend(t.inherits.iter().cloned());
            out.push(t);
        }
        seen.push(name);
    }
    if let Some(t) = load_theme("hicolor", search) {
        out.push(t);
    }
    out
}

/// El estado detrás de [`crate::Icons`].
pub(crate) struct IconsInner {
    theme: String,
    search: Vec<PathBuf>,
    chain: Option<Arc<[Arc<Theme>]>>,
    /// La cadena de temas que se está leyendo en otro hilo desde [`IconsInner::new`] (unos ms
    /// de `index.theme` y cachés de GTK que así no frenan el primer cuadro).
    pending: Option<std::thread::JoinHandle<Vec<Arc<Theme>>>>,
    cache: HashMap<(Box<str>, u32), (Option<SharedImage>, u64)>,
    tick: u64,
    limit: usize,
    /// Color con que se tiñen las carpetas (el del tema), o `None` para dejarlas como vienen.
    folder_tint: Option<[u8; 3]>,
    /// Usar los iconos de interfaz incluidos (Lucide) en [`get_mono`](Self::get_mono).
    builtin: bool,
}

/// Si la clave de la caché es un icono de carpeta (`folder`, `folder-download`, el MIME).
fn is_folder_key(k: &str) -> bool {
    k == "mime:inode/directory" || k.starts_with("folder")
}

fn rgb_to_hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let l = (mx + mn) / 2.0;
    if mx - mn < 1e-6 {
        return (0.0, 0.0, l);
    }
    let d = mx - mn;
    let s = if l > 0.5 { d / (2.0 - mx - mn) } else { d / (mx + mn) };
    let h = if mx == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if mx == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h / 6.0, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    if s <= 0.0 {
        return (l, l, l);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let f = |mut t: f32| {
        t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (f(h + 1.0 / 3.0), f(h), f(h - 1.0 / 3.0))
}

/// Tiñe un icono de carpeta con `tint`: las partes de color toman el tono del tema y se corren
/// en saturación y luz lo mismo que su color medio (las sombras y brillos se conservan); lo
/// gris o blanco (los símbolos de Descargas, Música…) queda igual.
/// Pinta de `rgb` un icono gris conservando su alfa. `None` si tiene color propio.
pub(crate) fn mono(img: &nido_core::image::Rgba, rgb: [u8; 3]) -> Option<nido_core::image::Rgba> {
    let colored = img.data.chunks_exact(4).any(|p| {
        let (_, s, _) = rgb_to_hsl(p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0);
        p[3] > 64 && s > 0.2
    });
    if colored {
        return None;
    }
    let mut data = img.data.clone();
    for p in data.chunks_exact_mut(4) {
        p[..3].copy_from_slice(&rgb);
    }
    nido_core::image::Rgba::new(img.width, img.height, data)
}

pub(crate) fn tint(img: &nido_core::image::Rgba, tint: [u8; 3]) -> Option<nido_core::image::Rgba> {
    let (th, ts, tl) = rgb_to_hsl(tint[0] as f32 / 255.0, tint[1] as f32 / 255.0, tint[2] as f32 / 255.0);
    let (mut ss, mut sl, mut n) = (0.0f32, 0.0f32, 0.0f32);
    for p in img.data.chunks_exact(4) {
        let a = p[3] as f32 / 255.0;
        let (_, s, l) = rgb_to_hsl(p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0);
        if s > 0.25 && a > 0.5 {
            ss += s * a;
            sl += l * a;
            n += a;
        }
    }
    if n < 1.0 {
        return None;
    }
    let (rs, rl) = (ss / n, sl / n);
    let mut data = img.data.clone();
    for p in data.chunks_exact_mut(4) {
        let (_, s, l) = rgb_to_hsl(p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0);
        if s <= 0.2 {
            continue;
        }
        let ns = (s * ts / rs.max(0.01)).clamp(0.0, 1.0);
        let nl = (l + tl - rl).clamp(0.0, 1.0);
        let (r, g, b) = hsl_to_rgb(th, ns, nl);
        p[0] = (r * 255.0).round() as u8;
        p[1] = (g * 255.0).round() as u8;
        p[2] = (b * 255.0).round() as u8;
    }
    nido_core::image::Rgba::new(img.width, img.height, data)
}

const EXTS: &[&str] = if cfg!(feature = "svg") { &["png", "svg"] } else { &["png"] };

impl IconsInner {
    /// No bloquea: la cadena de temas se empieza a leer en un hilo aparte y se recoge en el
    /// primer pedido (si el hilo no se pudo crear, se lee ahí mismo).
    pub fn new(theme: &str, search: Vec<PathBuf>) -> Self {
        let theme = if theme.trim().is_empty() { detect_theme() } else { theme.trim().to_string() };
        let (t, s) = (theme.clone(), search.clone());
        let pending = std::thread::Builder::new()
            .name("nido-iconos".into())
            .spawn(move || build_chain(&t, &s))
            .map_err(|e| log::debug!("nido-px: sin hilo para el tema de iconos: {e}"))
            .ok();
        IconsInner {
            theme,
            search,
            chain: None,
            pending,
            cache: HashMap::new(),
            tick: 0,
            limit: DEFAULT_LIMIT,
            folder_tint: None,
            builtin: true,
        }
    }

    pub fn theme_name(&self) -> &str {
        &self.theme
    }

    /// Cambia el color de las carpetas: suelta de la caché las ya teñidas.
    pub fn set_builtin(&mut self, on: bool) {
        if self.builtin != on {
            self.builtin = on;
            self.cache.retain(|(k, _), _| !k.contains('#') && !k.starts_with("lucide:"));
        }
    }

    pub fn set_folder_tint(&mut self, c: Option<[u8; 3]>) {
        if self.folder_tint != c {
            self.folder_tint = c;
            self.cache.retain(|(k, _), _| !is_folder_key(k));
        }
    }

    /// La cadena de temas (la del hilo, o leída ahora si el hilo no está o falló).
    fn chain(&mut self) -> Arc<[Arc<Theme>]> {
        if let Some(c) = &self.chain {
            return c.clone();
        }
        let built = self.pending.take().and_then(|h| h.join().ok());
        let c: Arc<[Arc<Theme>]> = built.unwrap_or_else(|| build_chain(&self.theme, &self.search)).into();
        self.chain = Some(c.clone());
        c
    }

    /// Busca `name` en un tema: primero coincidencia exacta de tamaño, si no la más cercana.
    fn lookup_in(theme: &Theme, name: &str, px: u32) -> Option<PathBuf> {
        let want_symbolic = name.ends_with("-symbolic");
        let mut best: Option<(u32, PathBuf)> = None;
        for root in &theme.roots {
            // Con caché de GTK: solo las carpetas donde el icono está, sin `stat` a ciegas.
            let listed = match (&root.cache, &root.index) {
                (Some(c), _) => c.lookup(name),
                (None, Some(i)) => Some(i.lookup(name, &theme.dirs)),
                (None, None) => None,
            };
            if listed.as_ref().is_some_and(|l| l.is_empty()) {
                continue;
            }
            for d in &theme.dirs {
                if d.symbolic && !want_symbolic {
                    continue;
                }
                let exact = d.matches(px);
                let dist = d.distance(px);
                if !exact && best.as_ref().is_some_and(|b| b.0 <= dist) {
                    continue;
                }
                let exts: &[&str] = match &listed {
                    Some(l) => match l.iter().find(|(dir, _)| *dir == d.path) {
                        Some((_, f)) if f & GTK_PNG != 0 => &["png"],
                        Some((_, f)) if f & GTK_SVG != 0 && cfg!(feature = "svg") => &["svg"],
                        _ => continue,
                    },
                    None => EXTS,
                };
                for ext in exts {
                    let p = root.path.join(&d.path).join(format!("{name}.{ext}"));
                    if p.is_file() {
                        if exact {
                            return Some(p);
                        }
                        if best.as_ref().is_none_or(|b| dist < b.0) {
                            best = Some((dist, p));
                        }
                    }
                }
            }
        }
        best.map(|b| b.1)
    }

    /// Camino del archivo para el primer nombre que exista en la cadena de temas.
    fn find(&mut self, names: &[String], px: u32) -> Option<PathBuf> {
        let chain = self.chain();
        for n in names {
            for t in chain.iter() {
                if let Some(p) = Self::lookup_in(t, n, px) {
                    return Some(p);
                }
            }
            // Sin tema: `<base>/<nombre>.<ext>` (p. ej. /usr/share/pixmaps).
            for base in &self.search {
                for ext in EXTS {
                    let p = base.join(format!("{n}.{ext}"));
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
        None
    }

    fn cached(
        &mut self,
        key: &str,
        px: u32,
        fetch: impl FnOnce(&mut Self) -> Option<SharedImage>,
    ) -> Option<SharedImage> {
        self.tick += 1;
        let tick = self.tick;
        if let Some(e) = self.cache.get_mut(&(Box::from(key), px)) {
            e.1 = tick;
            return e.0.clone();
        }
        let mut img = fetch(self);
        if let (Some(t), Some(i)) = (self.folder_tint, &img)
            && is_folder_key(key)
            && let Some(x) = tint(i, t)
        {
            img = Some(Arc::new(x));
        }
        if self.cache.len() >= self.limit {
            let mut ticks: Vec<u64> = self.cache.values().map(|e| e.1).collect();
            ticks.sort_unstable();
            let cut = ticks[(self.limit / 8).min(ticks.len() - 1)];
            self.cache.retain(|_, e| e.1 > cut);
        }
        self.cache.insert((Box::from(key), px), (img.clone(), tick));
        img
    }

    /// Como [`get`](Self::get), pero un icono monocromo (todo gris: los de lugares de la
    /// mayoría de los temas) sale pintado de `rgb`. Los de color quedan como vienen.
    pub fn get_mono(&mut self, name: &str, px: u32, rgb: [u8; 3]) -> Option<SharedImage> {
        let base = match crate::builtin::svg(name).filter(|_| self.builtin) {
            Some(svg) => self.cached(&format!("lucide:{name}"), px, |_| load_svg(svg.as_bytes(), px))?,
            None => self.get(name, px)?,
        };
        let key = format!("{name}#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
        self.cached(&key, px, |_| Some(mono(&base, rgb).map_or(base.clone(), Arc::new)))
    }

    pub fn get(&mut self, name: &str, px: u32) -> Option<SharedImage> {
        if name.is_empty() || px == 0 {
            return None;
        }
        // Una ruta absoluta (las de algunos `.desktop`) se carga tal cual.
        // También va a la caché (si no, cada cuadro volvería a leer y decodificar el archivo).
        if name.starts_with('/') {
            return self.cached(name, px, |_| load(Path::new(name), px));
        }
        self.cached(name, px, |s| s.find(&fallback_names(name), px).and_then(|p| load(&p, px)))
    }

    pub fn for_mime(&mut self, mime: &str, px: u32) -> Option<SharedImage> {
        if mime.is_empty() || px == 0 {
            return None;
        }
        let key = format!("mime:{mime}");
        self.cached(&key, px, |s| s.find(&mime_names(mime), px).and_then(|p| load(&p, px)))
    }
}

/// `folder-documents-open` → `folder-documents-open`, `folder-documents`, `folder`.
pub(crate) fn fallback_names(name: &str) -> Vec<String> {
    let mut v = vec![name.to_string()];
    let mut n = name;
    while let Some(i) = n.rfind('-') {
        n = &n[..i];
        if !n.is_empty() {
            v.push(n.to_string());
        }
    }
    v
}

/// `image/png` → `image-png`, `image-x-generic`, y por último genéricos.
pub(crate) fn mime_names(mime: &str) -> Vec<String> {
    let mime = mime.trim().to_ascii_lowercase();
    let mut v = Vec::new();
    if mime == "inode/directory" {
        v.push("folder".to_string());
        return v;
    }
    v.push(mime.replace('/', "-"));
    let media = mime.split('/').next().unwrap_or("");
    let sub = mime.split('/').nth(1).unwrap_or("");
    let generic = match media {
        "image" | "audio" | "video" | "text" | "font" => Some(format!("{media}-x-generic")),
        "application" => {
            if ["zip", "x-tar", "gzip", "x-7z", "x-rar", "x-xz", "zstd", "x-bzip", "x-compressed", "archive"]
                .iter()
                .any(|k| sub.contains(k))
            {
                Some("package-x-generic".to_string())
            } else if sub.contains("executable") || sub.contains("sharedlib") {
                Some("application-x-executable".to_string())
            } else if sub.contains("script") || sub.contains("json") || sub.contains("xml") {
                Some("text-x-script".to_string())
            } else {
                None
            }
        }
        _ => None,
    };
    if let Some(g) = generic {
        v.push(g);
    }
    if media == "text" || media == "application" {
        v.push("text-x-generic".to_string());
    }
    v.push("application-x-generic".to_string());
    v.push("unknown".to_string());
    v
}

/// Carga un PNG (o SVG con la feature `svg`) al tamaño pedido, conservando la proporción.
pub(crate) fn load(path: &Path, px: u32) -> Option<SharedImage> {
    let bytes = std::fs::read(path).ok()?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let r = if ext == "svg" || ext == "svgz" { load_svg(&bytes, px) } else { load_raster(&bytes, px) };
    if r.is_none() {
        log::debug!("nido-px: no se pudo cargar el icono {}", path.display());
    }
    r
}

fn load_raster(bytes: &[u8], px: u32) -> Option<SharedImage> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let img = if w.max(h) != px {
        let k = px as f32 / w.max(h) as f32;
        let (nw, nh) = (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1));
        image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let (w, h) = img.dimensions();
    Rgba::new(w, h, img.into_raw()).map(Arc::new)
}

#[cfg(feature = "svg")]
fn load_svg(bytes: &[u8], px: u32) -> Option<SharedImage> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default()).ok()?;
    let s = tree.size();
    let k = px as f32 / s.width().max(s.height()).max(1.0);
    let (w, h) = (((s.width() * k).round() as u32).max(1), ((s.height() * k).round() as u32).max(1));
    let mut pm = tiny_skia::Pixmap::new(w, h)?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(k, k), &mut pm.as_mut());
    // resvg entrega premultiplicado; `Rgba` es recto.
    let mut data = pm.take();
    for p in data.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Rgba::new(w, h, data).map(Arc::new)
}

#[cfg(not(feature = "svg"))]
fn load_svg(_bytes: &[u8], _px: u32) -> Option<SharedImage> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nombres_alternativos() {
        assert_eq!(fallback_names("folder-documents"), vec!["folder-documents", "folder"]);
        let m = mime_names("image/png");
        assert_eq!(&m[..2], &["image-png".to_string(), "image-x-generic".to_string()]);
        assert_eq!(mime_names("inode/directory"), vec!["folder"]);
        assert!(mime_names("application/zip").contains(&"package-x-generic".to_string()));
    }

    #[test]
    fn indice_y_distancias() {
        let t = "[Icon Theme]\nName=X\nInherits=a, b\nDirectories=16x16/apps,scalable/apps\nScaledDirectories=16x16@2x/apps\n\
                 [16x16/apps]\nSize=16\nType=Fixed\n[scalable/apps]\nSize=64\nMinSize=8\nMaxSize=512\nType=Scalable\n\
                 [16x16@2x/apps]\nSize=16\nScale=2\nType=Fixed\n";
        let (inh, dirs) = parse_index(t);
        assert_eq!(inh, vec!["a", "b"]);
        assert_eq!(dirs.len(), 3);
        assert!(dirs[0].matches(16) && !dirs[0].matches(32));
        assert!(dirs[2].matches(32));
        assert!(dirs[1].matches(100));
        assert_eq!(dirs[0].distance(24), 8);
    }

    #[test]
    fn hash_de_gtk() {
        // Valores calculados con el `icon_name_hash` de GTK (g_str_hash con signed char).
        assert_eq!(GtkCache::hash_name("a"), 97);
        assert_eq!(GtkCache::hash_name("ab"), 97 * 31 + 98);
        assert_eq!(GtkCache::hash_name(""), 0);
        // Un byte alto cuenta como negativo.
        assert_eq!(
            GtkCache::hash_name("é"),
            ((0xC3u8 as i8 as i32 as u32) << 5)
                .wrapping_sub(0xC3u8 as i8 as i32 as u32)
                .wrapping_add(0xA9u8 as i8 as i32 as u32)
        );
    }

    /// Contra un caché real (solo lectura), si está instalado: el hash tiene que coincidir con
    /// el de GTK o no encontraría nada.
    #[test]
    fn cache_de_gtk_real() {
        for theme in ["Papirus", "breeze", "hicolor"] {
            let root = Path::new("/usr/share/icons").join(theme);
            let Some(c) = GtkCache::open(&root) else { continue };
            let name = if theme == "hicolor" { "nonexistent-zzz" } else { "folder" };
            let l = c.lookup(name).expect("lectura del caché");
            if theme != "hicolor" {
                assert!(!l.is_empty(), "{theme}: `folder` debería estar en el caché");
                assert!(l.iter().all(|(_, f)| f & (GTK_PNG | GTK_SVG | 1) != 0));
            } else {
                assert!(l.is_empty());
            }
        }
    }

    /// Un tema sin `icon-theme.cache`: se responde con el índice de carpetas (leído una vez),
    /// con la misma preferencia de tamaño que con el caché.
    #[test]
    fn indice_sin_cache_de_gtk() {
        let base = std::env::temp_dir().join(format!("nido-px-indice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("t");
        for d in ["16x16/places", "48x48/places", "48x48/mimetypes"] {
            std::fs::create_dir_all(root.join(d)).expect("carpeta temporal");
        }
        std::fs::write(
            root.join("index.theme"),
            "[Icon Theme]\nName=T\nDirectories=16x16/places,48x48/places,48x48/mimetypes,64x64/apps\n\
             [16x16/places]\nSize=16\nType=Fixed\n[48x48/places]\nSize=48\nType=Fixed\n\
             [48x48/mimetypes]\nSize=48\nType=Fixed\n[64x64/apps]\nSize=64\nType=Fixed\n",
        )
        .expect("index.theme");
        for f in ["16x16/places/folder.png", "48x48/places/folder.png", "48x48/mimetypes/text-x-generic.png"] {
            std::fs::write(root.join(f), b"").expect("icono");
        }
        std::fs::write(root.join("48x48/places/leeme.txt"), b"").expect("otro archivo");
        let t = load_theme("t", std::slice::from_ref(&base)).expect("tema");
        assert!(t.roots[0].cache.is_none());
        let idx = t.roots[0].index.as_ref().expect("índice");
        assert_eq!(idx.lookup("folder", &t.dirs).len(), 2);
        assert!(idx.lookup("leeme", &t.dirs).is_empty());
        assert_eq!(IconsInner::lookup_in(&t, "folder", 48), Some(root.join("48x48/places/folder.png")));
        assert_eq!(IconsInner::lookup_in(&t, "folder", 16), Some(root.join("16x16/places/folder.png")));
        assert_eq!(IconsInner::lookup_in(&t, "folder", 20), Some(root.join("16x16/places/folder.png")));
        assert_eq!(
            IconsInner::lookup_in(&t, "text-x-generic", 16),
            Some(root.join("48x48/mimetypes/text-x-generic.png"))
        );
        assert_eq!(IconsInner::lookup_in(&t, "no-existe", 48), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn ini() {
        let t = "[Settings]\ngtk-icon-theme-name=Papirus-Dark\n[Otro]\nx=1\n";
        assert_eq!(ini_value(t, "Settings", "gtk-icon-theme-name").as_deref(), Some("Papirus-Dark"));
        assert_eq!(ini_value(t, "Otro", "gtk-icon-theme-name"), None);
    }
}

#[cfg(test)]
mod tinte {
    use super::tint;
    use nido_core::image::Rgba;

    #[test]
    fn la_carpeta_toma_el_tono_y_lo_blanco_queda() {
        // Dos azules (frente y fondo de la carpeta) y un blanco (el símbolo).
        let img = Rgba::new(3, 1, vec![82, 148, 226, 255, 60, 110, 180, 255, 255, 255, 255, 255]).unwrap();
        let t = tint(&img, [220, 80, 120]).unwrap();
        let d = &t.data;
        assert!(d[0] > d[2] && d[0] > d[1], "el frente queda rosado: {:?}", &d[0..3]);
        assert!(d[4] < d[0], "el fondo sigue más oscuro que el frente");
        assert_eq!(&d[8..12], &[255, 255, 255, 255], "el blanco no cambia");
        // Un icono sin color (gris) no se toca.
        assert!(tint(&Rgba::new(1, 1, vec![128, 128, 128, 255]).unwrap(), [220, 80, 120]).is_none());
    }
}
