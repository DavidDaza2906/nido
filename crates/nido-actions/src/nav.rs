//! `nav.*`: moverse entre carpetas, abrir, buscar, lugares de la barra lateral.

use crate::common::*;
use crate::{act, act_if};
use nido_core::State;
use nido_core::action::{ActionArgs, Ctx, Query, Registry};
use nido_core::command::Command;
use nido_core::config::Place;
use nido_core::location::Location;
use std::path::PathBuf;

pub(crate) fn register(r: &mut Registry) {
    r.replace(act_if("nav.up", "Subir una carpeta", "go-up", up, up_ok));
    r.replace(act_if("nav.back", "Atrás", "go-previous", back, back_ok));
    r.replace(act_if("nav.forward", "Adelante", "go-next", forward, forward_ok));
    r.replace(act("nav.home", "Carpeta personal", "go-home", home));
    r.replace(act("nav.go", "Ir a…", "go-jump", go).hidden_from_palette());
    r.replace(act_if("nav.open", "Abrir", "document-open", open, open_ok));
    r.replace(act_if("nav.open_new_tab", "Abrir en pestaña nueva", "tab-new", open_new_tab, open_new_tab_ok));
    r.replace(act("nav.open_new_window", "Abrir en ventana nueva", "window-new", open_new_window));
    r.replace(act_if("nav.refresh", "Actualizar", "view-refresh", refresh, listed_ok));
    r.replace(act("nav.edit_path", "Editar la ruta", "edit-rename", edit_path));
    r.replace(act("nav.trash", "Papelera", "user-trash", trash));
    r.replace(act_if("nav.search", "Buscar", "edit-find", search, search_ok));
    r.replace(act_if("nav.place", "Ir a un lugar", "folder", place, place_ok).hidden_from_palette());
}

// ---------------------------------------------------------------- subir / atrás / adelante

fn up_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| p.location.parent().is_some())
}

fn up(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let cmd = ctx.cmd;
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("nav.up"))?;
    let Some(parent) = p.location.parent() else { return Ok(()) };
    // Al subir se deja seleccionada la carpeta de la que se viene.
    let from = match &p.location {
        Location::Local(x) => Some(x.clone()),
        _ => None,
    };
    navigate(p, parent, cmd);
    if let Some(f) = from {
        p.pending_select = vec![f];
    }
    Ok(())
}

fn back_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| !p.history.back.is_empty())
}

fn forward_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| !p.history.forward.is_empty())
}

fn back(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let cmd = ctx.cmd;
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("nav.back"))?;
    let Some(prev) = p.history.back.pop() else { return Ok(()) };
    let cur = std::mem::replace(&mut p.location, prev);
    p.history.forward.push(cur);
    p.reset_listing();
    list_or_mount(p, cmd);
    Ok(())
}

fn forward(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let cmd = ctx.cmd;
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("nav.forward"))?;
    let Some(next) = p.history.forward.pop() else { return Ok(()) };
    let cur = std::mem::replace(&mut p.location, next);
    p.history.back.push(cur);
    p.reset_listing();
    list_or_mount(p, cmd);
    Ok(())
}

// ---------------------------------------------------------------- ir a…

fn home(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let cmd = ctx.cmd;
    let h = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| nido_core::ActionError::Failed("la variable HOME no está definida".into()))?;
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("nav.home"))?;
    navigate(p, Location::Local(h), cmd);
    Ok(())
}

fn go(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let cmd = ctx.cmd;
    let loc = if let Some(s) = args.str("path") {
        parse_location(s)
    } else if let Some(p) = args.path("path") {
        Location::Local(p)
    } else {
        return Err(bad("nav.go", "path", "falta la ruta"));
    };
    if let Location::Local(p) = &loc
        && !p.is_absolute()
    {
        return Err(bad("nav.go", "path", "la ruta debe ser absoluta"));
    }
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("nav.go"))?;
    navigate(p, loc, cmd);
    Ok(())
}

/// La ubicación de un lugar de la barra lateral. `trash:` es la papelera.
fn place_location(pl: &Place) -> Location {
    parse_location(&pl.path)
}

/// Destino que viene de la barra lateral: `device` o `place`.
pub(crate) fn sidebar_destination(st: &State, args: &ActionArgs) -> Option<Location> {
    if let Some(d) = args.device() {
        let dev = st.devices.iter().find(|x| x.id == d)?;
        return Some(match &dev.mount {
            Some(m) => Location::Local(m.clone()),
            None => Location::Device(d),
        });
    }
    if let Some(i) = args.int("place") {
        let pl = st.config.places.get(usize::try_from(i).ok()?)?;
        return Some(place_location(pl));
    }
    None
}

fn place_index(st: &State, args: &ActionArgs) -> Option<usize> {
    if let Some(i) = args.int("place") {
        let i = usize::try_from(i).ok()?;
        return (i < st.config.places.len()).then_some(i);
    }
    // `index` cuenta de 1 a 9 solo los lugares visibles, en el orden de la barra lateral.
    let n = usize::try_from(args.int("index")?).ok()?.checked_sub(1)?;
    st.config.places.iter().enumerate().filter(|(_, p)| !p.hidden).nth(n).map(|(i, _)| i)
}

fn place_ok(q: &Query) -> bool {
    place_index(q.state, q.args).is_some() && q.target_pane().is_some()
}

fn place(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let cmd = ctx.cmd;
    let i = place_index(ctx.state, args).ok_or_else(|| bad("nav.place", "index", "no hay ese lugar"))?;
    let loc = place_location(&ctx.state.config.places[i]);
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("nav.place"))?;
    navigate(p, loc, cmd);
    Ok(())
}

// ---------------------------------------------------------------- abrir

fn open_ok(q: &Query) -> bool {
    if sidebar_destination(q.state, q.args).is_some() {
        return true;
    }
    q.target_pane().is_some_and(|p| !item_entries(p, q.args).is_empty())
}

/// Separa lo que hay bajo el cursor/selección en carpetas y el resto.
fn split_items(ctx: &Ctx, args: &ActionArgs) -> Option<(Vec<PathBuf>, Vec<PathBuf>)> {
    let p = ctx.target_pane(args)?;
    let mut dirs = vec![];
    let mut files = vec![];
    for e in item_entries(p, args) {
        if e.is_dir_like() {
            dirs.push(e.path.clone());
        } else {
            files.push(e.path.clone());
        }
    }
    Some((dirs, files))
}

fn open(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let cmd = ctx.cmd;
    if let Some(loc) = sidebar_destination(ctx.state, args) {
        let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("nav.open"))?;
        navigate(p, loc, cmd);
        return Ok(());
    }
    let (dirs, files) = split_items(ctx, args).ok_or_else(|| no_pane("nav.open"))?;
    // En un diálogo de archivos, abrir un archivo es elegirlo.
    if !files.is_empty() && ctx.win().is_some_and(|w| w.pick.is_some()) {
        return crate::pick::accept(ctx, args);
    }
    if files.is_empty() && dirs.len() == 1 {
        if crate::vault::enter(ctx, args, &dirs[0]) {
            return Ok(());
        }
        let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("nav.open"))?;
        navigate(p, Location::Local(dirs[0].clone()), cmd);
        return Ok(());
    }
    let like = ctx.target_pane(args).map(look);
    for d in dirs {
        open_tab(ctx, Location::Local(d), like.clone());
    }
    if !files.is_empty() {
        cmd.send(Command::Open { paths: files, with: None, activation_token: None });
    }
    Ok(())
}

fn open_new_tab_ok(q: &Query) -> bool {
    q.target_pane().is_some()
}

fn open_new_tab(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let cmd = ctx.cmd;
    let like = ctx.target_pane(args).map(look);
    if let Some(loc) = sidebar_destination(ctx.state, args) {
        open_tab(ctx, loc, like);
        return Ok(());
    }
    let (dirs, files) = split_items(ctx, args).ok_or_else(|| no_pane("nav.open_new_tab"))?;
    if dirs.is_empty() && files.is_empty() {
        // Sin nada bajo el cursor: duplica la ubicación actual.
        let loc = ctx.target_pane(args).map(|p| p.location.clone()).ok_or_else(|| no_pane("nav.open_new_tab"))?;
        open_tab(ctx, loc, like);
        return Ok(());
    }
    for d in dirs {
        open_tab(ctx, Location::Local(d), like.clone());
    }
    if !files.is_empty() {
        cmd.send(Command::Open { paths: files, with: None, activation_token: None });
    }
    Ok(())
}

fn open_new_window(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let like = ctx.target_pane(args).map(look);
    let loc = match sidebar_destination(ctx.state, args) {
        Some(l) => l,
        None => {
            let p = ctx.target_pane(args).ok_or_else(|| no_pane("nav.open_new_window"))?;
            match item_entries(p, args).into_iter().find(|e| e.is_dir_like()) {
                Some(e) if args.entry("entry").is_some() || args.entries("entries").len() == 1 => {
                    Location::Local(e.path.clone())
                }
                _ => match &p.location {
                    Location::Search { root, .. } => Location::Local(root.clone()),
                    l => l.clone(),
                },
            }
        }
    };
    open_window(ctx, loc, like);
    Ok(())
}

// ---------------------------------------------------------------- actualizar / ruta / papelera

fn listed_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| p.list_command().is_some())
}

fn refresh(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let cmd = ctx.cmd;
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("nav.refresh"))?;
    if p.list_command().is_none() {
        return Ok(());
    }
    p.relist_keep_selection();
    list_or_mount(p, cmd);
    Ok(())
}

fn edit_path(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let w = ctx.win_mut().ok_or_else(|| no_pane("nav.edit_path"))?;
    w.editing_path = args.bool("on").unwrap_or(!w.editing_path);
    Ok(())
}

fn trash(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let cmd = ctx.cmd;
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("nav.trash"))?;
    navigate(p, Location::Trash, cmd);
    Ok(())
}

// ---------------------------------------------------------------- búsqueda

fn search_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| p.location.path().is_some())
}

/// Entra en el modo búsqueda (`Location::Search`) bajo la carpeta actual. Sin `query` queda
/// vacío, esperando que la UI llame otra vez con lo que escribe el usuario; subir (`nav.up`)
/// vuelve a la carpeta. Con la búsqueda ya abierta solo cambia el texto (sin llenar el
/// historial).
fn search(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let cmd = ctx.cmd;
    let query = args.str("query").unwrap_or("").to_string();
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("nav.search"))?;
    match p.location.clone() {
        Location::Search { root, query: old } => {
            if old != query && !(query.is_empty() && old.is_empty()) {
                p.location = Location::Search { root, query };
                p.reset_listing();
                list_or_mount(p, cmd);
            }
        }
        Location::Local(root) => {
            navigate(p, Location::Search { root, query }, cmd);
        }
        _ => return Err(bad("nav.search", "query", "solo se busca dentro de una carpeta local")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use nido_core::ids::DeviceId;
    use nido_core::state::{Device, DeviceKind, ListStatus};

    #[test]
    fn up_sube_y_deja_la_carpeta_seleccionada() {
        let mut f = Fx::new("/a/b", &["x"]);
        assert!(f.enabled("nav.up", &none()));
        f.ok("nav.up", none());
        let p = f.pane();
        assert_eq!(p.location, Location::local("/a"));
        assert_eq!(p.history.back, vec![Location::local("/a/b")]);
        assert_eq!(p.pending_select, vec![PathBuf::from("/a/b")]);
        assert_eq!(p.listing.status, ListStatus::Loading);
        assert!(matches!(&f.take()[..], [Command::List { loc, generation: 1, .. }] if *loc == Location::local("/a")));
    }

    #[test]
    fn up_en_la_raiz_esta_desactivado() {
        let f = Fx::new("/", &[]);
        assert!(!f.enabled("nav.up", &none()));
    }

    #[test]
    fn atras_y_adelante_recorren_el_historial() {
        let mut f = Fx::new("/a", &[]);
        assert!(!f.enabled("nav.back", &none()) && !f.enabled("nav.forward", &none()));
        f.ok("nav.go", ActionArgs::new().with("path", "/b"));
        f.take();
        assert!(f.enabled("nav.back", &none()));
        f.ok("nav.back", none());
        assert_eq!(f.pane().location, Location::local("/a"));
        assert_eq!(f.pane().history.forward, vec![Location::local("/b")]);
        assert!(matches!(&f.take()[..], [Command::List { .. }]));
        assert!(f.enabled("nav.forward", &none()));
        f.ok("nav.forward", none());
        assert_eq!(f.pane().location, Location::local("/b"));
        assert!(f.pane().history.forward.is_empty());
        assert_eq!(f.pane().history.back, vec![Location::local("/a")]);
        assert!(matches!(&f.take()[..], [Command::List { .. }]));
    }

    #[test]
    fn home_va_a_home() {
        let mut f = Fx::new("/zzz", &[]);
        let Some(h) = std::env::var_os("HOME") else { return };
        f.ok("nav.home", none());
        assert_eq!(f.pane().location, Location::Local(PathBuf::from(h)));
        assert_eq!(f.take().len(), 1);
    }

    #[test]
    fn go_acepta_rutas_papelera_y_remotos() {
        let mut f = Fx::new("/a", &[]);
        f.ok("nav.go", ActionArgs::new().with("path", "/x/y"));
        assert_eq!(f.pane().location, Location::local("/x/y"));
        f.ok("nav.go", ActionArgs::new().with("path", "trash:"));
        assert_eq!(f.pane().location, Location::Trash);
        f.take();
        f.ok("nav.go", ActionArgs::new().with("path", "smb://srv/share"));
        assert_eq!(f.pane().location, Location::Remote("smb://srv/share".into()));
        assert_eq!(f.take(), vec![Command::Connect { url: "smb://srv/share".into() }]);
        f.ok("nav.go", ActionArgs::new().with("path", "file:///tmp/a%20b"));
        assert_eq!(f.pane().location, Location::local("/tmp/a b"));
    }

    #[test]
    fn go_rechaza_sin_ruta_o_relativa() {
        let mut f = Fx::new("/a", &[]);
        assert!(matches!(f.run("nav.go", none()), Err(nido_core::ActionError::BadArgs { .. })));
        assert!(matches!(
            f.run("nav.go", ActionArgs::new().with("path", "relativa/x")),
            Err(nido_core::ActionError::BadArgs { .. })
        ));
        assert_eq!(f.pane().location, Location::local("/a"));
    }

    #[test]
    fn go_acepta_rutas_no_utf8() {
        let mut f = Fx::new("/a", &[]);
        let raro = bytes_to_path(b"/tmp/a\xffb".to_vec());
        f.ok("nav.go", ActionArgs::new().set_path("path", &raro));
        assert_eq!(f.pane().location, Location::Local(raro));
    }

    #[test]
    fn go_en_el_mismo_lugar_no_hace_nada() {
        let mut f = Fx::new("/a", &["x"]);
        f.ok("nav.go", ActionArgs::new().with("path", "/a"));
        assert!(f.take().is_empty());
        assert!(f.pane().history.back.is_empty());
        assert_eq!(f.pane().listing.entries.len(), 1);
    }

    #[test]
    fn open_entra_en_una_carpeta() {
        let mut f = Fx::new("/a", &["d/", "f.txt"]);
        f.select(&["d"]);
        f.ok("nav.open", none());
        assert_eq!(f.pane().location, Location::local("/a/d"));
        assert!(matches!(&f.take()[..], [Command::List { .. }]));
    }

    #[test]
    fn open_abre_archivos_con_el_sistema() {
        let mut f = Fx::new("/a", &["d/", "f.txt", "g.txt"]);
        f.select(&["f.txt", "g.txt"]);
        f.ok("nav.open", none());
        assert_eq!(f.pane().location, Location::local("/a"));
        assert_eq!(
            f.take(),
            vec![Command::Open {
                paths: vec!["/a/f.txt".into(), "/a/g.txt".into()],
                with: None,
                activation_token: None
            }]
        );
    }

    #[test]
    fn open_con_entry_usa_esa_entrada_aunque_haya_otra_seleccion() {
        let mut f = Fx::new("/a", &["d/", "f.txt"]);
        f.select(&["f.txt"]);
        let d = f.id("d");
        f.ok("nav.open", ActionArgs::new().with("entry", eid(d)));
        assert_eq!(f.pane().location, Location::local("/a/d"));
    }

    #[test]
    fn open_varias_carpetas_abre_pestanas() {
        let mut f = Fx::new("/a", &["d/", "e/"]);
        f.select(&["d", "e"]);
        f.ok("nav.open", none());
        let w = f.s.window(f.win).unwrap();
        assert_eq!(w.tabs.len(), 3);
        assert_eq!(w.pane().location, Location::local("/a/e"));
        assert_eq!(f.take().len(), 2);
    }

    #[test]
    fn open_sin_nada_esta_desactivado() {
        let f = Fx::new("/a", &["f"]);
        assert!(!f.enabled("nav.open", &none()));
    }

    #[test]
    fn open_dispositivo_sin_montar_manda_mount() {
        let mut f = Fx::new("/a", &[]);
        f.s.devices.push(Device {
            id: DeviceId(7),
            label: "USB".into(),
            kind: DeviceKind::Usb,
            mount: None,
            encrypted: false,
            locked: false,
            can_unmount: true,
            can_eject: true,
            size: None,
            free: None,
            icon: None,
            url: None,
        });
        let args = ActionArgs::new().with("device", ActionArgs::id_value(7));
        f.ok("nav.open", args.clone());
        assert_eq!(f.pane().location, Location::Device(DeviceId(7)));
        assert_eq!(f.take(), vec![Command::Mount(DeviceId(7))]);
        // Montado: entra en el punto de montaje.
        f.s.devices[0].mount = Some("/run/media/usb".into());
        f.ok("nav.open", args);
        assert_eq!(f.pane().location, Location::local("/run/media/usb"));
        assert!(matches!(&f.take()[..], [Command::List { .. }]));
    }

    #[test]
    fn open_new_tab_con_carpeta_y_sin_nada() {
        let mut f = Fx::new("/a", &["d/", "f"]);
        f.select(&["d"]);
        f.ok("nav.open_new_tab", none());
        let w = f.s.window(f.win).unwrap();
        assert_eq!(w.tabs.len(), 2);
        assert_eq!(w.active_tab, 1);
        assert_eq!(w.pane().location, Location::local("/a/d"));
        assert!(matches!(&f.take()[..], [Command::List { .. }]));
        // Sin nada seleccionado en la pestaña nueva: duplica la ubicación.
        f.ok("nav.open_new_tab", none());
        let w = f.s.window(f.win).unwrap();
        assert_eq!(w.tabs.len(), 3);
        assert_eq!(w.pane().location, Location::local("/a/d"));
        // Un archivo se abre, no hace pestaña.
        let mut g = Fx::new("/a", &["f"]);
        g.select(&["f"]);
        g.ok("nav.open_new_tab", none());
        assert_eq!(g.s.window(g.win).unwrap().tabs.len(), 1);
        assert!(matches!(&g.take()[..], [Command::Open { .. }]));
    }

    #[test]
    fn pestana_nueva_hereda_vista_y_orden() {
        let mut f = Fx::new("/a", &["d/"]);
        f.pane_mut().filter.show_hidden = true;
        f.pane_mut().sort.desc = true;
        f.select(&["d"]);
        f.ok("nav.open_new_tab", none());
        let p = f.pane();
        assert!(p.filter.show_hidden && p.sort.desc);
    }

    #[test]
    fn open_new_window_crea_una_ventana() {
        let mut f = Fx::new("/a", &["d/"]);
        f.select(&["d"]);
        f.ok("nav.open_new_window", ActionArgs::new().with("entry", eid(f.id("d"))));
        assert_eq!(f.s.windows.len(), 2);
        assert_eq!(f.s.windows[1].pane().location, Location::local("/a/d"));
        assert!(f.s.windows[1].focused && !f.s.windows[0].focused);
        assert!(matches!(&f.take()[..], [Command::List { .. }]));
        // Sin entry: la ubicación actual.
        f.ok("nav.open_new_window", none());
        assert_eq!(f.s.windows[2].pane().location, Location::local("/a"));
    }

    #[test]
    fn refresh_conserva_la_seleccion() {
        let mut f = Fx::new("/a", &["x", "y"]);
        f.select(&["y"]);
        f.ok("nav.refresh", none());
        let p = f.pane();
        assert_eq!(p.pending_select, vec![PathBuf::from("/a/y")]);
        assert_eq!(p.listing.status, ListStatus::Loading);
        assert!(p.history.back.is_empty());
        assert!(matches!(&f.take()[..], [Command::List { generation: 1, .. }]));
    }

    #[test]
    fn edit_path_conmuta_el_modo_texto() {
        let mut f = Fx::new("/a", &[]);
        assert_eq!(f.s.layout.pathbar, nido_core::config::PathbarMode::Crumbs);
        let editing = |f: &Fx| f.s.window(f.win).unwrap().editing_path;
        f.ok("nav.edit_path", none());
        assert!(editing(&f));
        f.ok("nav.edit_path", ActionArgs::new().with("on", false));
        assert!(!editing(&f));
        f.ok("nav.edit_path", ActionArgs::new().with("on", true));
        assert!(editing(&f));
        assert_eq!(f.s.layout.pathbar, nido_core::config::PathbarMode::Crumbs, "la configuración no cambia");
        assert!(f.take().is_empty());
    }

    #[test]
    fn trash_navega_a_la_papelera() {
        let mut f = Fx::new("/a", &[]);
        f.ok("nav.trash", none());
        assert_eq!(f.pane().location, Location::Trash);
        assert!(matches!(&f.take()[..], [Command::List { loc: Location::Trash, .. }]));
    }

    #[test]
    fn search_entra_cambia_el_texto_y_sube() {
        let mut f = Fx::new("/a", &["x"]);
        // Sin texto: modo búsqueda vacío, sin comando.
        f.ok("nav.search", none());
        assert_eq!(f.pane().location, Location::Search { root: "/a".into(), query: String::new() });
        assert_eq!(f.pane().listing.status, ListStatus::Ready);
        assert!(f.take().is_empty());
        // Con texto: cambia en el sitio y manda Search.
        f.ok("nav.search", ActionArgs::new().with("query", "foto"));
        assert_eq!(f.pane().location, Location::Search { root: "/a".into(), query: "foto".into() });
        assert_eq!(f.pane().history.back.len(), 1, "el texto no llena el historial");
        assert!(
            matches!(&f.take()[..], [Command::Search { query, root, .. }] if query == "foto" && root == &PathBuf::from("/a"))
        );
        // Subir vuelve a la carpeta.
        f.ok("nav.up", none());
        assert_eq!(f.pane().location, Location::local("/a"));
    }

    #[test]
    fn search_en_la_papelera_esta_desactivado() {
        let mut f = Fx::new("/a", &[]);
        f.ok("nav.trash", none());
        assert!(!f.enabled("nav.search", &none()));
    }

    #[test]
    fn place_por_indice_cuenta_solo_los_visibles() {
        let mut f = Fx::new("/zzz", &[]);
        f.s.config.places = vec![
            Place { label: "A".into(), path: "/oculto".into(), icon: None, hidden: true },
            Place { label: "B".into(), path: "/b".into(), icon: None, hidden: false },
            Place { label: "Papelera".into(), path: "trash:".into(), icon: None, hidden: false },
        ];
        f.ok("nav.place", ActionArgs::new().with("index", 1));
        assert_eq!(f.pane().location, Location::local("/b"));
        f.ok("nav.place", ActionArgs::new().with("index", 2));
        assert_eq!(f.pane().location, Location::Trash);
        f.ok("nav.place", ActionArgs::new().with("place", 0));
        assert_eq!(f.pane().location, Location::local("/oculto"));
        assert!(!f.enabled("nav.place", &ActionArgs::new().with("index", 3)));
        assert!(matches!(
            f.run("nav.place", ActionArgs::new().with("index", 9)),
            Err(nido_core::ActionError::Disabled(_))
        ));
        // Como destino de la barra lateral, también con nav.open.
        f.ok("nav.open", ActionArgs::new().with("place", 1));
        assert_eq!(f.pane().location, Location::local("/b"));
    }
}
