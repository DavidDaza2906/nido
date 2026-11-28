//! Traducción entre las opciones del portal (`a{sv}`) y [`Pick`], y de [`PickResult`] a la
//! respuesta `(u, a{sv})`.

use crate::Choice;
use crate::uri::path_to_uri;
use nido_core::state::{Pick, PickMode, PickResult};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use zbus::wire::{OwnedVariant, Variant};

/// Las opciones `a{sv}` tal como llegan del bus.
pub type Options = HashMap<String, OwnedVariant>;

/// Quita las capas de variante (`v` dentro de `v`).
fn plain<'b, 'a>(mut v: &'b Variant<'a>) -> &'b Variant<'a> {
    while let Variant::Variant(i) = v {
        v = i;
    }
    v
}

fn as_str<'b>(v: &'b Variant<'_>) -> Option<&'b str> {
    match plain(v) {
        Variant::Str(s) => Some(s.as_str()),
        Variant::ObjectPath(p) => Some(p.as_str()),
        _ => None,
    }
}

fn as_bool(v: &Variant<'_>) -> Option<bool> {
    match plain(v) {
        Variant::Bool(b) => Some(*b),
        _ => None,
    }
}

fn as_u32(v: &Variant<'_>) -> Option<u32> {
    match plain(v) {
        Variant::U32(n) => Some(*n),
        _ => None,
    }
}

/// Los elementos de un arreglo o los campos de una estructura.
fn items<'b, 'a>(v: &'b Variant<'a>) -> Option<&'b [Variant<'a>]> {
    match plain(v) {
        Variant::Array(a) => Some(a.inner()),
        Variant::Structure(s) => Some(s.fields()),
        _ => None,
    }
}

/// Un arreglo de bytes (`ay`).
fn as_bytes(v: &Variant<'_>) -> Option<Vec<u8>> {
    items(v)?
        .iter()
        .map(|b| match plain(b) {
            Variant::U8(b) => Some(*b),
            _ => None,
        })
        .collect()
}

/// Agrega `v` a `m` (si no se puede hacer propia, se omite: solo falla con descriptores).
fn put(m: &mut Options, key: &str, v: Variant<'_>) {
    if let Ok(o) = OwnedVariant::try_from(v) {
        m.insert(key.to_string(), o);
    }
}

/// Respuesta 0: el usuario aceptó.
pub const RESPONSE_OK: u32 = 0;
/// Respuesta 1: el usuario canceló.
pub const RESPONSE_CANCELLED: u32 = 1;
/// Respuesta 2: terminó de otra forma (`Request.Close`, error, resultado inválido).
pub const RESPONSE_OTHER: u32 = 2;

/// Qué método del portal originó el pedido.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    OpenFile,
    SaveFile,
    SaveFiles,
}

/// Un filtro tal como llegó: `(nombre, [(0 = glob | 1 = MIME, patrón)])`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortalFilter {
    pub name: String,
    pub patterns: Vec<(u32, String)>,
}

impl PortalFilter {
    fn from_value(v: &Variant<'_>) -> Option<PortalFilter> {
        let f = items(v)?;
        let name = as_str(f.first()?)?.to_string();
        let mut patterns = vec![];
        for p in items(f.get(1)?)? {
            let p = items(p)?;
            let kind = as_u32(p.first()?)?;
            let pat = as_str(p.get(1)?)?.to_string();
            patterns.push((kind, pat));
        }
        Some(PortalFilter { name, patterns })
    }

    pub fn to_value(&self) -> Variant<'static> {
        Variant::from((self.name.clone(), self.patterns.clone()))
    }

    fn for_pick(&self) -> (String, Vec<String>) {
        (self.name.clone(), self.patterns.iter().map(|(_, p)| p.clone()).collect())
    }
}

/// Todo lo que sale de un pedido del portal.
#[derive(Debug)]
pub struct Decoded {
    pub pick: Pick,
    pub folder: Option<PathBuf>,
    pub parent_window: Option<String>,
    pub filters: Vec<PortalFilter>,
    pub choices: Vec<Choice>,
    /// `SaveFiles`: los nombres tal como llegaron (bytes), ya reducidos a un solo componente.
    pub files: Vec<OsString>,
}

/// Bytes `ay` terminados en NUL → ruta. Vacío = nada.
fn bytes_path(v: &Variant<'_>) -> Option<PathBuf> {
    let mut b = as_bytes(v)?;
    while b.last() == Some(&0) {
        b.pop();
    }
    if b.is_empty() || b.contains(&0) {
        return None;
    }
    Some(PathBuf::from(OsStr::from_bytes(&b)))
}

/// Quita los subrayados de mnemónico: `_Abrir` → `Abrir`, `__` → `_`.
fn strip_mnemonic(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '_' {
            if it.peek() == Some(&'_') {
                out.push('_');
                it.next();
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Reduce un nombre de archivo pedido por la app a un solo componente: `../../.bashrc` no puede
/// escaparse de la carpeta que eligió el usuario.
fn safe_name(raw: &[u8]) -> OsString {
    let p = Path::new(OsStr::from_bytes(raw));
    match p.file_name() {
        Some(n) => n.to_os_string(),
        None => OsString::from("archivo"),
    }
}

/// Decodifica `options` de `OpenFile`/`SaveFile`/`SaveFiles`.
pub fn decode(method: Method, parent_window: &str, title: &str, options: &Options) -> Decoded {
    let get = |k: &str| options.get(k).map(|v| &**v);

    let directory = method == Method::OpenFile && get("directory").and_then(as_bool).unwrap_or(false);
    let mode = match method {
        Method::OpenFile if directory => PickMode::Dir,
        Method::OpenFile => PickMode::Open,
        Method::SaveFile => PickMode::Save,
        Method::SaveFiles => PickMode::Dir,
    };
    let multiple = method == Method::OpenFile && get("multiple").and_then(as_bool).unwrap_or(false);

    let mut filters: Vec<PortalFilter> = match method {
        Method::SaveFiles => vec![],
        _ => get("filters").and_then(items).unwrap_or(&[]).iter().filter_map(PortalFilter::from_value).collect(),
    };
    let mut current_filter = 0;
    if method != Method::SaveFiles
        && let Some(cf) = get("current_filter").and_then(PortalFilter::from_value)
    {
        // Debe coincidir con uno de la lista; si la lista está vacía (o no coincide) se agrega.
        match filters.iter().position(|f| *f == cf).or_else(|| filters.iter().position(|f| f.name == cf.name)) {
            Some(i) => current_filter = i,
            None => {
                filters.push(cf);
                current_filter = filters.len() - 1;
            }
        }
    }

    let choices = get("choices")
        .and_then(items)
        .unwrap_or(&[])
        .iter()
        .filter_map(|c| {
            let f = items(c)?;
            let options = items(f.get(2)?)?
                .iter()
                .filter_map(|o| {
                    let o = items(o)?;
                    Some((as_str(o.first()?)?.to_string(), as_str(o.get(1)?)?.to_string()))
                })
                .collect();
            Some(Choice {
                id: as_str(f.first()?)?.to_string(),
                label: as_str(f.get(1)?)?.to_string(),
                options,
                default: as_str(f.get(3)?)?.to_string(),
            })
        })
        .collect();

    let mut folder = get("current_folder").and_then(bytes_path);
    let mut name = String::new();
    if method == Method::SaveFile {
        if let Some(n) = get("current_name").and_then(as_str) {
            name = n.to_string();
        }
        if let Some(f) = get("current_file").and_then(bytes_path) {
            if let Some(parent) = f.parent().filter(|p| !p.as_os_str().is_empty()) {
                folder = Some(parent.to_path_buf());
            }
            if let Some(n) = f.file_name() {
                name = n.to_string_lossy().into_owned();
            }
        }
    }

    let files: Vec<OsString> = if method == Method::SaveFiles {
        get("files")
            .and_then(items)
            .unwrap_or(&[])
            .iter()
            .filter_map(|f| {
                let mut b = as_bytes(f)?;
                while b.last() == Some(&0) {
                    b.pop();
                }
                Some(safe_name(&b))
            })
            .collect()
    } else {
        vec![]
    };

    let accept = get("accept_label").and_then(as_str).map(strip_mnemonic).unwrap_or_else(|| {
        match (method, mode) {
            (Method::OpenFile, PickMode::Dir) => "Seleccionar",
            (Method::OpenFile, _) => "Abrir",
            _ => "Guardar",
        }
        .to_string()
    });
    let title = if title.is_empty() {
        match (method, mode) {
            (Method::OpenFile, PickMode::Dir) => "Elegir carpeta",
            (Method::OpenFile, _) if multiple => "Abrir archivos",
            (Method::OpenFile, _) => "Abrir archivo",
            (Method::SaveFile, _) => "Guardar archivo",
            (Method::SaveFiles, _) => "Guardar archivos",
        }
        .to_string()
    } else {
        title.to_string()
    };

    let pick = Pick {
        mode,
        multiple,
        title,
        accept,
        filters: filters.iter().map(PortalFilter::for_pick).collect(),
        current_filter,
        name,
        files: files.iter().map(|f| f.to_string_lossy().into_owned()).collect(),
        done: None,
    };
    Decoded {
        pick,
        folder,
        parent_window: (!parent_window.is_empty()).then(|| parent_window.to_string()),
        filters,
        choices,
        files,
    }
}

/// Lo que se necesita para armar la respuesta.
pub struct Answer<'a> {
    pub method: Method,
    pub filters: &'a [PortalFilter],
    pub choices: &'a [(String, String)],
    pub files: &'a [OsString],
}

/// `PickResult` → `(response, results)`.
pub fn encode(a: &Answer, r: &PickResult) -> (u32, Options) {
    let PickResult::Accepted { paths, filter } = r else {
        return (RESPONSE_CANCELLED, Options::new());
    };
    let targets: Vec<PathBuf> = if a.method == Method::SaveFiles {
        // La UI devuelve la carpeta elegida (una ruta) o, si renombró algo, una ruta por archivo.
        let folder_given = paths.len() == 1 && (a.files.len() != 1 || paths[0].is_dir());
        if folder_given {
            a.files.iter().map(|f| paths[0].join(f)).collect()
        } else if paths.len() == a.files.len() {
            paths.clone()
        } else {
            return (RESPONSE_OTHER, Options::new());
        }
    } else {
        paths.clone()
    };
    if targets.is_empty() && !(a.method == Method::SaveFiles && a.files.is_empty()) {
        return (RESPONSE_OTHER, Options::new());
    }
    let mut uris = vec![];
    for p in &targets {
        match path_to_uri(p) {
            Some(u) => uris.push(u),
            // Solo rutas absolutas: una relativa no dice dónde quedó el archivo.
            None => return (RESPONSE_OTHER, Options::new()),
        }
    }
    let mut results = Options::new();
    put(&mut results, "uris", Variant::from(uris));
    if !a.choices.is_empty() {
        put(&mut results, "choices", Variant::from(a.choices.to_vec()));
    }
    if a.method != Method::SaveFiles
        && let Some(f) = a.filters.get(*filter)
    {
        put(&mut results, "current_filter", f.to_value());
    }
    if a.method == Method::OpenFile {
        // Igual que xdg-desktop-portal-gtk sin la casilla "solo lectura": la app puede escribir.
        put(&mut results, "writable", Variant::Bool(true));
    }
    (RESPONSE_OK, results)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filtro(n: &str, p: &[(u32, &str)]) -> Variant<'static> {
        PortalFilter { name: n.into(), patterns: p.iter().map(|(k, s)| (*k, s.to_string())).collect() }.to_value()
    }

    fn opts(v: Vec<(&str, Variant<'static>)>) -> Options {
        let mut m = Options::new();
        for (k, v) in v {
            put(&mut m, k, v);
        }
        m
    }

    #[test]
    fn mnemonicos() {
        assert_eq!(strip_mnemonic("_Abrir"), "Abrir");
        assert_eq!(strip_mnemonic("a__b"), "a_b");
        assert_eq!(strip_mnemonic("sin"), "sin");
    }

    #[test]
    fn nombres_seguros() {
        assert_eq!(safe_name(b"../../.bashrc"), OsString::from(".bashrc"));
        assert_eq!(safe_name(b"/etc/passwd"), OsString::from("passwd"));
        assert_eq!(safe_name(b".."), OsString::from("archivo"));
        assert_eq!(safe_name(b""), OsString::from("archivo"));
    }

    #[test]
    fn current_filter_fuera_de_la_lista() {
        let o = opts(vec![
            ("filters", Variant::from(vec![filtro("A", &[(0, "*.a")])])),
            ("current_filter", filtro("B", &[(1, "text/plain")])),
        ]);
        let d = decode(Method::OpenFile, "", "", &o);
        assert_eq!(d.pick.filters.len(), 2);
        assert_eq!(d.pick.current_filter, 1);
        assert_eq!(d.pick.filters[1], ("B".to_string(), vec!["text/plain".to_string()]));
    }

    #[test]
    fn respuestas() {
        let filters = vec![PortalFilter { name: "A".into(), patterns: vec![(0, "*.a".into())] }];
        let a = Answer { method: Method::OpenFile, filters: &filters, choices: &[], files: &[] };
        assert_eq!(encode(&a, &PickResult::Cancelled).0, RESPONSE_CANCELLED);
        let ok = PickResult::Accepted { paths: vec!["/a".into()], filter: 0 };
        assert_eq!(encode(&a, &ok).0, RESPONSE_OK);
        let rel = PickResult::Accepted { paths: vec!["a".into()], filter: 0 };
        assert_eq!(encode(&a, &rel).0, RESPONSE_OTHER);
        let vacio = PickResult::Accepted { paths: vec![], filter: 0 };
        assert_eq!(encode(&a, &vacio).0, RESPONSE_OTHER);
        // Índice de filtro fuera de rango: se responde sin `current_filter`.
        let (code, res) = encode(&a, &PickResult::Accepted { paths: vec!["/a".into()], filter: 9 });
        assert_eq!(code, RESPONSE_OK);
        assert!(!res.contains_key("current_filter"));
        assert!(res.contains_key("uris"));
    }
}
