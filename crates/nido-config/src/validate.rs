//! Lectura, parseo y validación de cada archivo, con número de línea.
//!
//! Política: un archivo con **cualquier** problema se rechaza entero (se queda lo anterior o los
//! defaults). Así lo que se aplica siempre es lo que el usuario escribió, nunca la mitad.

use crate::{ConfigProblem, KeymapLayers};
use nido_core::action::is_builtin;
use nido_core::config::{Config, InputContext, KeymapFile, Layout, MenuItem, Menus};
use nido_core::event::ConfigFile;
use nido_core::ids::ColumnId;
use nido_core::input::{ChordError, KeyChord, MouseChord};
use nido_theme::Theme;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Nombre del archivo en disco.
pub(crate) fn file_name(kind: ConfigFile) -> &'static str {
    match kind {
        ConfigFile::Config => "config.toml",
        ConfigFile::Keymap => "keymap.toml",
        ConfigFile::Menus => "menus.toml",
        ConfigFile::Layout => "layout.toml",
        ConfigFile::Theme => "theme.toml",
        ConfigFile::Plugin => "init.lua",
    }
}

pub(crate) const TOML_FILES: [ConfigFile; 5] =
    [ConfigFile::Config, ConfigFile::Keymap, ConfigFile::Menus, ConfigFile::Layout, ConfigFile::Theme];

/// Un archivo leído, con lo necesario para reportar problemas.
pub(crate) struct Source {
    path: PathBuf,
    kind: ConfigFile,
    text: String,
    counts: RefCell<HashMap<String, usize>>,
}

impl Source {
    /// `Ok(None)` si el archivo no existe (se usan los defaults; no es un problema).
    pub(crate) fn read(dir: &Path, kind: ConfigFile) -> Result<Option<Source>, ConfigProblem> {
        let path = dir.join(file_name(kind));
        let problem = |message: String| ConfigProblem { file: path.clone(), kind, line: None, message };
        match std::fs::read(&path) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(mut text) => {
                    if text.starts_with('\u{feff}') {
                        text.remove(0);
                    }
                    Ok(Some(Source { path, kind, text, counts: RefCell::new(HashMap::new()) }))
                }
                Err(_) => Err(problem("el archivo no es UTF-8 válido".into())),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(problem(format!("no se pudo leer: {e}"))),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_text(kind: ConfigFile, text: &str) -> Source {
        Source { path: PathBuf::from(file_name(kind)), kind, text: text.into(), counts: RefCell::new(HashMap::new()) }
    }

    fn problem(&self, line: Option<u32>, message: impl Into<String>) -> ConfigProblem {
        ConfigProblem { file: self.path.clone(), kind: self.kind, line, message: message.into() }
    }

    /// Línea (desde 1) de un byte del texto.
    fn line_of(&self, offset: usize) -> u32 {
        let end = offset.min(self.text.len());
        self.text.as_bytes()[..end].iter().filter(|&&b| b == b'\n').count() as u32 + 1
    }

    fn parse<T: serde::de::DeserializeOwned>(&self) -> Result<T, ConfigProblem> {
        nido_core::config::parse_toml(&self.text).map_err(|e| {
            let line = e.span().map(|s| self.line_of(s.start));
            self.problem(line, e.message().trim())
        })
    }

    /// La línea de la siguiente aparición de `hit`. Si lo mismo se reporta varias veces, cada
    /// llamada avanza a la siguiente (duplicados). Los comentarios no cuentan. Es una
    /// heurística para errores semánticos: los de sintaxis y de tipo traen su línea exacta.
    fn nth(&self, id: String, hit: impl Fn(&str) -> bool) -> Option<u32> {
        let mut counts = self.counts.borrow_mut();
        let n = counts.entry(id).or_insert(0);
        let k = *n;
        *n += 1;
        drop(counts);
        let hits: Vec<u32> = self
            .text
            .lines()
            .enumerate()
            .filter(|(_, l)| !l.trim_start().starts_with('#') && hit(l))
            .map(|(i, _)| i as u32 + 1)
            .collect();
        hits.get(k).or(hits.first()).copied()
    }

    /// Línea donde aparece el texto `needle`.
    fn find(&self, needle: &str) -> Option<u32> {
        self.nth(format!("t:{needle}"), |l| l.contains(needle))
    }

    /// Línea de `clave = …`.
    fn find_key(&self, key: &str) -> Option<u32> {
        self.nth(format!("k:{key}"), |l| {
            l.trim_start().strip_prefix(key).is_some_and(|r| r.trim_start().starts_with('='))
        })
    }
}

fn known_action(id: &str) -> bool {
    is_builtin(id) || id.starts_with("plugin:")
}

pub(crate) fn config(src: &mut Source) -> Result<Config, Vec<ConfigProblem>> {
    let cfg: Config = src.parse().map_err(|p| vec![p])?;
    let mut errs = vec![];
    let g = &cfg.general;
    if g.zoom > 4 {
        errs.push(src.problem(src.find_key("zoom"), format!("zoom debe estar entre 0 y 4 (es {})", g.zoom)));
    }
    if g.terminal.first().is_none_or(|p| p.trim().is_empty()) {
        errs.push(src.problem(src.find_key("terminal"), "terminal necesita al menos el programa"));
    }
    for (name, v) in [("width", g.width), ("height", g.height)] {
        if !(v.is_finite() && v >= 100.0) {
            errs.push(src.problem(src.find_key(name), format!("{name} debe ser un número de al menos 100 (es {v})")));
        }
    }
    if cfg.plugins.call_timeout_ms == 0 {
        errs.push(src.problem(src.find_key("call_timeout_ms"), "call_timeout_ms debe ser mayor que 0"));
    }
    for p in &cfg.places {
        if p.label.trim().is_empty() {
            errs.push(src.problem(src.find_key("label"), "un lugar tiene la etiqueta vacía"));
        }
        if p.path.trim().is_empty() {
            errs.push(src.problem(src.find_key("path"), format!("el lugar \"{}\" tiene la ruta vacía", p.label)));
        }
    }
    if errs.is_empty() { Ok(cfg) } else { Err(errs) }
}

pub(crate) fn theme(src: &mut Source) -> Result<Theme, Vec<ConfigProblem>> {
    let t: Theme = src.parse().map_err(|p| vec![p])?;
    let mut errs = vec![];
    let m = &t.metrics;
    for (name, v) in [
        ("row_height", m.row_height),
        ("sidebar_row_height", m.sidebar_row_height),
        ("list_icon", m.list_icon),
        ("size", t.font.size),
        ("size_small", t.font.size_small),
    ] {
        if !(v.is_finite() && v > 0.0) {
            errs.push(src.problem(src.find_key(name), format!("{name} debe ser mayor que 0")));
        }
    }
    if m.grid_icon.iter().any(|v| !(v.is_finite() && *v > 0.0)) {
        errs.push(src.problem(src.find_key("grid_icon"), "grid_icon debe tener 5 números mayores que 0"));
    }
    if errs.is_empty() { Ok(t) } else { Err(errs) }
}

const BUILTIN_COLUMNS: [&str; 5] = ["name", "size", "mtime", "kind", "perms"];

fn known_column(c: &ColumnId) -> bool {
    BUILTIN_COLUMNS.contains(&c.0.as_str()) || c.0.starts_with("plugin:")
}

pub(crate) fn layout(src: &mut Source) -> Result<Layout, Vec<ConfigProblem>> {
    let l: Layout = src.parse().map_err(|p| vec![p])?;
    let mut errs = vec![];
    for (name, v) in [("sidebar_width", l.sidebar_width), ("preview_width", l.preview_width)] {
        if !(v.is_finite() && v > 0.0) {
            errs.push(src.problem(src.find_key(name), format!("{name} debe ser mayor que 0")));
        }
    }
    if l.list_columns.is_empty() {
        errs.push(src.problem(src.find_key("list_columns"), "list_columns necesita al menos una columna"));
    }
    let mut seen = HashSet::new();
    for c in &l.list_columns {
        let q = format!("\"{}\"", c.id.0);
        // Se consulta siempre, para que cada aparición repetida avance a su propia línea.
        let line = src.find(&q);
        if !known_column(&c.id) {
            let msg = format!(
                "columna desconocida: {} (integradas: {}; o plugin:<plugin>.<columna>)",
                c.id.0,
                BUILTIN_COLUMNS.join(", ")
            );
            errs.push(src.problem(line, msg));
        } else if !seen.insert(c.id.0.clone()) {
            errs.push(src.problem(line, format!("columna repetida: {}", c.id.0)));
        } else if !(c.width.is_finite() && c.width >= 0.0) {
            errs.push(src.problem(line, format!("el ancho de {} no puede ser negativo", c.id.0)));
        }
    }
    for t in &l.toolbar {
        // `ui.title` y `ui.spacer` no son acciones: el título de la carpeta y un hueco.
        if !matches!(t.action.as_str(), "ui.title" | "ui.spacer" | "ui.search" | "ui.view")
            && !known_action(t.action.as_str())
        {
            let q = format!("\"{}\"", t.action);
            errs.push(
                src.problem(src.find(&q), format!("acción desconocida en la barra de herramientas: {}", t.action)),
            );
        }
    }
    if errs.is_empty() { Ok(l) } else { Err(errs) }
}

const SPECIALS: [&str; 3] = ["open_with", "templates", "plugins"];

pub(crate) fn menus(src: &mut Source) -> Result<Menus, Vec<ConfigProblem>> {
    let m: Menus = src.parse().map_err(|p| vec![p])?;
    let mut errs = vec![];
    for (name, list) in [
        ("file", &m.file),
        ("dir", &m.dir),
        ("empty", &m.empty),
        ("sidebar", &m.sidebar),
        ("tab", &m.tab),
        ("trash", &m.trash),
        ("header", &m.header),
    ] {
        check_items(src, name, list, &mut errs);
    }
    if errs.is_empty() { Ok(m) } else { Err(errs) }
}

fn check_items(src: &mut Source, list: &str, items: &[MenuItem], errs: &mut Vec<ConfigProblem>) {
    for it in items {
        // Mejor pista de dónde está la entrada: su acción, su etiqueta o su special.
        let needle = it
            .action
            .as_ref()
            .map(|a| format!("\"{a}\""))
            .or_else(|| it.label.as_ref().map(|l| format!("\"{l}\"")))
            .or_else(|| it.special.as_ref().map(|s| format!("\"{s}\"")));
        let mut bad: Vec<String> = vec![];
        let n = [it.action.is_some(), it.separator, it.submenu.is_some(), it.special.is_some()]
            .iter()
            .filter(|k| **k)
            .count();
        if n == 0 {
            bad.push(format!("una entrada de {list} no tiene action, separator, submenu ni special"));
        } else if n > 1 {
            bad.push(format!(
                "una entrada de {list} mezcla action, separator, submenu o special: solo puede tener uno"
            ));
        }
        if let Some(a) = &it.action
            && !known_action(a.as_str())
        {
            bad.push(format!("acción desconocida en el menú {list}: {a}"));
        }
        if let Some(s) = &it.special
            && !SPECIALS.contains(&s.as_str())
        {
            bad.push(format!("special desconocido: {s} (válidos: {})", SPECIALS.join(", ")));
        }
        if let Some(c) = it.when.as_ref().and_then(|w| w.count.as_deref())
            && !["1", "many", "any"].contains(&c)
        {
            bad.push(format!("when.count debe ser \"1\", \"many\" o \"any\" (es \"{c}\")"));
        }
        if !bad.is_empty() {
            let line = needle.and_then(|n| src.find(&n)).or_else(|| src.find_key(list));
            for msg in bad {
                errs.push(src.problem(line, msg));
            }
        }
        if let Some(sub) = &it.submenu {
            check_items(src, list, sub, errs);
        }
    }
}

fn parse_chord(s: &str) -> Result<String, ChordError> {
    if s.contains("mouse:") {
        MouseChord::parse(s).map(|c| format!("{c:?}"))
    } else {
        KeyChord::parse(s).map(|c| format!("{c:?}"))
    }
}

pub(crate) fn keymap(src: &mut Source) -> Result<KeymapFile, Vec<ConfigProblem>> {
    let f: KeymapFile = src.parse().map_err(|p| vec![p])?;
    let mut errs = vec![];
    // (combinación normalizada, contexto): la segunda igual nunca se usaría.
    let mut seen: HashSet<(String, InputContext)> = HashSet::new();
    for b in &f.bind {
        let aq = format!("\"{}\"", b.action);
        if !known_action(b.action.as_str()) {
            errs.push(src.problem(src.find(&aq), format!("acción desconocida: {} (mira `nido actions`)", b.action)));
        }
        let when = b.when.unwrap_or(InputContext::List);
        let mut any = false;
        for k in b.keys.iter() {
            any = true;
            let kq = format!("\"{k}\"");
            // Cada aparición avanza el contador de línea, haya duplicado o no.
            let line = src.find(&kq);
            match parse_chord(k) {
                Err(e) => errs.push(src.problem(line, format!("atajo {k:?}: {e}"))),
                Ok(norm) => {
                    if !seen.insert((norm, when)) {
                        errs.push(
                            src.problem(line, format!("atajo repetido: {k} ya está asignado en el contexto {when:?}")),
                        );
                    }
                }
            }
        }
        if !any {
            errs.push(src.problem(src.find(&aq), format!("el atajo de {} no tiene teclas", b.action)));
        }
    }
    for u in &f.unbind {
        if let Err(e) = parse_chord(u) {
            let q = format!("\"{u}\"");
            errs.push(src.problem(src.find(&q), format!("unbind {u:?}: {e}")));
        }
    }
    if errs.is_empty() { Ok(f) } else { Err(errs) }
}

/// Los defaults de keymap compilados. Si fallaran (no debería: lo prueba nido-core), quedan vacíos.
pub(crate) fn default_keymap_file() -> KeymapFile {
    toml::from_str(nido_core::config::DEFAULT_KEYMAP).unwrap_or_default()
}

pub(crate) fn layers_from(user: Option<&KeymapFile>) -> KeymapLayers {
    let none = KeymapFile::default();
    KeymapLayers::from_files(user.unwrap_or(&none), &default_keymap_file()).0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first(r: Result<impl std::fmt::Debug, Vec<ConfigProblem>>) -> ConfigProblem {
        r.unwrap_err().remove(0)
    }

    #[test]
    fn sintaxis_con_linea() {
        let mut s = Source::from_text(ConfigFile::Config, "[general]\nzoom = 2\n\nshow_hidden = = true\n");
        assert_eq!(first(config(&mut s)).line, Some(4));
    }

    #[test]
    fn tipo_con_linea() {
        let mut s = Source::from_text(ConfigFile::Config, "[general]\nzoom = 2\nsingle_click = \"si\"\n");
        let p = first(config(&mut s));
        assert_eq!(p.line, Some(3), "{p}");
    }

    #[test]
    fn campo_desconocido_con_linea() {
        let mut s = Source::from_text(ConfigFile::Layout, "sidebar = true\n\nsidebar_widht = 3\n");
        assert_eq!(first(layout(&mut s)).line, Some(3));
    }

    #[test]
    fn rango_semantico_con_linea() {
        let mut s = Source::from_text(ConfigFile::Config, "[general]\nshow_hidden = true\nzoom = 9\n");
        let p = first(config(&mut s));
        assert_eq!(p.line, Some(3));
        assert!(p.message.contains("zoom"));
    }

    #[test]
    fn color_malo_en_tema() {
        let mut s = Source::from_text(ConfigFile::Theme, "[colors]\nbg = \"#141318\"\nfg = \"rojo\"\n");
        assert_eq!(first(theme(&mut s)).line, Some(3));
    }

    #[test]
    fn keymap_accion_inexistente_y_duplicados_y_combinacion() {
        let txt = "[[bind]]\nkeys = \"ctrl+k\"\naction = \"no.existe\"\n\n[[bind]]\nkeys = [\"ctrl+j\", \"ctrl+blah\"]\naction = \"nav.up\"\n\n[[bind]]\nkeys = \"ctrl+j\"\naction = \"nav.back\"\n";
        let mut s = Source::from_text(ConfigFile::Keymap, txt);
        let errs = keymap(&mut s).unwrap_err();
        assert_eq!(errs.len(), 3, "{errs:?}");
        assert_eq!(errs[0].line, Some(3));
        assert!(errs[0].message.contains("no.existe"));
        assert_eq!(errs[1].line, Some(6));
        assert!(errs[1].message.contains("blah"));
        assert_eq!(errs[2].line, Some(10));
        assert!(errs[2].message.contains("repetido"));
    }

    #[test]
    fn keymap_plugin_y_contextos_distintos_ok() {
        let txt = "[[bind]]\nkeys = \"ctrl+k\"\naction = \"plugin:x.y\"\n[[bind]]\nkeys = \"escape\"\naction = \"win.escape\"\nwhen = \"dialog\"\n[[bind]]\nkeys = \"escape\"\naction = \"win.escape\"\nwhen = \"text\"\n";
        let mut s = Source::from_text(ConfigFile::Keymap, txt);
        assert!(keymap(&mut s).is_ok());
    }

    #[test]
    fn menu_entrada_vacia_y_accion_mala() {
        let txt = "tab = [\n  { action = \"tab.new\" },\n  { action = \"tab.nope\" },\n  { label = \"x\" },\n]\n";
        let mut s = Source::from_text(ConfigFile::Menus, txt);
        let errs = menus(&mut s).unwrap_err();
        assert_eq!(errs.len(), 2, "{errs:?}");
        assert_eq!(errs[0].line, Some(3));
        assert_eq!(errs[1].line, Some(4));
    }

    #[test]
    fn layout_columna_y_accion() {
        let txt = "list_columns = [\n  { id = \"name\" },\n  { id = \"name\" },\n  { id = \"raro\" },\n]\ntoolbar = [\n  { action = \"nav.nada\" },\n]\n";
        let mut s = Source::from_text(ConfigFile::Layout, txt);
        let errs = layout(&mut s).unwrap_err();
        assert_eq!(errs.iter().map(|e| e.line).collect::<Vec<_>>(), [Some(3), Some(4), Some(7)]);
    }
}
