//! Conversiones entre los tipos de nido y los valores de Lua.
//!
//! Las rutas viajan como strings de Lua **en bytes** (pueden no ser UTF-8 válido); los
//! argumentos de acciones van y vienen como tablas TOML.

use mlua::{Lua, Scope, Table, Value};
use nido_core::action::{ActionArgs, Query};
use nido_core::entry::{Entry, EntryKind};
use nido_core::event::PreviewContent;
use nido_core::i18n::{fill, tr};
use nido_core::ids::EntryId;
use nido_core::location::Location;
use nido_core::state::{JobKind, Pane, State};
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Profundidad máxima al convertir tablas (corta ciclos y tablas absurdas).
const MAX_DEPTH: usize = 32;

/// Una ruta como string de Lua, sin perder bytes.
pub fn path_str(lua: &Lua, p: &Path) -> mlua::Result<mlua::LuaString> {
    lua.create_string(p.as_os_str().as_bytes())
}

/// Un string de Lua como ruta. `~/` se expande a `$HOME`.
pub fn lua_path(s: &mlua::LuaString) -> PathBuf {
    let b = s.as_bytes();
    if let Some(rest) = b.strip_prefix(b"~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(OsString::from_vec(rest.to_vec()));
    }
    PathBuf::from(OsString::from_vec(b.to_vec()))
}

fn secs(t: Option<SystemTime>) -> Option<i64> {
    t.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64)
}

/// `entry` de la API: `{ name, path, kind, size, mtime, mode, hidden, mime, link_target }`.
pub fn entry_table(lua: &Lua, e: &Entry) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("name", lua.create_string(e.name.as_bytes())?)?;
    t.set("path", path_str(lua, &e.path)?)?;
    let kind = match &e.kind {
        EntryKind::File => "file",
        EntryKind::Dir => "dir",
        EntryKind::Symlink { target, .. } => {
            t.set("link_target", path_str(lua, target)?)?;
            "link"
        }
        EntryKind::Other => "other",
    };
    t.set("kind", kind)?;
    t.set("size", e.size)?;
    t.set("mtime", secs(e.mtime))?;
    t.set("mode", e.mode)?;
    t.set("hidden", e.hidden)?;
    t.set("mime", e.mime.as_ref().map(|m| m.0.clone()))?;
    Ok(t)
}

/// Una entrada leída del disco (para `nido.fs.stat` y `nido.fs.list`). No sigue enlaces.
pub fn entry_from_disk(path: &Path) -> Option<Entry> {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::symlink_metadata(path).ok()?;
    let ft = md.file_type();
    let kind = if ft.is_symlink() {
        let target = std::fs::read_link(path).unwrap_or_default();
        let target_md = std::fs::metadata(path).ok();
        let target_kind = target_md.as_ref().map(|m| {
            Box::new(if m.is_dir() {
                EntryKind::Dir
            } else if m.is_file() {
                EntryKind::File
            } else {
                EntryKind::Other
            })
        });
        EntryKind::Symlink { target, broken: target_md.is_none(), target_kind }
    } else if ft.is_dir() {
        EntryKind::Dir
    } else if ft.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    };
    let name = path.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| path.as_os_str().to_os_string());
    let hidden = name.as_bytes().first() == Some(&b'.');
    Some(Entry {
        id: EntryId(0),
        size: if matches!(kind, EntryKind::Dir) { None } else { Some(md.len()) },
        name,
        path: path.to_path_buf(),
        kind,
        mtime: md.modified().ok(),
        mode: md.mode(),
        hidden,
        mime: None,
        trash: None,
    })
}

/// Cómo ven los plugins una ubicación: `"/ruta"`, `"trash:"`, `"search:/ruta?texto"`, `"smb://…"`.
pub fn location_string(loc: &Location) -> Vec<u8> {
    match loc {
        Location::Local(p) => p.as_os_str().as_bytes().to_vec(),
        Location::Trash => b"trash:".to_vec(),
        Location::Device(d) => format!("device:{}", d.0).into_bytes(),
        Location::Remote(u) => u.clone().into_bytes(),
        Location::Search { root, query } => {
            let mut v = b"search:".to_vec();
            v.extend_from_slice(root.as_os_str().as_bytes());
            v.push(b'?');
            v.extend_from_slice(query.as_bytes());
            v
        }
    }
}

/// `"copy"`, `"delete_from_trash"`… para `job_done`.
pub fn job_kind_name(k: JobKind) -> &'static str {
    match k {
        JobKind::Copy => "copy",
        JobKind::Move => "move",
        JobKind::Link => "link",
        JobKind::Trash => "trash",
        JobKind::Restore => "restore",
        JobKind::DeleteFromTrash => "delete_from_trash",
        JobKind::EmptyTrash => "empty_trash",
        JobKind::Delete => "delete",
        JobKind::Rename => "rename",
        JobKind::Mkdir => "mkdir",
        JobKind::Touch => "touch",
        JobKind::Extract => "extract",
        JobKind::Compress => "compress",
        JobKind::Chmod => "chmod",
        JobKind::Hide => "hide",
        JobKind::Download => "download",
        JobKind::WriteData => "write_data",
        JobKind::Undo => "undo",
    }
}

fn entries_array<'a>(lua: &Lua, it: impl IntoIterator<Item = &'a Entry>) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    for (i, e) in it.into_iter().enumerate() {
        t.raw_set(i + 1, entry_table(lua, e)?)?;
    }
    Ok(t)
}

fn pane_cwd(p: &Pane) -> Option<&Path> {
    match &p.location {
        Location::Local(path) | Location::Search { root: path, .. } => Some(path),
        _ => None,
    }
}

/// El `ctx` de solo lectura que reciben `run` y `enabled`. `ctx.entries` es una función que
/// arma el listado entero solo si el plugin lo pide; vale mientras dura la llamada.
pub fn ctx_table<'s>(lua: &Lua, scope: &'s Scope<'s, '_>, q: &'s Query<'s>) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("window", q.window.0 as i64)?;
    let Some(pane) = q.target_pane() else {
        t.set("location", "")?;
        t.set("selection", lua.create_table()?)?;
        t.set("entries", scope.create_function(|lua, ()| lua.create_table())?)?;
        return Ok(t);
    };
    if let Some(cwd) = pane_cwd(pane) {
        t.set("cwd", path_str(lua, cwd)?)?;
    }
    t.set("location", lua.create_string(location_string(&pane.location))?)?;
    t.set("selection", entries_array(lua, pane.targets())?)?;
    if let Some(c) = pane.cursor.and_then(|c| pane.entry(c)) {
        t.set("cursor", entry_table(lua, c)?)?;
    }
    t.set(
        "entries",
        scope.create_function(move |lua, ()| {
            let order = pane.visible_order();
            entries_array(lua, order.iter().filter_map(|&i| pane.listing.entries.get(i)))
        })?,
    )?;
    let other = q.win().and_then(|w| w.tab().panes.iter().find(|p| p.id != pane.id));
    if let Some(o) = other {
        let ot = lua.create_table()?;
        if let Some(cwd) = pane_cwd(o) {
            ot.set("cwd", path_str(lua, cwd)?)?;
        }
        ot.set("location", lua.create_string(location_string(&o.location))?)?;
        ot.set("selection", entries_array(lua, o.targets())?)?;
        t.set("other_pane", ot)?;
    }
    Ok(t)
}

/// La ventana con el foco, o la primera.
pub fn focused_window(state: &State) -> Option<nido_core::ids::WindowId> {
    state.windows.iter().find(|w| w.focused).or(state.windows.first()).map(|w| w.id)
}

// ---------------------------------------------------------------- TOML ↔ Lua

/// Valores como máximo en una conversión. La profundidad sola no alcanza: `t.a = t; t.b = t`
/// duplica el trabajo en cada nivel (2^32 nodos con 32 niveles), y eso corre en Rust, donde el
/// reloj del plugin no corta.
const MAX_NODES: usize = 20_000;

/// El recorrido de una conversión: cuántos valores lleva y qué tablas están abiertas (ciclos).
#[derive(Default)]
struct Walk {
    nodes: usize,
    open: Vec<*const std::ffi::c_void>,
    overflow: bool,
}

/// Un valor de Lua como TOML. `nil`, funciones y demás no representables → `None`. Las tablas
/// que se contienen a sí mismas se cortan en el ciclo; pasado [`MAX_NODES`] da `None`.
pub fn lua_to_toml(v: &Value) -> Option<toml::Value> {
    let mut w = Walk::default();
    let r = lua_to_toml_depth(v, 0, &mut w);
    if w.overflow { None } else { r }
}

fn lua_to_toml_depth(v: &Value, depth: usize, w: &mut Walk) -> Option<toml::Value> {
    if depth > MAX_DEPTH || w.overflow {
        return None;
    }
    w.nodes += 1;
    if w.nodes > MAX_NODES {
        w.overflow = true;
        return None;
    }
    if let Value::Table(t) = v {
        let ptr = t.to_pointer();
        if w.open.contains(&ptr) {
            return None;
        }
        w.open.push(ptr);
        let r = lua_table_to_toml(t, depth, w);
        w.open.pop();
        return r;
    }
    Some(match v {
        Value::Boolean(b) => toml::Value::Boolean(*b),
        Value::Integer(i) => toml::Value::Integer(*i),
        Value::Number(n) => {
            if n.fract() == 0.0 && n.abs() < 9.0e15 {
                toml::Value::Integer(*n as i64)
            } else {
                toml::Value::Float(*n)
            }
        }
        Value::String(s) => match s.to_str() {
            Ok(u) => toml::Value::String(u.to_string()),
            // Rutas que no son UTF-8: el formato de `ActionArgs::set_path`.
            Err(_) => toml::Value::Array(s.as_bytes().iter().map(|&b| toml::Value::Integer(b as i64)).collect()),
        },
        _ => return None,
    })
}

fn lua_table_to_toml(t: &Table, depth: usize, w: &mut Walk) -> Option<toml::Value> {
    Some({
        {
            let n = t.raw_len();
            let mut count = 0usize;
            let mut all_seq = true;
            for (k, _) in t.pairs::<Value, Value>().flatten() {
                count += 1;
                match k {
                    Value::Integer(i) if i >= 1 && (i as usize) <= n => {}
                    Value::Number(f) if f.fract() == 0.0 && f >= 1.0 && (f as usize) <= n => {}
                    _ => all_seq = false,
                }
            }
            if all_seq && count == n && n > 0 {
                toml::Value::Array(
                    t.sequence_values::<Value>()
                        .flatten()
                        .filter_map(|x| lua_to_toml_depth(&x, depth + 1, w))
                        .collect(),
                )
            } else {
                let mut tab = toml::Table::new();
                for (k, val) in t.pairs::<Value, Value>().flatten() {
                    let key = match &k {
                        Value::String(s) => s.to_string_lossy(),
                        Value::Integer(i) => i.to_string(),
                        Value::Number(f) => f.to_string(),
                        _ => continue,
                    };
                    if let Some(x) = lua_to_toml_depth(&val, depth + 1, w) {
                        tab.insert(key, x);
                    }
                }
                toml::Value::Table(tab)
            }
        }
    })
}

pub fn toml_to_lua(lua: &Lua, v: &toml::Value) -> mlua::Result<Value> {
    Ok(match v {
        toml::Value::String(s) => Value::String(lua.create_string(s)?),
        toml::Value::Integer(i) => Value::Integer(*i),
        toml::Value::Float(f) => Value::Number(*f),
        toml::Value::Boolean(b) => Value::Boolean(*b),
        toml::Value::Datetime(d) => Value::String(lua.create_string(d.to_string())?),
        toml::Value::Array(a) => {
            let t = lua.create_table()?;
            for (i, x) in a.iter().enumerate() {
                t.raw_set(i + 1, toml_to_lua(lua, x)?)?;
            }
            Value::Table(t)
        }
        toml::Value::Table(tab) => Value::Table(toml_table_to_lua(lua, tab)?),
    })
}

pub fn toml_table_to_lua(lua: &Lua, tab: &toml::Table) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    for (k, x) in tab {
        t.raw_set(k.as_str(), toml_to_lua(lua, x)?)?;
    }
    Ok(t)
}

/// Una tabla de Lua (o `nil`) como argumentos de acción.
pub fn lua_to_args(v: &Value) -> mlua::Result<ActionArgs> {
    match v {
        Value::Nil => Ok(ActionArgs::new()),
        Value::Table(t) if t.raw_len() == 0 => match lua_to_toml(v) {
            Some(toml::Value::Table(tab)) => Ok(ActionArgs(tab)),
            Some(_) => Ok(ActionArgs::new()),
            None => Err(mlua::Error::runtime(fill(
                tr("the arguments have more than {n} values"),
                &[("n", &MAX_NODES.to_string())],
            ))),
        },
        _ => Err(mlua::Error::runtime(tr("the arguments must be a table with string keys"))),
    }
}

// ---------------------------------------------------------------- previews

/// Lo que devuelve un `render` (o lo que se pasa a `nido.preview.update`). `nil` → `None`.
pub fn preview_from_lua(v: &Value) -> Result<Option<PreviewContent>, String> {
    let t = match v {
        Value::Nil => return Ok(None),
        Value::String(s) => {
            return Ok(Some(PreviewContent::Text { text: Arc::from(s.to_string_lossy()), language: None }));
        }
        Value::Table(t) => t,
        _ => return Err(tr("a preview must return a table, a string or nil").into()),
    };
    let kind: Option<String> = t.get("kind").map_err(|e| e.to_string())?;
    let text = || -> Result<String, String> {
        Ok(t.get::<Option<mlua::LuaString>>("text")
            .map_err(|e| e.to_string())?
            .map(|s| s.to_string_lossy())
            .unwrap_or_default())
    };
    Ok(Some(match kind.as_deref() {
        Some("text") => PreviewContent::Text {
            text: Arc::from(text()?),
            language: t.get::<Option<String>>("language").map_err(|e| e.to_string())?,
        },
        Some("image") => {
            let p: Option<mlua::LuaString> = t.get("path").map_err(|e| e.to_string())?;
            match p {
                Some(p) => PreviewContent::ImagePath(lua_path(&p)),
                None => return Err(tr("image preview without `path`").into()),
            }
        }
        Some("pending") => PreviewContent::Pending,
        Some("empty") => PreviewContent::Empty,
        Some("error") => PreviewContent::Error(text()?),
        Some("table") => {
            let rows: Option<Table> = t.get("rows").map_err(|e| e.to_string())?;
            let mut out = vec![];
            for row in rows.iter().flat_map(|r| r.sequence_values::<Table>()) {
                let row = row.map_err(|e| e.to_string())?;
                let cell = |i: usize| -> String {
                    match row.get::<Value>(i) {
                        Ok(Value::String(s)) => s.to_string_lossy(),
                        Ok(Value::Nil) | Err(_) => String::new(),
                        Ok(v) => v.to_string().unwrap_or_default(),
                    }
                };
                out.push((cell(1), cell(2)));
            }
            PreviewContent::Table { rows: out }
        }
        Some(k) => return Err(fill(tr("unknown preview kind: {k}"), &[("k", &format!("{k:?}"))])),
        None => return Err(tr("the preview is missing `kind`").into()),
    }))
}

/// El valor de una columna como texto. `nil` (o algo que no se puede mostrar) → `None`.
pub fn column_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.to_string_lossy()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Number(n) if n.fract() == 0.0 && n.abs() < 9.0e15 => Some((*n as i64).to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}
