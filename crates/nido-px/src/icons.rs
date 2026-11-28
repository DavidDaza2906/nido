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
            Kind::Fixed => self.size * s == px,
            Kind::Scalable => self.min * s <= px && px <= self.max * s,
            Kind::Threshold => {
                (self.size.saturating_sub(self.threshold)) * s <= px && px <= (self.size + self.threshold) * s
            }
        }
    }

    /// DirectorySizeDistance de la especificación, en píxeles físicos.
    fn distance(&self, px: u32) -> u32 {
        let s = self.scale.max(1);
        let (lo, hi) = match self.kind {
            Kind::Fixed => (self.size * s, self.size * s),
            Kind::Scalable => (self.min * s, self.max * s),
            Kind::Threshold => ((self.size.saturating_sub(self.threshold)) * s, (self.size + self.threshold) * s),
        };
        lo.saturating_sub(px).max(px.saturating_sub(hi))
    }
}

#[derive(Debug)]
struct Theme {
    /// Carpetas `<base>/<nombre>` que existen.
    roots: Vec<PathBuf>,
    inherits: Vec<String>,
    dirs: Vec<SubDir>,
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

/// El estado detrás de [`crate::Icons`].
pub(crate) struct IconsInner {
    theme: String,
    search: Vec<PathBuf>,
    themes: HashMap<String, Option<Arc<Theme>>>,
    chain: Option<Vec<Arc<Theme>>>,
    cache: HashMap<(Box<str>, u32), (Option<SharedImage>, u64)>,
    tick: u64,
    limit: usize,
}

const EXTS: &[&str] = if cfg!(feature = "svg") { &["png", "svg"] } else { &["png"] };

impl IconsInner {
    pub fn new(theme: &str, search: Vec<PathBuf>) -> Self {
        let theme = if theme.trim().is_empty() { detect_theme() } else { theme.trim().to_string() };
        IconsInner {
            theme,
            search,
            themes: HashMap::new(),
            chain: None,
            cache: HashMap::new(),
            tick: 0,
            limit: DEFAULT_LIMIT,
        }
    }

    pub fn theme_name(&self) -> &str {
        &self.theme
    }

    fn load_theme(&mut self, name: &str) -> Option<Arc<Theme>> {
        if let Some(t) = self.themes.get(name) {
            return t.clone();
        }
        let mut roots = Vec::new();
        let mut parsed = None;
        for base in &self.search {
            let root = base.join(name);
            if !root.is_dir() {
                continue;
            }
            if parsed.is_none()
                && let Ok(text) = std::fs::read_to_string(root.join("index.theme"))
            {
                parsed = Some(parse_index(&text));
            }
            roots.push(root);
        }
        let t = parsed.map(|(inherits, dirs)| Arc::new(Theme { roots, inherits, dirs }));
        self.themes.insert(name.to_string(), t.clone());
        t
    }

    /// El tema pedido, sus padres (en anchura, sin repetir) y `hicolor` al final.
    fn chain(&mut self) -> Vec<Arc<Theme>> {
        if let Some(c) = &self.chain {
            return c.clone();
        }
        let mut out = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let mut queue = vec![self.theme.clone()];
        while !queue.is_empty() {
            let name = queue.remove(0);
            if seen.contains(&name) || name == "hicolor" {
                continue;
            }
            seen.push(name.clone());
            if let Some(t) = self.load_theme(&name) {
                queue.extend(t.inherits.iter().cloned());
                out.push(t);
            }
        }
        if let Some(t) = self.load_theme("hicolor") {
            out.push(t);
        }
        self.chain = Some(out.clone());
        out
    }

    /// Busca `name` en un tema: primero coincidencia exacta de tamaño, si no la más cercana.
    fn lookup_in(theme: &Theme, name: &str, px: u32) -> Option<PathBuf> {
        let want_symbolic = name.ends_with("-symbolic");
        let mut best: Option<(u32, PathBuf)> = None;
        for d in &theme.dirs {
            if d.symbolic && !want_symbolic {
                continue;
            }
            let exact = d.matches(px);
            let dist = d.distance(px);
            if !exact && best.as_ref().is_some_and(|b| b.0 <= dist) {
                continue;
            }
            for root in &theme.roots {
                for ext in EXTS {
                    let p = root.join(&d.path).join(format!("{name}.{ext}"));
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
            for t in &chain {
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

    fn cached(&mut self, key: &str, px: u32, names: impl FnOnce() -> Vec<String>) -> Option<SharedImage> {
        self.tick += 1;
        let tick = self.tick;
        if let Some(e) = self.cache.get_mut(&(Box::from(key), px)) {
            e.1 = tick;
            return e.0.clone();
        }
        let names = names();
        let img = self.find(&names, px).and_then(|p| load(&p, px));
        if self.cache.len() >= self.limit {
            let mut ticks: Vec<u64> = self.cache.values().map(|e| e.1).collect();
            ticks.sort_unstable();
            let cut = ticks[(self.limit / 8).min(ticks.len() - 1)];
            self.cache.retain(|_, e| e.1 > cut);
        }
        self.cache.insert((Box::from(key), px), (img.clone(), tick));
        img
    }

    pub fn get(&mut self, name: &str, px: u32) -> Option<SharedImage> {
        if name.is_empty() || px == 0 {
            return None;
        }
        // Una ruta absoluta (las de algunos `.desktop`) se carga tal cual.
        if name.starts_with('/') {
            let n = name.to_string();
            return self.cached(name, px, || vec![n]).or_else(|| load(Path::new(name), px));
        }
        self.cached(name, px, || fallback_names(name))
    }

    pub fn for_mime(&mut self, mime: &str, px: u32) -> Option<SharedImage> {
        if mime.is_empty() || px == 0 {
            return None;
        }
        let key = format!("mime:{mime}");
        self.cached(&key, px, || mime_names(mime))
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
    fn ini() {
        let t = "[Settings]\ngtk-icon-theme-name=Papirus-Dark\n[Otro]\nx=1\n";
        assert_eq!(ini_value(t, "Settings", "gtk-icon-theme-name").as_deref(), Some("Papirus-Dark"));
        assert_eq!(ini_value(t, "Otro", "gtk-icon-theme-name"), None);
    }
}
