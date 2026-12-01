//! Traducción entre las opciones del portal (`a{sv}`) y [`Pick`], y de [`PickResult`] a la
//! respuesta `(u, a{sv})`.

use crate::Choice;
use crate::uri::path_to_uri;
use nido_core::i18n::tr;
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

/// Como [`items`], pero como mucho [`MAX_ITEMS`]: filtros, combos y opciones son para mostrar,
/// y una app no debe poder llenar la ventana con miles.
fn list<'b, 'a>(v: &'b Variant<'a>) -> Option<&'b [Variant<'a>]> {
    items(v).map(|all| &all[..all.len().min(MAX_ITEMS)])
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
        for p in list(f.get(1)?)? {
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
    match p.file_name().filter(|_| !raw.contains(&0)) {
        Some(n) => n.to_os_string(),
        None => OsString::from(tr("file")),
    }
}

/// Una carpeta o archivo de partida que manda la app: solo rutas absolutas, con `.` y `..`
/// resueltos a mano (sin mirar el disco). Una relativa se resolvería contra la carpeta de
/// trabajo de nido, que la app no conoce: se descarta.
fn absolute(p: PathBuf) -> Option<PathBuf> {
    use std::path::Component;
    if !p.is_absolute() {
        return None;
    }
    let mut out = PathBuf::from("/");
    for c in p.components() {
        match c {
            Component::Normal(n) => out.push(n),
            Component::ParentDir => {
                out.pop();
            }
            _ => {}
        }
    }
    Some(out)
}

/// Cuántos elementos de una lista de la app se leen como máximo (filtros, combos, opciones).
const MAX_ITEMS: usize = 256;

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
        _ => get("filters").and_then(list).unwrap_or(&[]).iter().filter_map(PortalFilter::from_value).collect(),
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
        .and_then(list)
        .unwrap_or(&[])
        .iter()
        .filter_map(|c| {
            let f = items(c)?;
            let options = list(f.get(2)?)?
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

    let mut folder = get("current_folder").and_then(bytes_path).and_then(absolute);
    let mut name = String::new();
    if method == Method::SaveFile {
        // El nombre sugerido es solo un nombre: `../../.bashrc` o `/etc/passwd` no pueden
        // llevar el guardado fuera de la carpeta que el usuario ve en el diálogo.
        if let Some(n) = get("current_name").and_then(as_str)
            && !n.is_empty()
        {
            name = safe_name(n.as_bytes()).to_string_lossy().into_owned();
        }
        if let Some(f) = get("current_file").and_then(bytes_path).and_then(absolute) {
            if let Some(parent) = f.parent() {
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
            (Method::OpenFile, PickMode::Dir) => tr("Select"),
            (Method::OpenFile, _) => tr("Open"),
            _ => tr("Save"),
        }
        .to_string()
    });
    let title = if title.is_empty() {
        match (method, mode) {
            (Method::OpenFile, PickMode::Dir) => tr("Choose folder"),
            (Method::OpenFile, _) if multiple => tr("Open files"),
            (Method::OpenFile, _) => tr("Open file"),
            (Method::SaveFile, _) => tr("Save file"),
            (Method::SaveFiles, _) => tr("Save files"),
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
        assert_eq!(safe_name(b".."), OsString::from("file"));
        assert_eq!(safe_name(b""), OsString::from("file"));
    }

    fn bytes(b: &[u8]) -> Variant<'static> {
        let mut v = b.to_vec();
        v.push(0);
        Variant::from(v)
    }

    #[test]
    fn rutas_de_partida_hostiles() {
        // Relativas: se descartan (se resolverían contra la carpeta de trabajo de nido).
        for raro in [&b"relativa/carpeta"[..], b"../../etc", b"./x", b"~/x"] {
            let d = decode(Method::OpenFile, "", "", &opts(vec![("current_folder", bytes(raro))]));
            assert_eq!(d.folder, None, "{:?}", String::from_utf8_lossy(raro));
            let o = opts(vec![("current_file", bytes(raro)), ("current_name", Variant::from("n.txt"))]);
            let d = decode(Method::SaveFile, "", "", &o);
            assert_eq!(d.folder, None, "{:?}", String::from_utf8_lossy(raro));
        }
        // `..` dentro de una absoluta se resuelve sin mirar el disco.
        let d = decode(Method::OpenFile, "", "", &opts(vec![("current_folder", bytes(b"/tmp/a/../../etc/./x"))]));
        assert_eq!(d.folder, Some(PathBuf::from("/etc/x")));
        let d = decode(Method::OpenFile, "", "", &opts(vec![("current_folder", bytes(b"/../../.."))]));
        assert_eq!(d.folder, Some(PathBuf::from("/")));
        // No UTF-8: llega tal cual (bytes), sin pánico ni sustituciones.
        let d = decode(Method::OpenFile, "", "", &opts(vec![("current_folder", bytes(b"/tmp/\xff\xfe"))]));
        assert_eq!(d.folder, Some(PathBuf::from(OsStr::from_bytes(b"/tmp/\xff\xfe"))));
        // NUL en medio: no es una ruta.
        let d = decode(Method::OpenFile, "", "", &opts(vec![("current_folder", bytes(b"/tmp\0/etc"))]));
        assert_eq!(d.folder, None);
        // Tipos equivocados: se ignoran.
        let d = decode(Method::OpenFile, "", "", &opts(vec![("current_folder", Variant::from("/etc"))]));
        assert_eq!(d.folder, None);
        // current_file con `..`: la carpeta resuelta y el nombre, un solo componente.
        let o = opts(vec![("current_file", bytes(b"/tmp/docs/../x/informe.odt"))]);
        let d = decode(Method::SaveFile, "", "", &o);
        assert_eq!(d.folder, Some(PathBuf::from("/tmp/x")));
        assert_eq!(d.pick.name, "informe.odt");
        let d = decode(Method::SaveFile, "", "", &opts(vec![("current_file", bytes(b"/tmp/docs/.."))]));
        assert_eq!(d.folder, Some(PathBuf::from("/")));
        assert_eq!(d.pick.name, "tmp");
    }

    #[test]
    fn current_name_es_solo_un_nombre() {
        for (raro, quedo) in [
            ("../../.bashrc", ".bashrc"),
            ("/etc/passwd", "passwd"),
            ("..", "file"),
            ("a/b/", "b"),
            ("nota final.txt", "nota final.txt"),
            ("-rf", "-rf"),
        ] {
            let d = decode(Method::SaveFile, "", "", &opts(vec![("current_name", Variant::from(raro))]));
            assert_eq!(d.pick.name, quedo, "{raro}");
        }
        let d = decode(Method::SaveFile, "", "", &opts(vec![("current_name", Variant::from(""))]));
        assert_eq!(d.pick.name, "");
    }

    #[test]
    fn listas_enormes_se_cortan_y_las_mal_formadas_se_ignoran() {
        let muchos: Vec<Variant<'static>> = (0..5000).map(|i| filtro(&format!("f{i}"), &[(0, "*")])).collect();
        let d = decode(Method::OpenFile, "", "", &opts(vec![("filters", Variant::from(muchos))]));
        assert_eq!(d.pick.filters.len(), MAX_ITEMS);
        type Combo = (String, String, Vec<(String, String)>, String);
        let combos: Vec<Combo> = (0..5000).map(|i| (format!("c{i}"), "C".into(), vec![], "false".into())).collect();
        let d = decode(Method::OpenFile, "", "", &opts(vec![("choices", Variant::from(combos))]));
        assert_eq!(d.choices.len(), MAX_ITEMS);
        // Un combo con la forma equivocada no tumba nada: se ignora.
        let mal = Variant::from(vec![("solo".to_string(), 3u32)]);
        let d = decode(Method::OpenFile, "", "", &opts(vec![("choices", mal), ("filters", Variant::from(7u32))]));
        assert!(d.choices.is_empty());
        assert!(d.pick.filters.is_empty());
        // Nombres de SaveFiles con NUL o vacíos.
        let files = Variant::from(vec![b"a\0b".to_vec(), vec![], b"../..".to_vec()]);
        let d = decode(Method::SaveFiles, "", "", &opts(vec![("files", files)]));
        assert_eq!(d.files, vec![OsString::from("file"); 3]);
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
