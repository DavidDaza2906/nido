//! Piezas compartidas por todas las acciones: resolver el destino (panel, entradas, rutas),
//! navegar, abrir pestañas y ventanas, validar nombres.

use nido_core::State;
use nido_core::action::{ActionArgs, ActionError, ActionId, Ctx};
use nido_core::command::{Command, CommandSink, JobSpec};
use nido_core::config::expand_home;
use nido_core::entry::Entry;
use nido_core::i18n::{fill, tr};
use nido_core::ids::{EntryId, JobId, TabId};
use nido_core::location::Location;
use nido_core::sort::Sort;
use nido_core::state::{ListStatus, Modal, Pane, Panes, Tab, ViewMode, Window};
use std::path::PathBuf;

pub(crate) type R = Result<(), ActionError>;

pub(crate) fn bad(id: &'static str, arg: &str, why: &'static str) -> ActionError {
    ActionError::BadArgs { action: ActionId::new(id), arg: arg.into(), why: tr(why).into() }
}

pub(crate) fn no_pane(id: &'static str) -> ActionError {
    ActionError::Failed(fill(tr("{id}: there is no target pane"), &[("id", id)]))
}

/// Las entradas sobre las que actúa una acción, en este orden:
/// 1. `entries` (rectángulo elástico, arrastre);
/// 2. `entry` (la que estaba bajo el puntero): si ya está en la selección se actúa sobre toda
///    la selección (como cualquier explorador), si no, solo sobre ella;
/// 3. la selección, o la entrada del cursor si no hay selección.
pub(crate) fn item_entries<'a>(pane: &'a Pane, args: &ActionArgs) -> Vec<&'a Entry> {
    let ids = args.entries("entries");
    if !ids.is_empty() {
        return ids.into_iter().filter_map(|id| pane.entry(id)).collect();
    }
    if let Some(id) = args.entry("entry") {
        if pane.selection.ids.contains(&id) {
            return pane.selected();
        }
        return pane.entry(id).into_iter().collect();
    }
    pane.targets()
}

/// Igual que [`item_entries`] pero como rutas; además acepta `paths`/`path` explícitos (menús,
/// D-Bus, diálogos de confirmación que repiten lo que se iba a hacer).
pub(crate) fn item_paths(pane: &Pane, args: &ActionArgs) -> Vec<PathBuf> {
    let mut v = args.paths("paths");
    if v.is_empty()
        && let Some(p) = args.path("path")
    {
        v.push(p);
    }
    if !v.is_empty() {
        return v;
    }
    item_entries(pane, args).into_iter().map(|e| e.path.clone()).collect()
}

/// Las carpetas sobre las que actúa una acción de carpetas (color, fijar): `paths`/`path`
/// explícitos o, si no, las entradas de [`item_entries`] que son carpetas de una ubicación real.
pub(crate) fn dir_targets(pane: &Pane, args: &ActionArgs) -> Vec<PathBuf> {
    let mut v = args.paths("paths");
    if v.is_empty()
        && let Some(p) = args.path("path")
    {
        v.push(p);
    }
    if !v.is_empty() {
        return v;
    }
    if !matches!(pane.location, nido_core::location::Location::Local(_) | nido_core::location::Location::Search { .. })
    {
        return vec![];
    }
    item_entries(pane, args).into_iter().filter(|e| e.is_dir_like()).map(|e| e.path.clone()).collect()
}

/// Ids de las entradas visibles (filtro aplicado) en el orden de la vista.
pub(crate) fn visible_ids(pane: &Pane) -> Vec<EntryId> {
    pane.visible_order().into_iter().map(|i| pane.listing.entries[i].id).collect()
}

/// Pide el listado de lo que el panel muestra ahora: `List`/`Search`, o `Mount`/`Connect` si es
/// una ubicación que todavía no está montada. Una búsqueda sin texto no manda nada: queda vacía
/// y lista.
pub(crate) fn list_or_mount(pane: &mut Pane, cmd: &CommandSink) {
    match &pane.location {
        Location::Device(d) => cmd.send(Command::Mount(*d)),
        Location::Remote(url) => cmd.send(Command::Connect { url: url.clone() }),
        Location::Search { query, .. } if query.is_empty() => {
            pane.listing.status = ListStatus::Ready;
        }
        _ => {
            if let Some(c) = pane.list_command() {
                cmd.send(c);
            }
        }
    }
}

/// Ir a otra ubicación (con historial) y pedir su listado. No hace nada si ya está ahí.
pub(crate) fn navigate(pane: &mut Pane, to: Location, cmd: &CommandSink) {
    if pane.location == to {
        return;
    }
    pane.navigate(to);
    list_or_mount(pane, cmd);
}

/// Cómo se ve un panel, para que una pestaña o ventana nueva herede vista y orden.
#[derive(Clone)]
pub(crate) struct Look {
    view: ViewMode,
    sort: Sort,
    show_hidden: bool,
}

pub(crate) fn look(p: &Pane) -> Look {
    Look { view: p.view.clone(), sort: p.sort.clone(), show_hidden: p.filter.show_hidden }
}

fn apply_look(p: &mut Pane, l: Look) {
    p.view = l.view;
    p.sort = l.sort;
    p.filter.show_hidden = l.show_hidden;
}

pub(crate) fn make_pane(st: &State, loc: Location, like: Option<Look>) -> Pane {
    let mut p = Pane::new(loc, &st.config, &st.layout);
    if let Some(l) = like {
        apply_look(&mut p, l);
    }
    p
}

/// Abre una pestaña nueva justo después de la activa y la activa.
pub(crate) fn open_tab(ctx: &mut Ctx, loc: Location, like: Option<Look>) {
    let cmd = ctx.cmd;
    let mut pane = make_pane(ctx.state, loc, like);
    list_or_mount(&mut pane, cmd);
    let Some(w) = ctx.state.window_mut(ctx.window) else { return };
    let idx = (w.active_tab + 1).min(w.tabs.len());
    w.tabs.insert(idx, Tab { id: TabId::fresh(), panes: Panes::Single(pane) });
    w.active_tab = idx;
}

/// Abre una ventana nueva en `loc`. El binario crea la superficie al ver la ventana nueva en
/// `State::windows`. La nueva queda con el foco y las demás lo pierden.
pub(crate) fn open_window(ctx: &mut Ctx, loc: Location, like: Option<Look>) {
    let cmd = ctx.cmd;
    let mut w = Window::new(loc, &ctx.state.config, &ctx.state.layout);
    if let Some(l) = like {
        apply_look(w.pane_mut(), l);
    }
    list_or_mount(w.pane_mut(), cmd);
    for o in &mut ctx.state.windows {
        o.focused = false;
    }
    ctx.state.windows.push(w);
}

/// Apila un diálogo, salvo que ya sea el visible.
pub(crate) fn push_modal(w: &mut Window, m: Modal) {
    if w.modals.last() != Some(&m) {
        w.modals.push(m);
    }
}

/// Un nombre de archivo que se puede crear: sin `/`, sin NUL, ni `.` ni `..`.
pub(crate) fn valid_name(n: &str) -> Result<(), &'static str> {
    if n.is_empty() {
        Err(tr("the name is empty"))
    } else if n == "." || n == ".." {
        Err(tr("the name cannot be . or .."))
    } else if n.contains('/') || n.contains('\0') {
        Err(tr("the name cannot contain / or NUL"))
    } else {
        Ok(())
    }
}

/// Un texto escrito por el usuario o venido de fuera → ubicación. `trash:` es la papelera,
/// `smb://…`/`sftp://…` etc. son remotas, `file://…` es local y lo demás es una ruta (con `~`).
pub(crate) fn parse_location(s: &str) -> Location {
    if s == "trash:" || s == "trash:///" {
        return Location::Trash;
    }
    if let Some(rest) = s.strip_prefix("file://") {
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        return Location::Local(bytes_to_path(percent_decode(rest)));
    }
    if let Some((scheme, _)) = s.split_once("://")
        && matches!(scheme, "smb" | "sftp" | "ssh" | "ftp" | "ftps" | "dav" | "davs" | "nfs" | "afp" | "mtp")
    {
        return Location::Remote(s.to_string());
    }
    Location::Local(expand_home(s))
}

pub(crate) fn bytes_to_path(b: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(b))
}

/// Decodifica `%20` y compañía (los `file://` del portapapeles y de arrastrar y soltar).
pub(crate) fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Manda un trabajo con id nuevo y la ventana actual como origen (ahí salen sus diálogos).
pub(crate) fn send_job(ctx: &Ctx, spec: JobSpec) -> JobId {
    let id = JobId::fresh();
    ctx.send(Command::Job { id, spec, origin: Some(ctx.window) });
    id
}

pub(crate) fn on_trash(p: &Pane) -> bool {
    p.location == Location::Trash
}

/// Ubicaciones con archivos reales que se pueden tocar (no `Device`/`Remote` sin montar).
pub(crate) fn has_files(p: &Pane) -> bool {
    matches!(p.location, Location::Local(_) | Location::Search { .. } | Location::Trash)
}
