//! Entradas `.desktop`, `mimeapps.list` y la pregunta "¿qué apps abren este tipo?".

use crate::ini::{self, Editable};
use crate::mime::MimeDb;
use crate::paths::OpenPaths;
use nido_core::i18n::tr;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Una aplicación instalada (`[Desktop Entry]` de tipo `Application`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopEntry {
    /// Id sin la extensión (`org.kde.dolphin`); los subdirectorios se unen con `-`.
    pub id: String,
    pub path: PathBuf,
    /// `Name` en el idioma del usuario si hay traducción.
    pub name: String,
    pub icon: Option<String>,
    /// `Exec=` sin expandir.
    pub exec: String,
    pub mime_types: Vec<String>,
    pub no_display: bool,
    pub terminal: bool,
    /// `Path=`: directorio de trabajo.
    pub work_dir: Option<PathBuf>,
}

/// Lee un `.desktop`. `None` si no es una aplicación lanzable o está oculta (`Hidden=true`).
/// El segundo valor es `true` si está oculta: sirve para que un `Hidden` del usuario esconda
/// al del sistema con el mismo id.
fn parse_desktop(path: &Path, id: &str, text: &str, p: &OpenPaths) -> (Option<DesktopEntry>, bool) {
    let groups = ini::parse(text);
    let Some(g) = groups.iter().find(|g| g.name == "Desktop Entry") else { return (None, false) };
    let flag = |k: &str| g.get(k) == Some("true");
    if flag("Hidden") {
        return (None, true);
    }
    if g.get("Type").is_some_and(|t| t != "Application") {
        return (None, false);
    }
    let Some(exec) = g.get("Exec").filter(|e| !e.trim().is_empty()) else { return (None, false) };
    // OnlyShowIn / NotShowIn contra el escritorio actual.
    let list = |k: &str| -> Vec<String> {
        g.get(k).map(ini::split_list).unwrap_or_default().iter().map(|s| s.to_lowercase()).collect()
    };
    let (only, not) = (list("OnlyShowIn"), list("NotShowIn"));
    if (!only.is_empty() && !only.iter().any(|d| p.desktops.contains(d))) || not.iter().any(|d| p.desktops.contains(d))
    {
        return (None, false);
    }
    if let Some(t) = g.get("TryExec").filter(|t| !t.is_empty())
        && !program_exists(t)
    {
        return (None, false);
    }
    // Nombre localizado: `Name[es_CO]`, luego `Name[es]`, luego `Name`.
    let name = p
        .langs
        .iter()
        .find_map(|l| g.get(&format!("Name[{l}]")))
        .or_else(|| g.get("Name"))
        .map(ini::unescape)
        .unwrap_or_else(|| id.to_string());
    let e = DesktopEntry {
        id: id.to_string(),
        path: path.to_path_buf(),
        name,
        icon: g.get("Icon").map(ini::unescape).filter(|i| !i.is_empty()),
        exec: exec.to_string(),
        mime_types: g.get("MimeType").map(ini::split_list).unwrap_or_default(),
        no_display: flag("NoDisplay"),
        terminal: flag("Terminal"),
        work_dir: g.get("Path").filter(|d| !d.is_empty()).map(PathBuf::from),
    };
    (Some(e), false)
}

fn program_exists(prog: &str) -> bool {
    if prog.contains('/') {
        return Path::new(prog).exists();
    }
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|d| d.join(prog).exists()))
}

/// Un `mimeapps.list` ya leído.
#[derive(Debug, Default)]
struct MimeAppsFile {
    default: HashMap<String, Vec<String>>,
    added: HashMap<String, Vec<String>>,
    removed: HashMap<String, Vec<String>>,
}

fn strip_desktop(s: &str) -> String {
    s.strip_suffix(".desktop").unwrap_or(s).to_string()
}

fn read_mimeapps(path: &Path) -> Option<MimeAppsFile> {
    let text = fs::read_to_string(path).ok()?;
    let mut f = MimeAppsFile::default();
    for g in ini::parse(&text) {
        let target = match g.name.as_str() {
            "Default Applications" => &mut f.default,
            "Added Associations" => &mut f.added,
            "Removed Associations" => &mut f.removed,
            _ => continue,
        };
        for (mime, v) in g.entries {
            let ids = ini::split_list(&v).iter().map(|s| strip_desktop(s)).collect::<Vec<_>>();
            target.entry(mime).or_default().extend(ids);
        }
    }
    Some(f)
}

/// Todas las apps instaladas más las asociaciones de `mimeapps.list`.
#[derive(Debug, Default)]
pub struct AppDb {
    /// Por prioridad de directorio y luego por id.
    pub apps: Vec<DesktopEntry>,
    by_id: HashMap<String, usize>,
    /// Tipo (canónico) → apps que lo declaran en `MimeType=`.
    declared: HashMap<String, Vec<usize>>,
    /// `image/*` → apps.
    wildcards: Vec<(String, usize)>,
    /// Del archivo de menor prioridad al de mayor.
    files: Vec<MimeAppsFile>,
}

impl AppDb {
    pub fn load(paths: &OpenPaths, mime: &MimeDb) -> Self {
        let mut db = AppDb::default();
        let mut seen: HashSet<String> = HashSet::new();
        for d in paths.all_data() {
            let root = d.join("applications");
            let mut found = Vec::new();
            collect_desktops(&root, &root, &mut found);
            found.sort();
            for (id, path) in found {
                if !seen.insert(id.clone()) {
                    continue; // ya lo vimos en un directorio más prioritario
                }
                let Ok(text) = fs::read_to_string(&path) else { continue };
                if let (Some(e), _) = parse_desktop(&path, &id, &text, paths) {
                    db.by_id.insert(e.id.clone(), db.apps.len());
                    db.apps.push(e);
                }
            }
        }
        for (i, a) in db.apps.iter().enumerate() {
            for m in &a.mime_types {
                if let Some(prefix) = m.strip_suffix("/*") {
                    db.wildcards.push((format!("{prefix}/"), i));
                } else {
                    db.declared.entry(mime.canonical(m).to_string()).or_default().push(i);
                }
            }
        }
        // `mimeapps_files()` va de mayor a menor; guardamos al revés.
        db.files = paths.mimeapps_files().iter().rev().filter_map(|p| read_mimeapps(p)).collect();
        db
    }

    pub fn get(&self, id: &str) -> Option<&DesktopEntry> {
        self.by_id.get(strip_desktop(id).as_str()).map(|&i| &self.apps[i])
    }

    /// Todas las apps visibles (sin `NoDisplay`), por nombre.
    pub fn all_visible(&self) -> Vec<&DesktopEntry> {
        let mut v: Vec<_> = self.apps.iter().filter(|a| !a.no_display).collect();
        v.sort_by_key(|a| (a.name.to_lowercase(), a.id.clone()));
        v
    }

    /// Apps de un solo tipo, sin mirar antepasados, ya con `mimeapps.list` aplicado: lo que
    /// agrega un archivo más prioritario va primero; lo que quita (`Removed`) desaparece de
    /// lo que declaran los archivos `.desktop` y de los `Added` de menor prioridad.
    fn apps_exact(&self, mime: &str) -> Vec<usize> {
        let mut list: Vec<usize> = self.declared.get(mime).cloned().unwrap_or_default();
        for (prefix, i) in &self.wildcards {
            if mime.starts_with(prefix.as_str()) && !list.contains(i) {
                list.push(*i);
            }
        }
        for f in &self.files {
            if let Some(rm) = f.removed.get(mime) {
                list.retain(|&i| !rm.contains(&self.apps[i].id));
            }
            if let Some(add) = f.added.get(mime) {
                for id in add.iter().rev() {
                    if let Some(&i) = self.by_id.get(id) {
                        list.retain(|&x| x != i);
                        list.insert(0, i);
                    }
                }
            }
        }
        list
    }

    /// Apps que abren `mime`: primero las del tipo, luego las de sus antepasados
    /// (`text/x-python` → `text/plain`). Sin repetidos.
    pub fn apps_for(&self, mime: &str, db: &MimeDb) -> Vec<&DesktopEntry> {
        let canon = db.canonical(mime).to_string();
        let mut chain = vec![canon.clone()];
        chain.extend(db.ancestors(&canon));
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for m in chain {
            for i in self.apps_exact(&m) {
                if seen.insert(i) {
                    out.push(&self.apps[i]);
                }
            }
        }
        out
    }

    /// La app por defecto declarada en `mimeapps.list` (la primera de la lista más prioritaria
    /// que esté instalada), buscando también en los antepasados del tipo.
    pub fn explicit_default(&self, mime: &str, db: &MimeDb) -> Option<&DesktopEntry> {
        let canon = db.canonical(mime).to_string();
        let mut chain = vec![canon.clone()];
        chain.extend(db.ancestors(&canon));
        chain
            .into_iter()
            .find_map(|m| self.files.iter().rev().find_map(|f| f.default.get(&m)?.iter().find_map(|id| self.get(id))))
    }

    /// La app con la que se abre un tipo: la explícita o, si no hay, la primera que lo declara.
    pub fn default_for(&self, mime: &str, db: &MimeDb) -> Option<&DesktopEntry> {
        self.explicit_default(mime, db).or_else(|| self.apps_for(mime, db).into_iter().next())
    }
}

fn collect_desktops(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_desktops(root, &p, out);
        } else if p.extension().is_some_and(|x| x == "desktop") {
            let Ok(rel) = p.strip_prefix(root) else { continue };
            let id = rel.with_extension("").to_string_lossy().replace('/', "-");
            out.push((id, p));
        }
    }
}

/// Valida que un texto sirva como clave o valor de `mimeapps.list`.
fn safe_token(s: &str) -> bool {
    !s.is_empty() && !s.contains(['\n', '\r', '=', ';', '[', ']', '\0']) && !s.starts_with('#')
}

/// Fija `app` como la predeterminada de `mime` en `mimeapps_path`. Si la app no declara el
/// tipo, la agrega también a `[Added Associations]` para que aparezca en "abrir con"; y si el
/// usuario la había quitado de ese tipo, deja de estarlo. Escritura atómica (temporal + rename).
pub fn set_default_in(mimeapps_path: &Path, mime: &str, app: &DesktopEntry, declares: bool) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    // Si es un enlace (dotfiles), se escribe en el destino: el rename no debe reemplazar el
    // enlace por un archivo suelto.
    let resolved;
    let mimeapps_path = match fs::symlink_metadata(mimeapps_path) {
        Ok(m) if m.file_type().is_symlink() => {
            resolved = fs::canonicalize(mimeapps_path)?;
            resolved.as_path()
        }
        _ => mimeapps_path,
    };
    if !safe_token(mime) || !safe_token(&app.id) {
        return Err(Error::new(ErrorKind::InvalidInput, tr("type or application with invalid characters")));
    }
    let text = match fs::read_to_string(mimeapps_path) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let desktop = format!("{}.desktop", app.id);
    let mut doc = Editable::from_text(&text);
    doc.set("Default Applications", mime, Some(&format!("{desktop};")));

    let without = |v: Option<String>| -> Option<String> {
        let rest: Vec<String> = ini::split_list(&v?).into_iter().filter(|x| strip_desktop(x) != app.id).collect();
        (!rest.is_empty()).then(|| rest.iter().map(|x| format!("{x};")).collect())
    };
    let removed = doc.get("Removed Associations", mime);
    if removed.is_some() {
        doc.set("Removed Associations", mime, without(removed).as_deref());
    }
    if !declares {
        let mut added: Vec<String> =
            doc.get("Added Associations", mime).map(|v| ini::split_list(&v)).unwrap_or_default();
        if !added.iter().any(|x| strip_desktop(x) == app.id) {
            added.push(desktop.clone());
            let v: String = added.iter().map(|x| format!("{x};")).collect();
            doc.set("Added Associations", mime, Some(&v));
        }
    }
    if let Some(dir) = mimeapps_path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = mimeapps_path.with_extension(format!("list.nido-{}.tmp", std::process::id()));
    fs::write(&tmp, doc.to_text())?;
    fs::rename(&tmp, mimeapps_path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}
