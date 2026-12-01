//! De un `Modal` del estado al [`Dialog`] que lo muestra.
//!
//! Todo lo que el diálogo necesita está en el `State` (que se lee, nunca se escribe) o en
//! [`Extras`]: las respuestas de los servicios que **no** pasan por el estado (`Event::DirSize`
//! y `Event::Apps`), que el binario guarda y entrega aquí.
//!
//! Los botones devuelven acciones de `nido-actions`, con los argumentos que ellas esperan:
//! `ops.rename { name }`, `ops.answer_conflict { job, answer, all }`, `ops.drop { action }`,
//! `ops.compress { dest }`, `dev.unlock { passphrase }`, `open.with { app }`… Todas cierran su
//! propio diálogo; las que solo cierran usan `win.escape`.

use super::dialog::{Act, BtnStyle, Dialog, DialogButton, ListItem, Live, Role, Section, Tone, Values, escape};
use super::{fmt, names};
use crate::Cx;
use crate::controls::chord_label;
use crate::list::{human_size, kind_cell};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::config::InputContext;
use nido_core::entry::Entry;
use nido_core::event::AppInfo;
use nido_core::ids::{AppId, DeviceId, EntryId, JobId, PaneId};
use nido_core::state::{Modal, Pane};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// El resultado de `Command::DirSize`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirSizeInfo {
    pub bytes: u64,
    pub files: u64,
    pub dirs: u64,
    /// Ya terminó de contar (mientras no, los números siguen subiendo).
    pub done: bool,
}

/// Lo que llega por eventos y no está en el `State`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extras {
    pub dir_size: Option<DirSizeInfo>,
    pub apps: Option<Vec<AppInfo>>,
    pub default_app: Option<AppId>,
}

/// Las extensiones de `ops.compress` en el orden en que se ofrecen.
pub const FORMATS: [&str; 7] = ["zip", "7z", "tar.gz", "tar.xz", "tar.zst", "tar.bz2", "tar"];

fn act(id: &'static str, args: ActionArgs) -> Act {
    (ActionId::new(id), args)
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned())
}

fn pane_arg(a: ActionArgs, pane: PaneId) -> ActionArgs {
    a.with("pane", ActionArgs::id_value(pane.0))
}

/// Una lista corta de nombres: los primeros `max` y `… y N más`.
fn name_list(paths: &[PathBuf], max: usize) -> String {
    let mut s: Vec<String> = paths.iter().take(max).map(|p| format!("• {}", file_name(p))).collect();
    if paths.len() > max {
        s.push(format!("… y {} más", paths.len() - max));
    }
    s.join("\n")
}

/// La entrada con esta ruta en cualquier panel (el listado ya cargado: sin E/S).
fn find_entry<'a>(cx: &'a Cx, p: &Path) -> Option<&'a Entry> {
    cx.state.panes().find_map(|pane| pane.listing.by_path(p))
}

fn exists_in(cx: &Cx, pane: PaneId, dir: &Path, name: &str) -> bool {
    cx.state.pane(pane).is_some_and(|p| p.listing.by_path(&dir.join(name)).is_some())
}

fn pane_dir(p: Option<&Pane>) -> Option<PathBuf> {
    p.and_then(|p| p.location.path().map(Path::to_path_buf))
}

/// Construye el diálogo de un `Modal`.
pub fn build(modal: &Modal, cx: &mut Cx, ex: &Extras) -> Dialog {
    let d = match modal {
        Modal::Rename { pane, entry } => rename(cx, *pane, *entry),
        Modal::RenameMany { pane, entries } => rename_many(cx, *pane, entries),
        Modal::NewFolder { pane } => new_item(cx, *pane, true),
        Modal::NewFile { pane } => new_item(cx, *pane, false),
        Modal::Conflict { job, src, dst, both_dirs } => conflict(cx, *job, src, dst, *both_dirs),
        Modal::ConfirmDelete { paths } => confirm_delete(paths),
        Modal::ConfirmTrash { paths } => confirm_trash(paths),
        Modal::ConfirmEmptyTrash => confirm_empty_trash(),
        Modal::ConfirmOverwrite { paths } => confirm_overwrite(paths),
        Modal::Properties { paths, .. } => properties(cx, paths, ex),
        Modal::OpenWith { paths, mime, .. } => open_with(paths, mime, ex),
        Modal::ConnectServer => connect_server(),
        Modal::RenameSidebar { place, url } => rename_sidebar(cx, *place, url.as_deref()),
        Modal::Password { device, error } => password(cx, *device, error.as_deref()),
        Modal::VaultPassword { cipher, error, .. } => vault_password(cipher, error.as_deref()),
        Modal::VaultNew { cipher, error, .. } => vault_new(cipher.is_some(), error.as_deref()),
        Modal::Error { text } => error(text),
        Modal::Compress { pane, paths } => compress(cx, *pane, paths),
        Modal::DropAsk { pane, dest, paths } => drop_ask(*pane, dest, paths),
        Modal::Help => help(cx),
        Modal::Palette => palette(cx),
    };
    d.done()
}

// ------------------------------------------------------------------ renombrar y crear

fn rename(cx: &Cx, pane: PaneId, entry: EntryId) -> Dialog {
    let found = cx.state.pane(pane).and_then(|p| p.entry(entry));
    let (name, is_dir, dir) = match found {
        Some(e) => (e.name_lossy().into_owned(), e.is_dir_like(), e.path.parent().map(Path::to_path_buf)),
        None => (String::new(), false, None),
    };
    let stem = names::stem_len(&name, is_dir);
    let old = name.clone();
    let mut d = Dialog::new(if is_dir { "Renombrar carpeta" } else { "Renombrar" })
        .text(format!("Nuevo nombre para «{name}»"), Tone::Dim)
        .field("Nombre", &name, "")
        .live(0, move |v: &Values, cx: &Cx| {
            let n = &v.fields[0];
            let mut l = Live::default();
            if let Some(p) = names::name_problem(n) {
                l.error = Some(p.into());
            } else if *n != old && dir.as_ref().is_some_and(|d| exists_in(cx, pane, d, n)) {
                l.error = Some(format!("Ya existe «{n}» en esta carpeta"));
            } else if n.starts_with('.') && !old.starts_with('.') {
                l.note = Some("Un nombre que empieza con punto queda oculto".into());
            }
            l
        })
        .button(
            DialogButton::new("Renombrar", BtnStyle::Primary, Role::Default, move |v| {
                vec![act(
                    "ops.rename",
                    pane_arg(ActionArgs::new(), pane)
                        .with("entry", ActionArgs::id_value(entry.0))
                        .with("name", v.fields[0].clone()),
                )]
            })
            .needs_valid(),
        )
        .button(DialogButton::close("Cancelar"));
    // Se selecciona solo el nombre: la extensión queda fuera para no perderla al escribir.
    if let Some(tf) = d.field_mut(0) {
        tf.set_selection(0..stem);
    }
    d
}

fn rename_many(cx: &Cx, pane: PaneId, entries: &[EntryId]) -> Dialog {
    let items: Vec<(String, bool)> = entries
        .iter()
        .filter_map(|id| cx.state.pane(pane).and_then(|p| p.entry(*id)))
        .map(|e| (e.name_lossy().into_owned(), e.is_dir_like()))
        .collect();
    let dir = pane_dir(cx.state.pane(pane));
    let ids: Vec<i64> = entries.iter().map(|e| e.0 as i64).collect();
    let n = items.len();
    let olds: Vec<String> = items.iter().map(|(n, _)| n.clone()).collect();
    let compute = std::rc::Rc::new(move |v: &Values| -> Result<Vec<String>, String> {
        if v.fields[0].trim().is_empty() {
            return Err(String::new());
        }
        let start: u64 = v.fields[1].trim().parse().map_err(|_| "El número inicial no es válido".to_string())?;
        let pattern = names::simple_pattern(&v.fields[0]);
        Ok(items
            .iter()
            .enumerate()
            .map(|(i, (name, is_dir))| names::expand(&pattern, name, *is_dir, start + i as u64))
            .collect())
    });
    let c1 = compute.clone();
    Dialog::new("Renombrar varios")
        .width(500.0)
        .text(format!("Renombrar {}", names::count_label(n)), Tone::Dim)
        .field("Nombre nuevo", "", "vacaciones")
        .field("Empezar a contar en", "1", "")
        .live(n.min(6), move |v: &Values, cx: &Cx| {
            let mut l = Live::default();
            let new = match c1(v) {
                Ok(n) => n,
                Err(e) => {
                    l.error = Some(e);
                    return l;
                }
            };
            l.preview = olds.iter().zip(&new).take(6).map(|(a, b)| (a.clone(), b.clone())).collect();
            for name in &new {
                if let Some(p) = names::name_problem(name) {
                    l.error = Some(p.into());
                    return l;
                }
            }
            let mut seen = std::collections::HashSet::new();
            for name in &new {
                if !seen.insert(name.as_str()) {
                    l.error = Some(format!("«{name}» quedaría repetido"));
                    return l;
                }
            }
            if let Some(d) = &dir {
                for name in &new {
                    if !olds.contains(name) && exists_in(cx, pane, d, name) {
                        l.error = Some(format!("Ya existe «{name}» en esta carpeta"));
                        return l;
                    }
                }
            }
            const HINT: &str = "Se numeran solos y conservan su extensión. # marca dónde va el número (## = 01). \
                                Avanzado: {name} {ext} {n}";
            l.note = Some(if olds.len() > 6 { format!("… y {} más. {HINT}", olds.len() - 6) } else { HINT.into() });
            l
        })
        .button(
            DialogButton::new("Renombrar", BtnStyle::Primary, Role::Default, move |v| match compute(v) {
                Ok(names) => vec![act(
                    "ops.rename_many",
                    pane_arg(ActionArgs::new(), pane).with("entries", ids.clone()).with("names", names),
                )],
                Err(_) => vec![],
            })
            .needs_valid(),
        )
        .button(DialogButton::close("Cancelar"))
}

fn new_item(cx: &Cx, pane: PaneId, folder: bool) -> Dialog {
    let dir = pane_dir(cx.state.pane(pane));
    let base = if folder { "Carpeta nueva" } else { "Archivo nuevo.txt" };
    let name = match &dir {
        Some(d) => names::unique_name(base, folder, |n| exists_in(cx, pane, d, n)),
        None => base.to_string(),
    };
    let stem = names::stem_len(&name, folder);
    let id = if folder { "ops.mkdir" } else { "ops.touch" };
    let mut d = Dialog::new(if folder { "Carpeta nueva" } else { "Archivo nuevo" })
        .field("Nombre", &name, "")
        .live(0, move |v: &Values, cx: &Cx| {
            let n = &v.fields[0];
            let mut l = Live::default();
            if let Some(p) = names::name_problem(n) {
                l.error = Some(p.into());
            } else if dir.as_ref().is_some_and(|d| exists_in(cx, pane, d, n)) {
                l.error = Some(format!("Ya existe «{n}» en esta carpeta"));
            }
            l
        })
        .button(
            DialogButton::new("Crear", BtnStyle::Primary, Role::Default, move |v| {
                vec![(ActionId::new(id), pane_arg(ActionArgs::new(), pane).with("name", v.fields[0].clone()))]
            })
            .needs_valid(),
        )
        .button(DialogButton::close("Cancelar"));
    if let Some(tf) = d.field_mut(0) {
        tf.set_selection(0..stem);
    }
    d
}

// ------------------------------------------------------------------ conflicto

fn entry_info(e: &Entry) -> String {
    let mut parts = vec![];
    if !e.is_dir_like()
        && let Some(s) = e.size
    {
        parts.push(human_size(s));
    }
    if let Some(t) = e.mtime {
        parts.push(fmt::date(t));
    }
    parts.join(" · ")
}

fn conflict(cx: &Cx, job: JobId, src: &Path, dst: &Path, both_dirs: bool) -> Dialog {
    let name = file_name(dst);
    let parent = dst.parent().map(Path::to_path_buf);
    let mut rows = vec![("Origen".to_string(), src.to_string_lossy().into_owned())];
    if let Some(e) = find_entry(cx, src) {
        let i = entry_info(e);
        if !i.is_empty() {
            rows.push(("".into(), i));
        }
    }
    rows.push(("Destino".into(), dst.to_string_lossy().into_owned()));
    if let Some(e) = find_entry(cx, dst) {
        let i = entry_info(e);
        if !i.is_empty() {
            rows.push(("".into(), i));
        }
    }
    let taken =
        |n: &str| parent.as_ref().is_some_and(|d| cx.state.panes().any(|p| p.listing.by_path(&d.join(n)).is_some()));
    let suggestion = names::unique_name(&name, both_dirs, taken);
    let suggestion = if suggestion == name { format!("{name} (2)") } else { suggestion };
    let existing = name.clone();
    let answer = move |what: &'static str| {
        move |v: &Values| {
            vec![act(
                "ops.answer_conflict",
                ActionArgs::new()
                    .with("job", job.0 as i64)
                    .with("answer", what)
                    .with("all", v.checks.first().copied().unwrap_or(false)),
            )]
        }
    };
    let mut d = Dialog::new(if both_dirs { "La carpeta ya existe" } else { "El archivo ya existe" })
        .width(560.0)
        .text(format!("«{name}» ya existe en el destino."), Tone::Bold)
        .rows(rows)
        .field("O guardar con otro nombre", &suggestion, "")
        .check("Aplicar a todos los conflictos de este trabajo", false)
        .live(0, move |v: &Values, cx: &Cx| {
            let n = &v.fields[0];
            let mut l = Live::default();
            if let Some(p) = names::name_problem(n) {
                l.error = Some(p.into());
            } else if *n == existing {
                l.error = Some("Ese es el nombre que ya existe".into());
            } else if parent.as_ref().is_some_and(|d| cx.state.panes().any(|p| p.listing.by_path(&d.join(n)).is_some()))
            {
                l.error = Some(format!("Ya existe «{n}» en el destino"));
            }
            l
        })
        .button(DialogButton::new("Reemplazar", BtnStyle::Danger, Role::None, answer("replace")))
        .button(DialogButton::new("Saltar", BtnStyle::Normal, Role::None, answer("skip")))
        .button(DialogButton::new("Mantener ambos", BtnStyle::Primary, Role::Default, answer("keep_both")));
    if both_dirs {
        d = d.button(DialogButton::new("Fusionar", BtnStyle::Normal, Role::None, answer("merge")));
    }
    d = d
        .button(
            DialogButton::new("Renombrar", BtnStyle::Normal, Role::Edited, move |v| {
                vec![act(
                    "ops.answer_conflict",
                    ActionArgs::new()
                        .with("job", job.0 as i64)
                        .with("answer", "rename")
                        // Un nombre concreto no sirve para "todos": se aplicaría a cada conflicto.
                        .with("name", v.fields[0].clone()),
                )]
            })
            .needs_valid(),
        )
        .button(DialogButton::new("Cancelar trabajo", BtnStyle::Normal, Role::Cancel, |_| vec![escape()]));
    if let Some(tf) = d.field_mut(0) {
        let stem = names::stem_len(&suggestion, both_dirs);
        tf.set_selection(0..stem);
    }
    d
}

// ------------------------------------------------------------------ confirmaciones

fn confirm_delete(paths: &[PathBuf]) -> Dialog {
    let p = paths.to_vec();
    Dialog::new("Borrar para siempre")
        .text(format!("¿Borrar {} para siempre? No se puede deshacer.", names::count_label(paths.len())), Tone::Normal)
        .text(name_list(paths, 5), Tone::Dim)
        .button(DialogButton::new("Borrar", BtnStyle::Danger, Role::Default, move |_| {
            vec![act("ops.delete", ActionArgs::new().set_paths("paths", &p).with("confirmed", true))]
        }))
        .button(DialogButton::close("Cancelar"))
}

fn confirm_trash(paths: &[PathBuf]) -> Dialog {
    let p = paths.to_vec();
    Dialog::new("Mover a la papelera")
        .text(format!("¿Mover {} a la papelera?", names::count_label(paths.len())), Tone::Normal)
        .text(name_list(paths, 5), Tone::Dim)
        .button(DialogButton::new("Mover a la papelera", BtnStyle::Primary, Role::Default, move |_| {
            vec![act("ops.trash", ActionArgs::new().set_paths("paths", &p).with("confirmed", true))]
        }))
        .button(DialogButton::close("Cancelar"))
}

fn confirm_empty_trash() -> Dialog {
    Dialog::new("Vaciar la papelera")
        .text("Todo lo que hay en la papelera se borrará para siempre. No se puede deshacer.", Tone::Normal)
        .button(DialogButton::new("Vaciar la papelera", BtnStyle::Danger, Role::Default, |_| {
            vec![act("ops.empty_trash", ActionArgs::new().with("confirmed", true))]
        }))
        .button(DialogButton::close("Cancelar"))
}

fn confirm_overwrite(paths: &[PathBuf]) -> Dialog {
    let target = paths.first().cloned().unwrap_or_default();
    let name = file_name(&target);
    Dialog::new("El archivo ya existe")
        .text(format!("«{name}» ya existe. ¿Quieres reemplazarlo?"), Tone::Normal)
        .text(target.to_string_lossy().into_owned(), Tone::Dim)
        .button(DialogButton::new("Reemplazar", BtnStyle::Danger, Role::Default, move |_| {
            vec![act(
                "pick.accept",
                ActionArgs::new().with("name", target.to_string_lossy().into_owned()).with("confirmed", true),
            )]
        }))
        .button(DialogButton::close("Cancelar"))
}

// ------------------------------------------------------------------ propiedades y abrir con

fn properties(cx: &Cx, paths: &[PathBuf], ex: &Extras) -> Dialog {
    let ds = ex.dir_size.as_ref();
    let counting = |ds: &DirSizeInfo| {
        let mut s = format!("{} ({} bytes)", human_size(ds.bytes), group_digits(ds.bytes));
        if ds.files + ds.dirs > 0 {
            s.push_str(&format!(" · {} archivos, {} carpetas", ds.files, ds.dirs));
        }
        if !ds.done {
            s.push_str(" …");
        }
        s
    };
    let mut rows: Vec<(String, String)> = vec![];
    let mut mime_for_open: Option<String> = None;
    let title;
    if let [one] = paths {
        let e = find_entry(cx, one);
        title = file_name(one);
        rows.push(("Nombre".into(), file_name(one)));
        rows.push(("Ubicación".into(), one.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()));
        if let Some(e) = e {
            let kind = kind_cell(e);
            match &e.mime {
                Some(m) => rows.push(("Tipo".into(), format!("{kind} ({})", m.0))),
                None => rows.push(("Tipo".into(), kind)),
            }
            mime_for_open = e.mime.as_ref().map(|m| m.0.clone());
            if let nido_core::entry::EntryKind::Symlink { target, .. } = &e.kind {
                rows.push(("Apunta a".into(), target.to_string_lossy().into_owned()));
            }
            let size = if e.is_dir_like() {
                ds.map(counting).unwrap_or_else(|| "Calculando…".into())
            } else {
                match e.size {
                    Some(s) => format!("{} ({} bytes)", human_size(s), group_digits(s)),
                    None => "Desconocido".into(),
                }
            };
            rows.push(("Tamaño".into(), size));
            if let Some(t) = e.mtime {
                rows.push(("Modificado".into(), fmt::date(t)));
            }
            rows.push(("Permisos".into(), fmt::perms(e.mode)));
            if let Some(t) = &e.trash {
                rows.push(("Estaba en".into(), t.original.to_string_lossy().into_owned()));
                if let Some(d) = t.deleted {
                    rows.push(("Borrado".into(), fmt::date(d)));
                }
            }
        } else {
            rows.push(("Tamaño".into(), ds.map(counting).unwrap_or_else(|| "Calculando…".into())));
        }
    } else {
        title = names::count_label(paths.len());
        rows.push(("Elementos".into(), names::count_label(paths.len())));
        let parents: Vec<&Path> = paths.iter().filter_map(|p| p.parent()).collect();
        if let Some(first) = parents.first()
            && parents.iter().all(|p| p == first)
        {
            rows.push(("Ubicación".into(), first.to_string_lossy().into_owned()));
        }
        rows.push(("Tamaño total".into(), ds.map(counting).unwrap_or_else(|| "Calculando…".into())));
    }
    let p = paths.to_vec();
    let mut open_args = ActionArgs::new().set_paths("paths", &p);
    if let Some(m) = mime_for_open {
        open_args = open_args.with("mime", m);
    }
    Dialog::new(&format!("Propiedades de {title}"))
        .width(520.0)
        .rows(rows)
        .button(DialogButton::new("Abrir con…", BtnStyle::Normal, Role::None, move |_| {
            vec![escape(), act("open.with_dialog", open_args.clone())]
        }))
        .button(DialogButton::new("Cerrar", BtnStyle::Primary, Role::Default, |_| vec![escape()]))
}

/// `1 234 567`.
fn group_digits(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('\u{a0}');
        }
        out.push(c);
    }
    out
}

fn open_with(paths: &[PathBuf], mime: &str, ex: &Extras) -> Dialog {
    let apps = ex.apps.clone();
    let items: Vec<ListItem> = apps
        .iter()
        .flatten()
        .map(|a| ListItem {
            label: a.name.clone(),
            detail: (ex.default_app.as_ref() == Some(&a.id)).then(|| "predeterminada".to_string()),
            icon: a.icon.clone(),
        })
        .collect();
    let ids: Vec<String> = apps.iter().flatten().map(|a| a.id.0.clone()).collect();
    let selected = ex.default_app.as_ref().and_then(|d| apps.iter().flatten().position(|a| &a.id == d)).unwrap_or(0);
    let waiting = apps.is_none();
    let none = !waiting && ids.is_empty();
    let p = paths.to_vec();
    let known_mime = mime != "*" && !mime.is_empty();
    let mut d = Dialog::new("Abrir con")
        .width(460.0)
        .text(format!("Elige con qué abrir {}", names::count_label(paths.len())), Tone::Dim)
        .list(
            items,
            selected,
            7,
            if waiting { "Buscando aplicaciones…" } else { "No hay aplicaciones para este tipo" },
        );
    if known_mime {
        d = d.check("Usarla siempre para este tipo de archivo", false);
    }
    d.live(0, move |_, _| Live { error: (waiting || none).then(String::new), ..Default::default() })
        .button(
            DialogButton::new("Abrir", BtnStyle::Primary, Role::Default, move |v| {
                let Some(app) = ids.get(v.item) else { return vec![] };
                vec![act(
                    "open.with",
                    ActionArgs::new()
                        .set_paths("paths", &p)
                        .with("app", app.clone())
                        .with("set_default", v.checks.first().copied().unwrap_or(false)),
                )]
            })
            .needs_valid(),
        )
        .button(DialogButton::close("Cancelar"))
}

// ------------------------------------------------------------------ red, contraseña, errores

fn connect_server() -> Dialog {
    Dialog::new("Conectar a un servidor")
        .width(480.0)
        .text("Escribe la dirección del recurso.", Tone::Dim)
        .field("Dirección", "", "smb://servidor/recurso")
        .text(
            "Ejemplos: smb://servidor/recurso · sftp://usuario@equipo/ruta · ftp://servidor · dav://servidor/ruta",
            Tone::Dim,
        )
        .live(0, |v: &Values, _: &Cx| {
            let u = v.fields[0].trim();
            let mut l = Live::default();
            if u.is_empty() {
                l.error = Some(String::new());
            } else if !u.contains("://") || u.starts_with("://") || u.ends_with("://") {
                l.error = Some("Debe tener la forma esquema://servidor/ruta".into());
            }
            l
        })
        .button(
            DialogButton::new("Conectar", BtnStyle::Primary, Role::Default, |v| {
                vec![act("dev.connect", ActionArgs::new().with("url", v.fields[0].trim().to_string()))]
            })
            .needs_valid(),
        )
        .button(DialogButton::close("Cancelar"))
}

/// «Cambiar nombre» de un lugar o de un servidor de la barra lateral.
fn rename_sidebar(cx: &Cx, place: Option<usize>, url: Option<&str>) -> Dialog {
    let cfg = &cx.state.config;
    let (title, now, args) = match (place.and_then(|i| cfg.places.get(i).map(|p| (i, p))), url) {
        (Some((i, p)), _) => ("Cambiar nombre del lugar", p.label.clone(), ActionArgs::new().with("place", i as i64)),
        (None, Some(u)) => {
            let system = cx
                .state
                .devices
                .iter()
                .find(|d| d.url.as_deref() == Some(u))
                .map(|d| d.label.clone())
                .unwrap_or_else(|| u.to_string());
            let now = cfg.server_names.get(u).cloned().unwrap_or(system);
            ("Cambiar nombre del servidor", now, ActionArgs::new().with("url", u.to_string()))
        }
        (None, None) => ("Cambiar nombre", String::new(), ActionArgs::new()),
    };
    let is_server = place.is_none();
    let mut d = Dialog::new(title).text(format!("Nuevo nombre para «{now}»"), Tone::Dim);
    if let Some(u) = url.filter(|_| is_server) {
        d = d.text(u, Tone::Dim);
    }
    let mut d = d
        .field("Nombre", &now, "")
        .live(0, move |v: &Values, _: &Cx| {
            let mut l = Live::default();
            if v.fields[0].trim().is_empty() {
                if is_server {
                    l.note = Some("Vacío: vuelve al nombre de siempre".into());
                } else {
                    l.error = Some(String::new());
                }
            }
            l
        })
        .button(
            DialogButton::new("Cambiar", BtnStyle::Primary, Role::Default, move |v| {
                vec![act("sidebar.set_name", args.clone().with("name", v.fields[0].trim().to_string()))]
            })
            .needs_valid(),
        )
        .button(DialogButton::close("Cancelar"));
    // Todo seleccionado: escribir reemplaza el nombre.
    if let Some(tf) = d.field_mut(0) {
        tf.select_all();
    }
    d
}

fn password(cx: &Cx, device: DeviceId, error: Option<&str>) -> Dialog {
    let label = cx.state.devices.iter().find(|d| d.id == device).map(|d| d.label.clone());
    let mut d = Dialog::new("Contraseña del disco").text(
        match &label {
            Some(l) => format!("«{l}» está cifrado. Escribe la contraseña para desbloquearlo."),
            None => "El disco está cifrado. Escribe la contraseña para desbloquearlo.".to_string(),
        },
        Tone::Normal,
    );
    if let Some(e) = error {
        d = d.text(e, Tone::Danger);
    }
    d.secret("Contraseña")
        .live(0, |v: &Values, _: &Cx| Live { error: v.fields[0].is_empty().then(String::new), ..Default::default() })
        .button(
            DialogButton::new("Desbloquear", BtnStyle::Primary, Role::Default, move |v| {
                vec![act(
                    "dev.unlock",
                    ActionArgs::new()
                        .with("device", ActionArgs::id_value(device.0))
                        .with("passphrase", v.fields[0].clone()),
                )]
            })
            .needs_valid(),
        )
        .button(DialogButton::close("Cancelar"))
}

fn vault_password(cipher: &Path, error: Option<&str>) -> Dialog {
    let mut d = Dialog::new("Bóveda cifrada")
        .text(format!("«{}» está cifrada. Escribe la contraseña para abrirla.", file_name(cipher)), Tone::Normal);
    if let Some(e) = error {
        d = d.text(e, Tone::Danger);
    }
    d.secret("Contraseña")
        .live(0, |v: &Values, _: &Cx| Live { error: v.fields[0].is_empty().then(String::new), ..Default::default() })
        .button(
            DialogButton::new("Abrir", BtnStyle::Primary, Role::Default, move |v| {
                vec![act("vault.unlock", ActionArgs::new().with("passphrase", v.fields[0].clone()))]
            })
            .needs_valid(),
        )
        .button(DialogButton::close("Cancelar"))
}

/// Las bóvedas: el contenido y los nombres quedan cifrados en disco; sin la contraseña no hay
/// forma de recuperarlos, así que se pide dos veces.
fn vault_new(working: bool, error: Option<&str>) -> Dialog {
    let mut d = Dialog::new("Bóveda cifrada nueva").text(
        "Lo que guardes adentro queda cifrado. Si olvidas la contraseña, no hay forma de recuperarlo.",
        Tone::Dim,
    );
    if working {
        d = d.text("Creando la bóveda…", Tone::Normal);
    }
    if let Some(e) = error {
        d = d.text(e, Tone::Danger);
    }
    d.field("Nombre", "Bóveda", "")
        .secret("Contraseña")
        .secret("Repetir la contraseña")
        .live(0, |v: &Values, _: &Cx| {
            let name = v.fields[0].trim();
            let error = if name.is_empty() || name.contains('/') || name == "." || name == ".." {
                Some(String::new())
            } else if v.fields[1].chars().count() < 8 {
                Some(if v.fields[1].is_empty() { String::new() } else { "Al menos 8 caracteres".into() })
            } else if v.fields[1] != v.fields[2] {
                Some(if v.fields[2].is_empty() { String::new() } else { "Las contraseñas no coinciden".into() })
            } else {
                None
            };
            Live { error, ..Default::default() }
        })
        .button(
            DialogButton::new("Crear", BtnStyle::Primary, Role::Default, move |v| {
                vec![act(
                    "vault.create",
                    ActionArgs::new()
                        .with("name", v.fields[0].trim().to_string())
                        .with("passphrase", v.fields[1].clone()),
                )]
            })
            .needs_valid(),
        )
        .button(DialogButton::close("Cancelar"))
}

fn error(text: &str) -> Dialog {
    Dialog::new("Error").text(text, Tone::Normal).button(DialogButton::new(
        "Aceptar",
        BtnStyle::Primary,
        Role::Default,
        |_| vec![escape()],
    ))
}

// ------------------------------------------------------------------ comprimir y soltar

fn compress(cx: &Cx, pane: PaneId, paths: &[PathBuf]) -> Dialog {
    let dir = pane_dir(cx.state.pane(pane)).or_else(|| paths.first().and_then(|p| p.parent().map(Path::to_path_buf)));
    let base = match paths {
        [one] => {
            let n = file_name(one);
            let is_dir = find_entry(cx, one).is_some_and(|e| e.is_dir_like());
            n[..names::stem_len(&n, is_dir)].to_string()
        }
        _ => dir.as_ref().map(|d| file_name(d)).filter(|n| !n.is_empty()).unwrap_or_else(|| "archivo".into()),
    };
    let p = paths.to_vec();
    let dir2 = dir.clone();
    let dest_of = move |v: &Values| -> Option<PathBuf> {
        let ext = FORMATS.get(v.choice)?;
        Some(dir2.clone()?.join(format!("{}.{ext}", v.fields[0])))
    };
    let dest2 = dest_of.clone();
    let mut d = Dialog::new("Comprimir")
        .text(format!("Comprimir {} en un archivo", names::count_label(paths.len())), Tone::Dim)
        .field("Nombre", &base, "")
        .choice("Formato", FORMATS.iter().map(|f| format!(".{f}")).collect(), 0)
        .live(0, move |v: &Values, cx: &Cx| {
            let mut l = Live::default();
            let n = &v.fields[0];
            let full = format!("{n}.{}", FORMATS.get(v.choice).copied().unwrap_or("zip"));
            if let Some(p) = names::name_problem(n) {
                l.error = Some(p.into());
            } else if dest2(v).is_none() {
                l.error = Some("No se sabe dónde crear el archivo".into());
            } else if dir.as_ref().is_some_and(|d| exists_in(cx, pane, d, &full)) {
                l.error = Some(format!("Ya existe «{full}» en esta carpeta"));
            } else {
                l.note = Some(format!("Se creará «{full}»"));
            }
            l
        })
        .button(
            DialogButton::new("Comprimir", BtnStyle::Primary, Role::Default, move |v| {
                let Some(dest) = dest_of(v) else { return vec![] };
                vec![act(
                    "ops.compress",
                    pane_arg(ActionArgs::new(), pane).set_paths("paths", &p).set_path("dest", &dest),
                )]
            })
            .needs_valid(),
        )
        .button(DialogButton::close("Cancelar"));
    if let Some(tf) = d.field_mut(0) {
        tf.select_all();
    }
    d
}

fn drop_ask(pane: PaneId, dest: &Path, paths: &[PathBuf]) -> Dialog {
    let (p, to) = (paths.to_vec(), dest.to_path_buf());
    let choose = move |what: &'static str| {
        let (p, to) = (p.clone(), to.clone());
        move |_: &Values| {
            vec![act(
                "ops.drop",
                pane_arg(ActionArgs::new(), pane).set_paths("paths", &p).set_path("dest", &to).with("action", what),
            )]
        }
    };
    Dialog::new("Soltar aquí")
        .text(format!("¿Qué hacer con {} en «{}»?", names::count_label(paths.len()), file_name(dest)), Tone::Normal)
        .text(name_list(paths, 4), Tone::Dim)
        .button(DialogButton::new("Mover", BtnStyle::Normal, Role::None, choose("move")))
        .button(DialogButton::new("Copiar", BtnStyle::Primary, Role::Default, choose("copy")))
        .button(DialogButton::new("Enlazar", BtnStyle::Normal, Role::None, choose("link")))
        .button(DialogButton::close("Cancelar"))
}

// ------------------------------------------------------------------ ayuda

/// El grupo de una acción por el prefijo de su id, con su lugar en la lista.
fn group_of(id: &str) -> (usize, String) {
    let prefix = id.split('.').next().unwrap_or(id);
    let (n, name) = match prefix {
        "nav" => (0, "Navegar"),
        "sel" => (1, "Selección"),
        "ops" => (2, "Archivos"),
        "open" => (3, "Abrir"),
        "view" => (4, "Vista"),
        "tab" => (5, "Pestañas"),
        "pane" => (6, "Paneles"),
        "win" => (7, "Ventana"),
        "dev" => (8, "Dispositivos"),
        p if id.starts_with("plugin:") => return (10, format!("Plugin {}", p.trim_start_matches("plugin:"))),
        _ => return (9, "Otros".into()),
    };
    (n, name.into())
}

/// La paleta de comandos: todas las acciones que se pueden usar ahora, con su atajo. Se
/// escribe para filtrar, flechas para elegir y Enter para ejecutar.
fn palette(cx: &Cx) -> Dialog {
    let none = ActionArgs::new();
    let q = nido_core::action::Query { state: cx.state, window: cx.window, args: &none };
    let mut acts: Vec<(ListItem, ActionId)> = cx
        .actions
        .list()
        .into_iter()
        .filter(|i| i.in_palette && i.id.as_str() != "win.palette" && cx.actions.is_enabled(&i.id, &q))
        .map(|i| {
            let keys: Vec<String> = cx
                .keymap
                .keys
                .iter()
                .filter(|(_, b)| b.action == i.id && b.when == InputContext::List)
                .map(|(c, _)| chord_label(c))
                .collect();
            let detail = (!keys.is_empty()).then(|| keys.join("  ·  "));
            (ListItem { label: i.title, detail, icon: i.icon }, i.id)
        })
        .collect();
    acts.sort_by_key(|a| a.0.label.to_lowercase());
    let ids: Vec<ActionId> = acts.iter().map(|a| a.1.clone()).collect();
    let items: Vec<ListItem> = acts.into_iter().map(|a| a.0).collect();
    Dialog::new("Paleta de comandos")
        .width(520.0)
        .field("", "", "Escribe lo que quieres hacer…")
        .list(items, 0, 10, "Ninguna acción coincide")
        .filter_list(0)
        .live(0, |v, _| Live { error: (v.item == usize::MAX).then(String::new), ..Default::default() })
        .button(
            DialogButton::new("Ejecutar", BtnStyle::Primary, Role::Default, move |v| {
                let Some(id) = ids.get(v.item) else { return vec![] };
                vec![escape(), (id.clone(), ActionArgs::new())]
            })
            .needs_valid(),
        )
        .button(DialogButton::close("Cerrar"))
}

fn help(cx: &Cx) -> Dialog {
    let mut groups: BTreeMap<(usize, String), Vec<(String, String)>> = BTreeMap::new();
    for info in cx.actions.list() {
        let mut labels: Vec<String> = vec![];
        for (chord, b) in &cx.keymap.keys {
            if b.action == info.id && b.when == InputContext::List {
                let l = chord_label(chord);
                if !labels.contains(&l) {
                    labels.push(l);
                }
            }
        }
        if labels.is_empty() {
            continue;
        }
        groups.entry(group_of(info.id.as_str())).or_default().push((info.title, labels.join("  ·  ")));
    }
    let sections: Vec<Section> = groups.into_iter().map(|((_, heading), rows)| Section { heading, rows }).collect();
    Dialog::new("Atajos de teclado").width(560.0).sections(sections).button(DialogButton::new(
        "Cerrar",
        BtnStyle::Primary,
        Role::Default,
        |_| vec![escape()],
    ))
}
