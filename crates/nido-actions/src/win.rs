//! `win.*`: ventanas, paleta, menú contextual, escape y recarga de configuración.

use crate::common::*;
use crate::{act, act_if};
use nido_core::action::{ActionArgs, Ctx, Query, Registry};
use nido_core::command::{Command, ConflictAnswer};
use nido_core::geom::Point;
use nido_core::ids::{ColumnId, ReplyId};
use nido_core::location::Location;
use nido_core::state::{MenuContext, MenuTarget, Modal, OpenMenu, PickResult};

pub(crate) fn register(r: &mut Registry) {
    r.replace(act("win.new", "Ventana nueva", "window-new", new));
    r.replace(act("win.close", "Cerrar la ventana", "window-close", close));
    r.replace(act("win.palette", "Paleta de comandos", "system-search", palette));
    r.replace(act_if("win.context_menu", "Menú contextual", "", context_menu, menu_ok).hidden_from_palette());
    r.replace(act("win.escape", "Cerrar / cancelar", "", escape).hidden_from_palette());
    r.replace(act("win.reload_config", "Recargar la configuración", "view-refresh", reload_config));
    r.replace(act("win.help", "Ayuda y atajos", "help-contents", help));
}

fn new(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let like = ctx.target_pane(args).map(look);
    let loc = match ctx.target_pane(args).ok_or_else(|| no_pane("win.new"))?.location.clone() {
        Location::Search { root, .. } => Location::Local(root),
        l => l,
    };
    open_window(ctx, loc, like);
    Ok(())
}

/// Cierra la ventana actual. Un diálogo de archivos no se quita: se marca como cancelado y
/// el binario responde al portal y cierra la superficie. Es lo que usa `tab.close` con la
/// última pestaña.
pub(crate) fn close_window(ctx: &mut Ctx) -> R {
    let wid = ctx.window;
    let Some(w) = ctx.state.window_mut(wid) else { return Ok(()) };
    if let Some(pick) = &mut w.pick {
        if pick.done.is_none() {
            pick.done = Some(PickResult::Cancelled);
        }
        return Ok(());
    }
    ctx.state.windows.retain(|w| w.id != wid);
    Ok(())
}

fn close(ctx: &mut Ctx, _args: &ActionArgs) -> R {
    close_window(ctx)
}

fn palette(ctx: &mut Ctx, _args: &ActionArgs) -> R {
    let w = ctx.win_mut().ok_or_else(|| no_pane("win.palette"))?;
    if matches!(w.modals.last(), Some(nido_core::state::Modal::Palette)) {
        w.modals.pop();
    } else {
        w.modals.push(nido_core::state::Modal::Palette);
    }
    Ok(())
}

/// Abre la ayuda de atajos (`Modal::Help`).
fn help(ctx: &mut Ctx, _args: &ActionArgs) -> R {
    let w = ctx.win_mut().ok_or_else(|| no_pane("win.help"))?;
    w.modals.push(nido_core::state::Modal::Help);
    Ok(())
}

fn menu_ok(q: &Query) -> bool {
    q.win().is_some()
}

/// Abre el menú contextual (`window.menu`). El contexto sale de dónde ocurrió:
///
/// - `device` / `place` (barra lateral) → `Sidebar`; `tab` → `Tab`; `header = true` (con
///   `column`) → `Header`;
/// - la papelera → `Trash`;
/// - `entry` (clic sobre una entrada): se ajusta la selección para incluirla (si ya estaba
///   seleccionada se respeta toda la selección) y el contexto es `Dir` si todo lo que se
///   toca son carpetas, `File` si no;
/// - `empty = true` (clic en el espacio vacío): se limpia la selección y el contexto es `Empty`;
/// - sin nada de lo anterior (la tecla de menú): lo seleccionado, o el cursor, o `Empty`.
///
/// `x` e `y` son la posición lógica; sin ellas queda en el origen y la UI lo ancla al cursor.
/// En `File` pide `QueryApps` para el submenú "Abrir con".
fn context_menu(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let pos = Point::new(args.float("x").unwrap_or(0.0) as f32, args.float("y").unwrap_or(0.0) as f32);
    let wid = ctx.window;
    let focused = ctx.pane().map(|p| p.id);

    let (context, target, pane, entry, reply_mime) = if args.device().is_some() || args.int("place").is_some() {
        let t = match (args.device(), args.int("place")) {
            (Some(d), _) => Some(MenuTarget::Device(d)),
            (None, Some(i)) => usize::try_from(i).ok().map(MenuTarget::Place),
            _ => None,
        };
        (MenuContext::Sidebar, t, focused, None, None)
    } else if let Some(t) = args.tab() {
        (MenuContext::Tab, Some(MenuTarget::Tab(t)), focused, None, None)
    } else if args.bool("header").unwrap_or(false) {
        // El encabezado de columnas de la lista (RFC 0010): no toca la selección.
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("win.context_menu"))?;
        let target = args.str("column").filter(|c| !c.is_empty()).map(|c| MenuTarget::Column(ColumnId(c.into())));
        (MenuContext::Header, target, Some(p.id), None, None)
    } else {
        let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("win.context_menu"))?;
        let pane = Some(p.id);
        if p.location == Location::Trash {
            let entry = args.entry("entry").filter(|e| p.entry(*e).is_some());
            if let Some(e) = entry
                && !p.selection.ids.contains(&e)
            {
                p.selection.ids.clear();
                p.selection.ids.insert(e);
                p.selection.anchor = Some(e);
                p.cursor = Some(e);
            }
            (MenuContext::Trash, None, pane, entry, None)
        } else if let Some(e) = args.entry("entry").filter(|e| p.entry(*e).is_some()) {
            if !p.selection.ids.contains(&e) {
                p.selection.ids.clear();
                p.selection.ids.insert(e);
                p.selection.anchor = Some(e);
            }
            p.cursor = Some(e);
            classify(p)
        } else if args.bool("empty").unwrap_or(false) {
            p.selection.ids.clear();
            p.selection.anchor = None;
            (MenuContext::Empty, None, pane, None, None)
        } else if p.targets().is_empty() {
            (MenuContext::Empty, None, pane, None, None)
        } else {
            classify(p)
        }
    };

    let reply = reply_mime.map(|mime: String| {
        let reply = ReplyId::fresh();
        ctx.send(Command::QueryApps { reply, mime });
        reply
    });
    let w = ctx.state.window_mut(wid).ok_or_else(|| no_pane("win.context_menu"))?;
    w.menu = Some(OpenMenu { context, pane, entry, target, pos, reply });
    Ok(())
}

type MenuInfo =
    (MenuContext, Option<MenuTarget>, Option<nido_core::PaneId>, Option<nido_core::EntryId>, Option<String>);

/// El contexto de un menú sobre la selección/cursor del panel.
fn classify(p: &nido_core::state::Pane) -> MenuInfo {
    let ts = p.targets();
    let all_dirs = !ts.is_empty() && ts.iter().all(|e| e.is_dir_like());
    let entry = p.cursor.filter(|c| p.entry(*c).is_some()).or_else(|| ts.first().map(|e| e.id));
    if all_dirs {
        (MenuContext::Dir, None, Some(p.id), entry, None)
    } else {
        let mime = ts.first().and_then(|e| e.mime.as_ref()).map(|m| m.0.clone()).unwrap_or_else(|| "*".into());
        (MenuContext::File, None, Some(p.id), entry, Some(mime))
    }
}

/// Cierra lo más superficial que haya abierto: el menú, la paleta, el diálogo de arriba, el
/// filtro rápido. Cancelar un conflicto cancela el trabajo (si no, quedaría esperando).
fn escape(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let wid = ctx.window;
    let cmd = ctx.cmd;
    let Some(w) = ctx.state.window_mut(wid) else { return Ok(()) };
    if w.menu.take().is_some() {
        return Ok(());
    }
    if w.palette.take().is_some() {
        return Ok(());
    }
    if let Some(m) = w.modals.pop() {
        if let Modal::Conflict { job, .. } = m {
            cmd.send(Command::JobAnswer { job, answer: ConflictAnswer::Cancel, apply_to_all: false });
        }
        return Ok(());
    }
    // La barra de ruta en edición: salir sin navegar (la barra sigue a `editing_path`).
    if w.editing_path {
        w.editing_path = false;
        return Ok(());
    }
    if let Some(p) = ctx.target_pane_mut(args)
        && !p.filter.pattern.is_empty()
    {
        p.filter.pattern.clear();
    }
    Ok(())
}

/// Pide recargar `config.toml`, `keymap.toml`, `menus.toml`, `layout.toml` y el tema. El
/// binario atiende `Command::Plugin` antes que `nido-lua`; el plugin reservado `nido` con
/// `name = "reload_config"` es para él.
fn reload_config(ctx: &mut Ctx, _args: &ActionArgs) -> R {
    ctx.send(Command::ReloadConfig);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use nido_core::entry::Mime;
    use nido_core::ids::{DeviceId, JobId, TabId};
    use nido_core::state::{Pick, PickMode};

    fn fx() -> Fx {
        Fx::new("/p", &["a.txt", "b.png", "d/"])
    }

    fn menu(f: &Fx) -> Option<OpenMenu> {
        f.s.window(f.win).unwrap().menu.clone()
    }

    #[test]
    fn new_y_close() {
        let mut f = fx();
        f.ok("win.new", none());
        assert_eq!(f.s.windows.len(), 2);
        assert_eq!(f.s.windows[1].pane().location, Location::local("/p"));
        assert!(matches!(&f.take()[..], [Command::List { .. }]));
        f.ok("win.close", none());
        assert_eq!(f.s.windows.len(), 1);
        assert_ne!(f.s.windows[0].id, f.win);
    }

    #[test]
    fn close_en_un_dialogo_de_archivos_lo_cancela() {
        let mut f = fx();
        f.s.window_mut(f.win).unwrap().pick = Some(Pick {
            mode: PickMode::Open,
            multiple: false,
            title: String::new(),
            accept: String::new(),
            filters: vec![],
            current_filter: 0,
            name: String::new(),
            files: vec![],
            done: None,
        });
        f.ok("win.close", none());
        assert_eq!(f.s.windows.len(), 1);
        assert_eq!(f.s.windows[0].pick.as_ref().unwrap().done, Some(PickResult::Cancelled));
    }

    #[test]
    fn palette_y_help_abren_la_paleta() {
        let mut f = fx();
        f.ok("win.palette", none());
        assert!(matches!(f.s.window(f.win).unwrap().modals.last(), Some(nido_core::state::Modal::Palette)));
        f.ok("win.palette", none());
        assert!(f.s.window(f.win).unwrap().modals.is_empty());
        f.ok("win.help", none());
        assert!(matches!(f.s.window(f.win).unwrap().modals.last(), Some(nido_core::state::Modal::Help)));
    }

    #[test]
    fn menu_sobre_un_archivo_ajusta_la_seleccion_y_pide_apps() {
        let mut f = fx();
        f.select(&["a.txt"]);
        let b = f.id("b.png");
        f.pane_mut().listing.by_path_mut(std::path::Path::new("/p/b.png")).unwrap().mime =
            Some(Mime("image/png".into()));
        f.ok("win.context_menu", ActionArgs::new().with("entry", eid(b)).with("x", 10.0).with("y", 20));
        let m = menu(&f).unwrap();
        assert_eq!(m.context, MenuContext::File);
        assert_eq!(m.entry, Some(b));
        assert_eq!(m.pos, Point::new(10.0, 20.0));
        assert_eq!(m.pane, Some(f.pane().id));
        let ids: Vec<_> = f.pane().selection.ids.iter().copied().collect();
        assert_eq!(ids, vec![b], "la selección pasó a la entrada del clic");
        let cmds = f.take();
        assert!(
            matches!(&cmds[..], [Command::QueryApps { reply, mime }] if Some(*reply) == m.reply && mime == "image/png")
        );
    }

    #[test]
    fn menu_sobre_una_entrada_ya_seleccionada_respeta_toda_la_seleccion() {
        let mut f = fx();
        f.select(&["a.txt", "b.png"]);
        let a = f.id("a.txt");
        f.ok("win.context_menu", ActionArgs::new().with("entry", eid(a)));
        assert_eq!(f.pane().selection.ids.len(), 2);
        assert_eq!(menu(&f).unwrap().context, MenuContext::File);
    }

    #[test]
    fn menu_sobre_carpeta_vacio_papelera_barra_y_pestana() {
        let mut f = fx();
        let d = f.id("d");
        f.ok("win.context_menu", ActionArgs::new().with("entry", eid(d)));
        let m = menu(&f).unwrap();
        assert_eq!((m.context, m.reply), (MenuContext::Dir, None));
        assert!(f.take().is_empty(), "las carpetas no piden apps");

        f.select(&["a.txt"]);
        f.ok("win.context_menu", ActionArgs::new().with("empty", true));
        assert_eq!(menu(&f).unwrap().context, MenuContext::Empty);
        assert!(f.pane().selection.ids.is_empty());

        f.ok("win.context_menu", ActionArgs::new().with("device", ActionArgs::id_value(4)));
        let m = menu(&f).unwrap();
        assert_eq!((m.context, m.target), (MenuContext::Sidebar, Some(MenuTarget::Device(DeviceId(4)))));
        f.ok("win.context_menu", ActionArgs::new().with("place", 2));
        assert_eq!(menu(&f).unwrap().target, Some(MenuTarget::Place(2)));

        f.ok("win.context_menu", ActionArgs::new().with("tab", ActionArgs::id_value(9)));
        let m = menu(&f).unwrap();
        assert_eq!((m.context, m.target), (MenuContext::Tab, Some(MenuTarget::Tab(TabId(9)))));

        f.pane_mut().location = Location::Trash;
        f.ok("win.context_menu", none());
        assert_eq!(menu(&f).unwrap().context, MenuContext::Trash);
    }

    #[test]
    fn menu_del_encabezado_lleva_la_columna_y_no_toca_la_seleccion() {
        let mut f = fx();
        f.select(&["a.txt"]);
        let sel = f.pane().selection.clone();
        f.ok("win.context_menu", ActionArgs::new().with("header", true).with("column", "size"));
        let m = menu(&f).unwrap();
        assert_eq!(m.context, MenuContext::Header);
        assert_eq!(m.target, Some(MenuTarget::Column(ColumnId("size".into()))));
        assert_eq!((m.pane, m.entry, m.reply), (Some(f.pane().id), None, None));
        assert_eq!(f.pane().selection, sel);
        assert!(f.take().is_empty());
        // Sin `column` también abre (clic en el hueco a la derecha de la última columna).
        f.ok("win.context_menu", ActionArgs::new().with("header", true));
        assert_eq!(menu(&f).unwrap().target, None);
    }

    #[test]
    fn menu_con_el_teclado_usa_la_seleccion_o_el_vacio() {
        let mut f = fx();
        f.ok("win.context_menu", none());
        assert_eq!(menu(&f).unwrap().context, MenuContext::Empty);
        f.select(&["a.txt"]);
        f.ok("win.context_menu", none());
        let m = menu(&f).unwrap();
        assert_eq!(m.context, MenuContext::File);
        assert_eq!(m.entry, Some(f.id("a.txt")));
        f.select(&["d"]);
        f.ok("win.context_menu", none());
        assert_eq!(menu(&f).unwrap().context, MenuContext::Dir);
    }

    #[test]
    fn escape_cierra_la_barra_de_ruta() {
        let mut f = fx();
        f.pane_mut().filter.pattern = "a".into();
        f.ok("nav.edit_path", none());
        assert!(f.s.window(f.win).unwrap().editing_path);
        f.ok("win.escape", none());
        // Primero la barra; el filtro queda para el siguiente escape.
        assert!(!f.s.window(f.win).unwrap().editing_path);
        assert_eq!(f.pane_mut().filter.pattern, "a");
        f.ok("win.escape", none());
        assert!(f.pane_mut().filter.pattern.is_empty());
    }

    #[test]
    fn escape_cierra_en_orden() {
        let mut f = fx();
        f.pane_mut().filter.pattern = "a".into();
        f.s.window_mut(f.win).unwrap().modals.push(Modal::ConfirmEmptyTrash);
        f.s.window_mut(f.win).unwrap().palette = Some("x".into());
        f.ok("win.context_menu", none());
        f.take();
        f.ok("win.escape", none());
        assert!(menu(&f).is_none());
        assert!(f.s.window(f.win).unwrap().palette.is_some());
        f.ok("win.escape", none());
        assert!(f.s.window(f.win).unwrap().palette.is_none());
        assert_eq!(f.s.window(f.win).unwrap().modals.len(), 1);
        f.ok("win.escape", none());
        assert!(f.s.window(f.win).unwrap().modals.is_empty());
        assert_eq!(f.pane().filter.pattern, "a");
        f.ok("win.escape", none());
        assert_eq!(f.pane().filter.pattern, "");
        f.ok("win.escape", none());
        assert!(f.take().is_empty());
    }

    #[test]
    fn escape_sobre_un_conflicto_cancela_el_trabajo() {
        let mut f = fx();
        f.s.window_mut(f.win).unwrap().modals.push(Modal::Conflict {
            job: JobId(3),
            src: "/a".into(),
            dst: "/b".into(),
            both_dirs: false,
        });
        f.ok("win.escape", none());
        assert_eq!(
            f.take(),
            vec![Command::JobAnswer { job: JobId(3), answer: ConflictAnswer::Cancel, apply_to_all: false }]
        );
    }

    #[test]
    fn reload_config_manda_el_plugin_reservado() {
        let mut f = fx();
        f.ok("win.reload_config", none());
        assert!(matches!(&f.take()[..], [Command::ReloadConfig]));
    }
}
