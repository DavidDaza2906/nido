//! `open.*`: abrir con la app por defecto o con otra, terminal, propiedades.

use crate::act_if;
use crate::common::*;
use nido_core::action::{ActionArgs, Ctx, Query, Registry};
use nido_core::command::Command;
use nido_core::ids::{AppId, ReplyId};
use nido_core::location::Location;
use nido_core::state::{Modal, Pane};
use std::path::PathBuf;

pub(crate) fn register(r: &mut Registry) {
    r.replace(act_if("open.default", "Abrir con la aplicación predeterminada", "document-open", default, files_ok));
    r.replace(act_if("open.with", "Abrir con…", "document-open", with, any_ok).hidden_from_palette());
    r.replace(act_if("open.with_dialog", "Abrir con otra aplicación…", "document-open", with_dialog, any_ok));
    r.replace(act_if("open.terminal", "Abrir una terminal aquí", "utilities-terminal", terminal, terminal_ok));
    r.replace(act_if("open.properties", "Propiedades", "document-properties", properties, props_ok));
}

fn any_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| has_files(p) && !item_paths(p, q.args).is_empty())
}

/// Hay algo que no es carpeta (las carpetas se abren con `nav.open`).
fn files_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| {
        has_files(p) && (!q.args.paths("paths").is_empty() || item_entries(p, q.args).iter().any(|e| !e.is_dir_like()))
    })
}

fn default(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let paths: Vec<PathBuf> = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("open.default"))?;
        let explicit = args.paths("paths");
        if explicit.is_empty() {
            item_entries(p, args).into_iter().filter(|e| !e.is_dir_like()).map(|e| e.path.clone()).collect()
        } else {
            explicit
        }
    };
    if !paths.is_empty() {
        ctx.send(Command::Open { paths, with: None, activation_token: None });
    }
    Ok(())
}

/// El MIME de lo primero que hay bajo el cursor, si ya se resolvió.
fn first_mime(p: &Pane, args: &ActionArgs) -> Option<String> {
    item_entries(p, args).first().and_then(|e| e.mime.as_ref()).map(|m| m.0.clone())
}

/// Abre con `app`. Con `set_default = true` además la deja como predeterminada para el MIME
/// del primer archivo (si ya se conoce). Sin `app` abre el diálogo.
fn with(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let Some(app) = args.str("app").filter(|a| !a.is_empty()) else {
        return with_dialog(ctx, args);
    };
    let (paths, mime) = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("open.with"))?;
        (item_paths(p, args), first_mime(p, args))
    };
    if paths.is_empty() {
        return Ok(());
    }
    let app = AppId(app.to_string());
    if args.bool("set_default").unwrap_or(false)
        && let Some(mime) = mime
    {
        ctx.send(Command::SetDefaultApp { mime, app: app.clone() });
    }
    ctx.send(Command::Open { paths, with: Some(app), activation_token: None });
    if let Some(w) = ctx.win_mut() {
        w.modals.retain(|m| !matches!(m, Modal::OpenWith { .. }));
    }
    Ok(())
}

/// Abre el diálogo "Abrir con" y pide la lista de apps para el MIME (`mime` en los argumentos
/// lo fuerza; `*` = todas las instaladas).
fn with_dialog(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let (paths, mime) = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("open.with_dialog"))?;
        (item_paths(p, args), args.str("mime").map(str::to_string).or_else(|| first_mime(p, args)))
    };
    if paths.is_empty() {
        return Ok(());
    }
    let mime = mime.unwrap_or_else(|| "*".into());
    let reply = ReplyId::fresh();
    let wid = ctx.window;
    if let Some(w) = ctx.state.window_mut(wid) {
        push_modal(w, Modal::OpenWith { paths, mime: mime.clone(), reply });
    }
    ctx.send(Command::QueryApps { reply, mime });
    Ok(())
}

/// La carpeta para la terminal: `path`, la carpeta bajo `entry`, o la del panel.
fn terminal_dir(p: &Pane, args: &ActionArgs) -> Option<PathBuf> {
    if let Some(d) = args.path("path") {
        return Some(d);
    }
    if args.entry("entry").is_some()
        && let Some(e) = item_entries(p, args).first()
        && e.is_dir_like()
        && !matches!(p.location, Location::Trash)
    {
        return Some(e.path.clone());
    }
    match &p.location {
        Location::Local(d) => Some(d.clone()),
        Location::Search { root, .. } => Some(root.clone()),
        _ => None,
    }
}

fn terminal_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| terminal_dir(p, q.args).is_some())
}

fn terminal(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let dir = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("open.terminal"))?;
        terminal_dir(p, args).ok_or_else(|| bad("open.terminal", "path", "aquí no hay una carpeta local"))?
    };
    ctx.send(Command::OpenTerminal { dir, activation_token: None });
    Ok(())
}

/// Rutas para propiedades: las seleccionadas o, sin nada, la carpeta del panel.
fn props_paths(p: &Pane, args: &ActionArgs) -> Vec<PathBuf> {
    let v = item_paths(p, args);
    if v.is_empty() { p.location.path().map(|d| d.to_path_buf()).into_iter().collect() } else { v }
}

fn props_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| has_files(p) && !props_paths(p, q.args).is_empty())
}

fn properties(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let paths = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("open.properties"))?;
        props_paths(p, args)
    };
    if paths.is_empty() {
        return Ok(());
    }
    let reply = ReplyId::fresh();
    let wid = ctx.window;
    if let Some(w) = ctx.state.window_mut(wid) {
        push_modal(w, Modal::Properties { paths: paths.clone(), reply });
    }
    ctx.send(Command::DirSize { reply, paths });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use nido_core::ActionError;
    use nido_core::entry::Mime;

    fn fx() -> Fx {
        Fx::new("/p", &["a.txt", "b.png", "d/"])
    }

    fn set_mime(f: &mut Fx, name: &str, mime: &str) {
        let id = f.id(name);
        f.pane_mut().listing.by_path_mut(&PathBuf::from("/p").join(name)).unwrap().mime = Some(Mime(mime.into()));
        let _ = id;
    }

    #[test]
    fn default_abre_solo_los_archivos() {
        let mut f = fx();
        f.select(&["a.txt", "d"]);
        f.ok("open.default", none());
        assert_eq!(
            f.take(),
            vec![Command::Open { paths: vec!["/p/a.txt".into()], with: None, activation_token: None }]
        );
        f.select(&["d"]);
        assert!(!f.enabled("open.default", &none()));
    }

    #[test]
    fn with_app_abre_y_fija_predeterminada() {
        let mut f = fx();
        set_mime(&mut f, "b.png", "image/png");
        f.select(&["b.png"]);
        f.ok("open.with", ActionArgs::new().with("app", "gimp").with("set_default", true));
        assert_eq!(
            f.take(),
            vec![
                Command::SetDefaultApp { mime: "image/png".into(), app: AppId("gimp".into()) },
                Command::Open {
                    paths: vec!["/p/b.png".into()],
                    with: Some(AppId("gimp".into())),
                    activation_token: None
                },
            ]
        );
        // Sin set_default, solo abre.
        f.ok("open.with", ActionArgs::new().with("app", "gimp"));
        assert!(matches!(&f.take()[..], [Command::Open { .. }]));
    }

    #[test]
    fn with_sin_app_abre_el_dialogo() {
        let mut f = fx();
        set_mime(&mut f, "b.png", "image/png");
        f.select(&["b.png"]);
        f.ok("open.with_dialog", none());
        let cmds = f.take();
        let Command::QueryApps { reply, mime } = &cmds[0] else { panic!("{cmds:?}") };
        assert_eq!(mime, "image/png");
        assert_eq!(
            f.s.window(f.win).unwrap().modals,
            vec![Modal::OpenWith { paths: vec!["/p/b.png".into()], mime: "image/png".into(), reply: *reply }]
        );
        // `app` confirma desde el diálogo y lo cierra.
        f.ok("open.with", ActionArgs::new().with("app", "krita"));
        assert!(f.s.window(f.win).unwrap().modals.is_empty());
        // Sin MIME conocido pide todas las apps; `mime` lo fuerza.
        f.take();
        f.select(&["a.txt"]);
        f.ok("open.with_dialog", none());
        assert!(matches!(&f.take()[..], [Command::QueryApps { mime, .. }] if mime == "*"));
        f.ok("open.with", none());
        assert!(matches!(&f.take()[..], [Command::QueryApps { .. }]));
        f.ok("open.with_dialog", ActionArgs::new().with("mime", "text/plain"));
        assert!(matches!(&f.take()[..], [Command::QueryApps { mime, .. }] if mime == "text/plain"));
    }

    #[test]
    fn terminal_en_la_carpeta_o_en_la_de_abajo() {
        let mut f = fx();
        f.ok("open.terminal", none());
        assert_eq!(f.take(), vec![Command::OpenTerminal { dir: "/p".into(), activation_token: None }]);
        let d = f.id("d");
        f.ok("open.terminal", ActionArgs::new().with("entry", eid(d)));
        assert_eq!(f.take(), vec![Command::OpenTerminal { dir: "/p/d".into(), activation_token: None }]);
        let a = f.id("a.txt");
        f.ok("open.terminal", ActionArgs::new().with("entry", eid(a)));
        assert_eq!(f.take(), vec![Command::OpenTerminal { dir: "/p".into(), activation_token: None }]);
        f.pane_mut().location = Location::Trash;
        assert!(!f.enabled("open.terminal", &none()));
        assert!(matches!(f.run("open.terminal", none()), Err(ActionError::Disabled(_))));
    }

    #[test]
    fn properties_abre_dialogo_y_pide_tamanos() {
        let mut f = fx();
        f.select(&["a.txt", "d"]);
        f.ok("open.properties", none());
        let cmds = f.take();
        let Command::DirSize { reply, paths } = &cmds[0] else { panic!("{cmds:?}") };
        assert_eq!(paths, &vec![PathBuf::from("/p/a.txt"), PathBuf::from("/p/d")]);
        assert_eq!(f.s.window(f.win).unwrap().modals, vec![Modal::Properties { paths: paths.clone(), reply: *reply }]);
        // Sin selección: la propia carpeta.
        f.pane_mut().selection.ids.clear();
        f.pane_mut().cursor = None;
        f.ok("open.properties", none());
        assert!(matches!(&f.take()[..], [Command::DirSize { paths, .. }] if paths == &vec![PathBuf::from("/p")]));
    }
}
