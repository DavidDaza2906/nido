//! `pane.*`: vista dividida (dos paneles en una pestaña).

use crate::common::*;
use crate::{act, act_if};
use nido_core::action::{ActionArgs, Ctx, Query, Registry};
use nido_core::command::JobSpec;
use nido_core::location::Location;
use nido_core::state::{Panes, Side};
use std::path::PathBuf;

pub(crate) fn register(r: &mut Registry) {
    r.replace(act_if("pane.focus", "Enfocar el panel", "", focus, focus_ok).hidden_from_palette());
    r.replace(act("pane.toggle_split", "Vista dividida", "view-split-left-right", toggle_split));
    r.replace(act_if("pane.focus_other", "Cambiar de panel", "go-next", focus_other, split_ok));
    r.replace(act_if("pane.copy_to_other", "Copiar al otro panel", "edit-copy", copy_to_other, to_other_ok));
    r.replace(act_if("pane.move_to_other", "Mover al otro panel", "edit-cut", move_to_other, move_to_other_ok));
    r.replace(act_if("pane.swap", "Intercambiar los paneles", "view-split-left-right", swap, split_ok));
    r.replace(act_if("pane.set_ratio", "Proporción de los paneles", "", set_ratio, ratio_ok).hidden_from_palette());
}

/// La proporción pedida, acotada a 0.1…0.9.
fn ratio_arg(args: &ActionArgs) -> Option<f32> {
    args.float("ratio").filter(|r| r.is_finite()).map(|r| (r as f32).clamp(0.1, 0.9))
}

fn ratio_ok(q: &Query) -> bool {
    split_ok(q) && ratio_arg(q.args).is_some()
}

/// Fija el ancho de la izquierda en la vista dividida (el separador lo manda al soltarse;
/// RFC 0009). Así la proporción vive en el estado y sobrevive a recrear la `Ui`.
fn set_ratio(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let r = ratio_arg(args).ok_or_else(|| bad("pane.set_ratio", "ratio", "falta ratio (0.1…0.9)"))?;
    let w = ctx.win_mut().ok_or_else(|| no_pane("pane.set_ratio"))?;
    match &mut w.tab_mut().panes {
        Panes::Split { ratio, .. } => {
            *ratio = r;
            Ok(())
        }
        Panes::Single(_) => Err(bad("pane.set_ratio", "ratio", "la pestaña no tiene vista dividida")),
    }
}

fn split_ok(q: &Query) -> bool {
    q.win().is_some_and(|w| w.tab().panes.other().is_some())
}

fn focus_ok(q: &Query) -> bool {
    q.args.pane().is_some_and(|id| q.win().is_some_and(|w| w.tabs.iter().any(|t| t.panes.iter().any(|p| p.id == id))))
}

/// Da el foco al panel `pane` (activando la pestaña que lo tiene).
fn focus(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let id = args.pane().ok_or_else(|| bad("pane.focus", "pane", "falta el panel"))?;
    let w = ctx.win_mut().ok_or_else(|| no_pane("pane.focus"))?;
    let i = w
        .tabs
        .iter()
        .position(|t| t.panes.iter().any(|p| p.id == id))
        .ok_or_else(|| bad("pane.focus", "pane", "ese panel no está en esta ventana"))?;
    w.active_tab = i;
    w.tabs[i].panes.focus(id);
    Ok(())
}

/// Parte la pestaña en dos (el panel nuevo muestra la misma carpeta) o vuelve a un solo panel
/// (se queda el que tiene el foco).
fn toggle_split(ctx: &mut Ctx, _args: &ActionArgs) -> R {
    let cmd = ctx.cmd;
    let wid = ctx.window;
    let split = ctx.win().ok_or_else(|| no_pane("pane.toggle_split"))?.tab().panes.other().is_some();
    if split {
        // Sin clonar el listado: se saca el par, se queda el panel con foco y se descarta el otro.
        let hueco = make_pane(ctx.state, Location::Trash, None);
        let w = ctx.win_mut().ok_or_else(|| no_pane("pane.toggle_split"))?;
        let old = std::mem::replace(&mut w.tab_mut().panes, Panes::Single(hueco));
        w.tab_mut().panes = match old {
            Panes::Split { left, right, focus, .. } => Panes::Single(if focus == Side::Left { left } else { right }),
            single => single,
        };
        return Ok(());
    }
    let (loc, like) = {
        let p = ctx.pane().ok_or_else(|| no_pane("pane.toggle_split"))?;
        (p.location.clone(), look(p))
    };
    let mut new = make_pane(ctx.state, loc, Some(like));
    list_or_mount(&mut new, cmd);
    let Some(w) = ctx.state.window_mut(wid) else { return Ok(()) };
    let tab = w.tab_mut();
    let Panes::Single(left) = std::mem::replace(&mut tab.panes, Panes::Single(new.clone())) else { return Ok(()) };
    tab.panes = Panes::Split { left, right: new, focus: Side::Left, ratio: 0.5 };
    Ok(())
}

fn focus_other(ctx: &mut Ctx, _args: &ActionArgs) -> R {
    let w = ctx.win_mut().ok_or_else(|| no_pane("pane.focus_other"))?;
    if let Panes::Split { focus, .. } = &mut w.tab_mut().panes {
        *focus = match *focus {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        };
    }
    Ok(())
}

/// Lo que se manda al otro panel: las rutas del panel de origen y la carpeta del otro.
fn transfer(q: &Query) -> Option<(Vec<PathBuf>, PathBuf)> {
    let w = q.win()?;
    let src = q.target_pane()?;
    let other = w.tab().panes.iter().find(|p| p.id != src.id)?;
    let dest = match &other.location {
        Location::Local(d) => d.clone(),
        _ => return None,
    };
    let paths = item_paths(src, q.args);
    (!paths.is_empty() && has_files(src)).then_some((paths, dest))
}

fn to_other_ok(q: &Query) -> bool {
    transfer(q).is_some()
}

fn move_to_other_ok(q: &Query) -> bool {
    transfer(q).is_some() && q.target_pane().is_some_and(|p| !on_trash(p))
}

fn send(ctx: &mut Ctx, args: &ActionArgs, mv: bool) -> R {
    let id = if mv { "pane.move_to_other" } else { "pane.copy_to_other" };
    let (paths, dest) = transfer(&ctx.query(args)).ok_or_else(|| bad(id, "pane", "no hay un panel de destino"))?;
    send_job(ctx, if mv { JobSpec::Move { sources: paths, dest } } else { JobSpec::Copy { sources: paths, dest } });
    Ok(())
}

fn copy_to_other(ctx: &mut Ctx, args: &ActionArgs) -> R {
    send(ctx, args, false)
}

fn move_to_other(ctx: &mut Ctx, args: &ActionArgs) -> R {
    send(ctx, args, true)
}

/// Intercambia los dos paneles. El foco se queda en el mismo panel (que cambia de lado).
fn swap(ctx: &mut Ctx, _args: &ActionArgs) -> R {
    let w = ctx.win_mut().ok_or_else(|| no_pane("pane.swap"))?;
    if let Panes::Split { left, right, focus, ratio } = &mut w.tab_mut().panes {
        std::mem::swap(left, right);
        *focus = match *focus {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        };
        *ratio = 1.0 - *ratio;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use nido_core::ActionError;
    use nido_core::command::Command;

    fn split(f: &mut Fx) {
        f.ok("pane.toggle_split", none());
        f.take();
        // El panel derecho va a otra carpeta.
        let Panes::Split { right, .. } = &mut f.s.window_mut(f.win).unwrap().tab_mut().panes else { panic!() };
        right.location = Location::local("/otra");
    }

    fn panes(f: &Fx) -> (nido_core::PaneId, nido_core::PaneId, Side) {
        match &f.s.window(f.win).unwrap().tab().panes {
            Panes::Split { left, right, focus, .. } => (left.id, right.id, *focus),
            _ => panic!("no hay split"),
        }
    }

    #[test]
    fn toggle_split_abre_y_cierra() {
        let mut f = Fx::new("/a", &["x"]);
        let id0 = f.pane().id;
        f.ok("pane.toggle_split", none());
        let (l, r, focus) = panes(&f);
        assert_eq!(l, id0);
        assert_ne!(r, id0);
        assert_eq!(focus, Side::Left);
        let w = f.s.window(f.win).unwrap();
        assert_eq!(w.tab().panes.other().unwrap().location, Location::local("/a"));
        assert!(matches!(&f.take()[..], [Command::List { pane, .. }] if *pane == r));
        // Cerrar deja el panel con foco.
        f.ok("pane.focus_other", none());
        f.ok("pane.toggle_split", none());
        assert!(matches!(&f.s.window(f.win).unwrap().tab().panes, Panes::Single(p) if p.id == r));
        assert!(f.take().is_empty());
    }

    #[test]
    fn focus_other_alterna_y_exige_split() {
        let mut f = Fx::new("/a", &[]);
        assert!(!f.enabled("pane.focus_other", &none()));
        split(&mut f);
        f.ok("pane.focus_other", none());
        assert_eq!(panes(&f).2, Side::Right);
        assert_eq!(f.pane().location, Location::local("/otra"));
        f.ok("pane.focus_other", none());
        assert_eq!(panes(&f).2, Side::Left);
    }

    #[test]
    fn focus_por_id_y_en_otra_pestana() {
        let mut f = Fx::new("/a", &[]);
        split(&mut f);
        let (l, r, _) = panes(&f);
        f.ok("pane.focus", ActionArgs::new().with("pane", ActionArgs::id_value(r.0)));
        assert_eq!(panes(&f).2, Side::Right);
        f.ok("pane.focus", ActionArgs::new().with("pane", ActionArgs::id_value(l.0)));
        assert_eq!(panes(&f).2, Side::Left);
        // Un panel de otra pestaña activa esa pestaña.
        f.ok("tab.new", ActionArgs::new().with("path", "/z"));
        assert_eq!(f.s.window(f.win).unwrap().active_tab, 1);
        f.ok("pane.focus", ActionArgs::new().with("pane", ActionArgs::id_value(r.0)));
        let w = f.s.window(f.win).unwrap();
        assert_eq!(w.active_tab, 0);
        assert_eq!(panes(&f).2, Side::Right);
        assert!(matches!(f.run("pane.focus", none()), Err(ActionError::Disabled(_))));
        assert!(matches!(
            f.run("pane.focus", ActionArgs::new().with("pane", 999_999_999)),
            Err(ActionError::Disabled(_))
        ));
    }

    #[test]
    fn copy_y_move_al_otro_panel() {
        let mut f = Fx::new("/a", &["x", "y"]);
        assert!(!f.enabled("pane.copy_to_other", &none()), "sin split no hay otro panel");
        split(&mut f);
        assert!(!f.enabled("pane.copy_to_other", &none()), "sin selección");
        f.select(&["x", "y"]);
        f.ok("pane.copy_to_other", none());
        let c = f.take();
        assert!(matches!(&c[..], [Command::Job { spec: JobSpec::Copy { sources, dest }, .. }]
            if sources == &vec![PathBuf::from("/a/x"), PathBuf::from("/a/y")] && dest == &PathBuf::from("/otra")));
        f.ok("pane.move_to_other", none());
        assert!(matches!(&f.take()[..], [Command::Job { spec: JobSpec::Move { .. }, .. }]));
        // Con el otro panel en la papelera no hay a dónde mandar.
        let Panes::Split { right, .. } = &mut f.s.window_mut(f.win).unwrap().tab_mut().panes else { panic!() };
        right.location = Location::Trash;
        assert!(!f.enabled("pane.copy_to_other", &none()));
    }

    #[test]
    fn swap_cambia_de_lado_pero_conserva_el_foco() {
        let mut f = Fx::new("/a", &[]);
        split(&mut f);
        let (l, r, _) = panes(&f);
        let focused = f.pane().id;
        f.ok("pane.swap", none());
        let (l2, r2, focus) = panes(&f);
        assert_eq!((l2, r2), (r, l));
        assert_eq!(focus, Side::Right);
        assert_eq!(f.pane().id, focused);
    }

    #[test]
    fn set_ratio_acota_y_exige_vista_dividida() {
        let mut f = Fx::new("/a", &[]);
        assert!(!f.enabled("pane.set_ratio", &ActionArgs::new().with("ratio", 0.3)));
        f.ok("pane.toggle_split", none());
        assert!(!f.enabled("pane.set_ratio", &none()), "sin ratio");
        f.ok("pane.set_ratio", ActionArgs::new().with("ratio", 0.3));
        let ratio = |f: &Fx| match &f.s.window(f.win).unwrap().tab().panes {
            Panes::Split { ratio, .. } => *ratio,
            _ => panic!("no está dividida"),
        };
        assert!((ratio(&f) - 0.3).abs() < 1e-6);
        f.ok("pane.set_ratio", ActionArgs::new().with("ratio", 5));
        assert!((ratio(&f) - 0.9).abs() < 1e-6);
        f.ok("pane.set_ratio", ActionArgs::new().with("ratio", -1.0));
        assert!((ratio(&f) - 0.1).abs() < 1e-6);
        // Vive en el estado: sobrevive a serializarlo.
        let text = toml::to_string(&f.s).expect("serializa");
        let back: nido_core::State = toml::from_str(&text).expect("lee");
        assert!(matches!(back.windows[0].tab().panes, Panes::Split { ratio, .. } if (ratio - 0.1).abs() < 1e-6));
    }
}
