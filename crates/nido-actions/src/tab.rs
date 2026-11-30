//! `tab.*`: pestañas de la ventana.

use crate::common::*;
use crate::{act, act_if};
use nido_core::action::{ActionArgs, Ctx, Query, Registry};
use nido_core::location::Location;
use nido_core::state::{Panes, Side, Window};

/// Cuántas pestañas cerradas se recuerdan para `tab.reopen`.
const CLOSED_MAX: usize = 20;

pub(crate) fn register(r: &mut Registry) {
    r.replace(act("tab.new", "Pestaña nueva", "tab-new", new));
    r.replace(act_if("tab.close", "Cerrar la pestaña", "tab-close", close, tab_ok));
    r.replace(act_if("tab.next", "Pestaña siguiente", "go-next", next, many_ok));
    r.replace(act_if("tab.prev", "Pestaña anterior", "go-previous", prev, many_ok));
    r.replace(act_if("tab.reopen", "Reabrir la pestaña cerrada", "tab-new", reopen, reopen_ok));
    r.replace(act_if("tab.goto", "Ir a la pestaña…", "", goto, goto_ok).hidden_from_palette());
    r.replace(act_if("tab.move_left", "Mover la pestaña a la izquierda", "go-previous", move_left, left_ok));
    r.replace(act_if("tab.move_right", "Mover la pestaña a la derecha", "go-next", move_right, right_ok));
    r.replace(act_if("tab.move_to", "Mover la pestaña a una posición", "", move_to, move_to_ok).hidden_from_palette());
    r.replace(
        act_if("tab.to_pane", "Llevar la pestaña a un panel", "view-split-left-right", to_pane, to_pane_ok)
            .hidden_from_palette(),
    );
}

/// El índice de la pestaña `tab` de los argumentos, o el de la activa.
fn index_of(w: &Window, args: &ActionArgs) -> Option<usize> {
    match args.tab() {
        Some(t) => w.tabs.iter().position(|x| x.id == t),
        None => Some(w.active_tab.min(w.tabs.len().saturating_sub(1))),
    }
}

fn tab_ok(q: &Query) -> bool {
    q.win().is_some_and(|w| index_of(w, q.args).is_some())
}

fn many_ok(q: &Query) -> bool {
    q.win().is_some_and(|w| w.tabs.len() > 1)
}

fn new(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let like = ctx.target_pane(args).map(look);
    let loc = match args.path("path") {
        Some(p) => Location::Local(p),
        None => ctx.target_pane(args).map(|p| p.location.clone()).ok_or_else(|| no_pane("tab.new"))?,
    };
    open_tab(ctx, loc, like);
    Ok(())
}

/// Cierra una pestaña y recuerda su ubicación. Si era la última cierra la ventana.
fn close(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let last = {
        let w = ctx.win().ok_or_else(|| no_pane("tab.close"))?;
        let i = index_of(w, args).ok_or_else(|| bad("tab.close", "tab", "esa pestaña no existe"))?;
        if w.tabs.len() == 1 { None } else { Some(i) }
    };
    let Some(i) = last else {
        return crate::win::close_window(ctx);
    };
    let w = ctx.win_mut().ok_or_else(|| no_pane("tab.close"))?;
    let closed = w.tabs.remove(i);
    w.closed_tabs.push(closed.panes.focused().location.clone());
    if w.closed_tabs.len() > CLOSED_MAX {
        w.closed_tabs.remove(0);
    }
    if i < w.active_tab {
        w.active_tab -= 1;
    }
    w.active_tab = w.active_tab.min(w.tabs.len() - 1);
    Ok(())
}

fn cycle(ctx: &mut Ctx, forward: bool) -> R {
    let w = ctx.win_mut().ok_or_else(|| no_pane("tab.next"))?;
    let n = w.tabs.len();
    if n > 1 {
        w.active_tab = if forward { (w.active_tab + 1) % n } else { (w.active_tab + n - 1) % n };
    }
    Ok(())
}

fn next(ctx: &mut Ctx, _args: &ActionArgs) -> R {
    cycle(ctx, true)
}

fn prev(ctx: &mut Ctx, _args: &ActionArgs) -> R {
    cycle(ctx, false)
}

fn reopen_ok(q: &Query) -> bool {
    q.win().is_some_and(|w| !w.closed_tabs.is_empty())
}

fn reopen(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let Some(loc) = ctx.win_mut().and_then(|w| w.closed_tabs.pop()) else { return Ok(()) };
    let like = ctx.target_pane(args).map(look);
    open_tab(ctx, loc, like);
    Ok(())
}

/// A qué pestaña (0-based) lleva `tab` (el id, sin caso especial) o, si no hay, `n` (1-based;
/// como en los navegadores, el 9 es la última).
fn goto_index(w: &Window, args: &ActionArgs) -> Option<usize> {
    if let Some(t) = args.tab() {
        return w.tabs.iter().position(|x| x.id == t);
    }
    let n = usize::try_from(args.int("n")?).ok()?;
    match n {
        0 => None,
        9 => Some(w.tabs.len() - 1),
        n if n <= w.tabs.len() => Some(n - 1),
        _ => None,
    }
}

fn goto_ok(q: &Query) -> bool {
    q.win().is_some_and(|w| goto_index(w, q.args).is_some())
}

fn goto(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let w = ctx.win_mut().ok_or_else(|| no_pane("tab.goto"))?;
    let i = goto_index(w, args).ok_or_else(|| bad("tab.goto", "n", "no hay esa pestaña"))?;
    w.active_tab = i;
    Ok(())
}

fn left_ok(q: &Query) -> bool {
    q.win().is_some_and(|w| index_of(w, q.args).is_some_and(|i| i > 0))
}

fn right_ok(q: &Query) -> bool {
    q.win().is_some_and(|w| index_of(w, q.args).is_some_and(|i| i + 1 < w.tabs.len()))
}

/// Mueve la pestaña una posición. Si era la activa, la activa sigue siendo la misma.
fn shift(ctx: &mut Ctx, args: &ActionArgs, delta: isize, id: &'static str) -> R {
    let w = ctx.win_mut().ok_or_else(|| no_pane(id))?;
    let i = index_of(w, args).ok_or_else(|| bad(id, "tab", "esa pestaña no existe"))?;
    let Some(j) = i.checked_add_signed(delta).filter(|j| *j < w.tabs.len()) else { return Ok(()) };
    let active = w.tabs[w.active_tab.min(w.tabs.len() - 1)].id;
    w.tabs.swap(i, j);
    w.active_tab = w.tabs.iter().position(|t| t.id == active).unwrap_or(0);
    Ok(())
}

fn move_left(ctx: &mut Ctx, args: &ActionArgs) -> R {
    shift(ctx, args, -1, "tab.move_left")
}

fn move_right(ctx: &mut Ctx, args: &ActionArgs) -> R {
    shift(ctx, args, 1, "tab.move_right")
}

/// La posición de destino de `tab.move_to`: `to` (0-based) acotada a la última pestaña.
fn move_target(w: &Window, args: &ActionArgs) -> Option<usize> {
    let to = usize::try_from(args.int("to")?).ok()?;
    Some(to.min(w.tabs.len().checked_sub(1)?))
}

fn move_to_ok(q: &Query) -> bool {
    q.win().is_some_and(|w| index_of(w, q.args).is_some() && move_target(w, q.args).is_some())
}

/// Lleva la pestaña `tab` (o la activa) a la posición `to`. La activa sigue siendo la misma
/// pestaña (RFC 0009).
fn move_to(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let w = ctx.win_mut().ok_or_else(|| no_pane("tab.move_to"))?;
    let i = index_of(w, args).ok_or_else(|| bad("tab.move_to", "tab", "esa pestaña no existe"))?;
    let to = move_target(w, args).ok_or_else(|| bad("tab.move_to", "to", "falta la posición (≥ 0)"))?;
    let active = w.tabs[w.active_tab.min(w.tabs.len() - 1)].id;
    let t = w.tabs.remove(i);
    w.tabs.insert(to, t);
    w.active_tab = w.tabs.iter().position(|t| t.id == active).unwrap_or(0);
    Ok(())
}

/// El lado de la pestaña activa al que apunta `pane` o `side`.
fn to_pane_side(w: &Window, args: &ActionArgs) -> Option<Side> {
    if let Some(id) = args.pane() {
        return match &w.tab().panes {
            Panes::Single(p) => (p.id == id).then_some(Side::Left),
            Panes::Split { left, right, .. } => {
                if left.id == id {
                    Some(Side::Left)
                } else {
                    (right.id == id).then_some(Side::Right)
                }
            }
        };
    }
    match args.str("side")? {
        "left" => Some(Side::Left),
        "right" => Some(Side::Right),
        _ => None,
    }
}

fn to_pane_ok(q: &Query) -> bool {
    let Some(w) = q.win() else { return false };
    let Some(t) = q.args.tab() else { return false };
    t != w.tab().id && w.tabs.iter().any(|x| x.id == t) && to_pane_side(w, q.args).is_some()
}

/// Mueve el panel con foco de la pestaña `tab` a un panel de la pestaña activa (RFC 0009): la
/// pestaña de origen desaparece pero el `Pane` se conserva entero (historial, selección,
/// listado). Con un solo panel destino, `right` lo agrega como segundo panel y `left` reemplaza
/// el que había; con dos, reemplaza el de ese lado. El panel movido queda con el foco.
fn to_pane(ctx: &mut Ctx, args: &ActionArgs) -> R {
    // Un panel de relleno para sacar el par sin clonar listados.
    let hueco = make_pane(ctx.state, Location::Trash, None);
    let w = ctx.win_mut().ok_or_else(|| no_pane("tab.to_pane"))?;
    let t = args.tab().ok_or_else(|| bad("tab.to_pane", "tab", "falta la pestaña"))?;
    let side = to_pane_side(w, args).ok_or_else(|| bad("tab.to_pane", "pane", "falta el panel o el lado"))?;
    let active = w.tab().id;
    if t == active {
        return Err(bad("tab.to_pane", "tab", "la pestaña activa ya está a la vista"));
    }
    let i = w.tabs.iter().position(|x| x.id == t).ok_or_else(|| bad("tab.to_pane", "tab", "esa pestaña no existe"))?;
    let moved = match w.tabs.remove(i).panes {
        Panes::Single(p) => p,
        Panes::Split { left, right, focus, .. } => {
            if focus == Side::Left {
                left
            } else {
                right
            }
        }
    };
    w.active_tab = w.tabs.iter().position(|x| x.id == active).unwrap_or(0);
    let tab = w.tab_mut();
    tab.panes = match std::mem::replace(&mut tab.panes, Panes::Single(hueco)) {
        Panes::Single(old) => match side {
            Side::Left => Panes::Single(moved),
            Side::Right => Panes::Split { left: old, right: moved, focus: Side::Right, ratio: 0.5 },
        },
        Panes::Split { left, right, ratio, .. } => match side {
            Side::Left => Panes::Split { left: moved, right, focus: Side::Left, ratio },
            Side::Right => Panes::Split { left, right: moved, focus: Side::Right, ratio },
        },
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use nido_core::ActionError;
    use nido_core::command::Command;

    /// Una ventana con tres pestañas: /a, /b, /c, activa la primera.
    fn fx3() -> Fx {
        let mut f = Fx::new("/a", &[]);
        f.ok("tab.new", ActionArgs::new().with("path", "/b"));
        f.ok("tab.new", ActionArgs::new().with("path", "/c"));
        f.take();
        f.s.window_mut(f.win).unwrap().active_tab = 0;
        f
    }

    fn locs(f: &Fx) -> Vec<Location> {
        f.s.window(f.win).unwrap().tabs.iter().map(|t| t.panes.focused().location.clone()).collect()
    }

    fn active(f: &Fx) -> usize {
        f.s.window(f.win).unwrap().active_tab
    }

    #[test]
    fn new_abre_a_continuacion_y_activa() {
        let mut f = Fx::new("/a", &["x"]);
        f.ok("tab.new", none());
        assert_eq!(locs(&f), vec![Location::local("/a"), Location::local("/a")]);
        assert_eq!(active(&f), 1);
        assert!(matches!(&f.take()[..], [Command::List { loc, .. }] if *loc == Location::local("/a")));
        // Con ruta explícita y en el medio.
        f.s.window_mut(f.win).unwrap().active_tab = 0;
        f.ok("tab.new", ActionArgs::new().with("path", "/z"));
        assert_eq!(locs(&f)[1], Location::local("/z"));
        assert_eq!(active(&f), 1);
    }

    #[test]
    fn close_recuerda_y_ajusta_la_activa() {
        let mut f = fx3();
        f.s.window_mut(f.win).unwrap().active_tab = 2;
        f.ok("tab.close", none());
        assert_eq!(locs(&f), vec![Location::local("/a"), Location::local("/b")]);
        assert_eq!(active(&f), 1);
        assert_eq!(f.s.window(f.win).unwrap().closed_tabs, vec![Location::local("/c")]);
        // Cerrar una que está antes de la activa mantiene la misma pestaña activa.
        let first = f.s.window(f.win).unwrap().tabs[0].id;
        f.ok("tab.close", ActionArgs::new().with("tab", ActionArgs::id_value(first.0)));
        assert_eq!(locs(&f), vec![Location::local("/b")]);
        assert_eq!(active(&f), 0);
    }

    #[test]
    fn close_de_la_ultima_cierra_la_ventana() {
        let mut f = Fx::new("/a", &[]);
        f.ok("tab.close", none());
        assert!(f.s.windows.is_empty());
        let mut g = Fx::new("/a", &[]);
        assert!(matches!(
            g.run("tab.close", ActionArgs::new().with("tab", 999_999_999)),
            Err(ActionError::Disabled(_))
        ));
    }

    #[test]
    fn next_prev_dan_la_vuelta() {
        let mut f = fx3();
        f.ok("tab.next", none());
        assert_eq!(active(&f), 1);
        f.ok("tab.next", none());
        f.ok("tab.next", none());
        assert_eq!(active(&f), 0);
        f.ok("tab.prev", none());
        assert_eq!(active(&f), 2);
        let g = Fx::new("/a", &[]);
        assert!(!g.enabled("tab.next", &none()) && !g.enabled("tab.prev", &none()));
    }

    #[test]
    fn reopen_recupera_la_ultima_cerrada() {
        let mut f = fx3();
        assert!(!f.enabled("tab.reopen", &none()));
        f.s.window_mut(f.win).unwrap().active_tab = 2;
        f.ok("tab.close", none());
        f.ok("tab.close", none());
        assert_eq!(f.s.window(f.win).unwrap().closed_tabs.len(), 2);
        assert!(f.enabled("tab.reopen", &none()));
        f.take();
        f.ok("tab.reopen", none());
        assert_eq!(f.pane().location, Location::local("/b"));
        assert_eq!(f.s.window(f.win).unwrap().closed_tabs, vec![Location::local("/c")]);
        assert!(matches!(&f.take()[..], [Command::List { .. }]));
        f.ok("tab.reopen", none());
        assert_eq!(f.pane().location, Location::local("/c"));
        assert!(!f.enabled("tab.reopen", &none()));
    }

    #[test]
    fn goto_por_numero_y_el_nueve_es_la_ultima() {
        let mut f = fx3();
        f.ok("tab.goto", ActionArgs::new().with("n", 2));
        assert_eq!(active(&f), 1);
        f.ok("tab.goto", ActionArgs::new().with("n", 9));
        assert_eq!(active(&f), 2);
        f.ok("tab.goto", ActionArgs::new().with("n", 1));
        assert_eq!(active(&f), 0);
        assert!(!f.enabled("tab.goto", &ActionArgs::new().with("n", 5)));
        assert!(!f.enabled("tab.goto", &ActionArgs::new().with("n", 0)));
        assert!(matches!(f.run("tab.goto", ActionArgs::new().with("n", 5)), Err(ActionError::Disabled(_))));
    }

    #[test]
    fn move_intercambia_y_la_activa_sigue_a_su_pestana() {
        let mut f = fx3();
        assert!(!f.enabled("tab.move_left", &none()));
        f.ok("tab.move_right", none());
        assert_eq!(locs(&f), vec![Location::local("/b"), Location::local("/a"), Location::local("/c")]);
        assert_eq!(active(&f), 1, "la activa era /a y se fue con ella");
        f.ok("tab.move_left", none());
        assert_eq!(locs(&f)[0], Location::local("/a"));
        assert_eq!(active(&f), 0);
        // Mover otra por id no cambia cuál está activa.
        let c = f.s.window(f.win).unwrap().tabs[2].id;
        let args = ActionArgs::new().with("tab", ActionArgs::id_value(c.0));
        assert!(!f.enabled("tab.move_right", &args));
        f.ok("tab.move_left", args);
        assert_eq!(locs(&f), vec![Location::local("/a"), Location::local("/c"), Location::local("/b")]);
        assert_eq!(active(&f), 0);
    }

    fn tab_id(f: &Fx, i: usize) -> nido_core::ids::TabId {
        f.s.window(f.win).unwrap().tabs[i].id
    }

    fn id_arg(id: nido_core::ids::TabId) -> ActionArgs {
        ActionArgs::new().with("tab", ActionArgs::id_value(id.0))
    }

    #[test]
    fn goto_por_id_sin_caso_especial_del_nueve() {
        let mut f = Fx::new("/a", &[]);
        for i in 0..11 {
            f.ok("tab.new", ActionArgs::new().with("path", format!("/t{i}")));
        }
        f.s.window_mut(f.win).unwrap().active_tab = 0;
        // La novena (índice 8) de doce: con `n = 9` caería en la última, con `tab` no.
        let novena = tab_id(&f, 8);
        f.ok("tab.goto", id_arg(novena));
        assert_eq!(active(&f), 8);
        // `tab` gana sobre `n`.
        let tercera = tab_id(&f, 2);
        f.ok("tab.goto", id_arg(tercera).with("n", 9));
        assert_eq!(active(&f), 2);
        assert!(!f.enabled("tab.goto", &ActionArgs::new().with("tab", 999_999_999)));
        assert!(matches!(f.run("tab.goto", ActionArgs::new().with("tab", 999_999_999)), Err(ActionError::Disabled(_))));
    }

    #[test]
    fn move_to_lleva_a_una_posicion_y_la_activa_sigue() {
        let mut f = fx3();
        let a = tab_id(&f, 0);
        f.ok("tab.move_to", id_arg(a).with("to", 2));
        assert_eq!(locs(&f), vec![Location::local("/b"), Location::local("/c"), Location::local("/a")]);
        assert_eq!(active(&f), 2, "la activa era /a y se fue con ella");
        // Sin `tab` mueve la activa; una posición pasada del final se acota.
        f.ok("tab.move_to", ActionArgs::new().with("to", 99));
        assert_eq!(active(&f), 2);
        // Mover otra no cambia cuál está activa.
        let b = tab_id(&f, 0);
        f.ok("tab.move_to", id_arg(b).with("to", 1));
        assert_eq!(locs(&f), vec![Location::local("/c"), Location::local("/b"), Location::local("/a")]);
        assert_eq!(active(&f), 2);
        assert!(!f.enabled("tab.move_to", &ActionArgs::new()), "sin `to`");
        assert!(!f.enabled("tab.move_to", &id_arg(nido_core::ids::TabId(1)).with("to", 0)));
    }

    #[test]
    fn to_pane_agrega_o_reemplaza_conservando_el_panel() {
        let mut f = fx3();
        // El panel de /b tiene historial propio que no debe perderse.
        let b = tab_id(&f, 1);
        let b_pane = f.s.window(f.win).unwrap().tabs[1].panes.focused().id;
        f.s.window_mut(f.win).unwrap().tabs[1].panes.focused_mut().history.back.push(Location::local("/viejo"));
        // A la derecha de un solo panel: lo agrega como segundo y le da el foco.
        f.ok("tab.to_pane", id_arg(b).with("side", "right"));
        let w = f.s.window(f.win).unwrap();
        assert_eq!(w.tabs.len(), 2);
        match &w.tab().panes {
            Panes::Split { left, right, focus, .. } => {
                assert_eq!(left.location, Location::local("/a"));
                assert_eq!((right.id, *focus), (b_pane, Side::Right));
                assert_eq!(right.history.back, vec![Location::local("/viejo")]);
            }
            otro => panic!("{otro:?}"),
        }
        assert!(w.closed_tabs.is_empty(), "moverla no es cerrarla");
        // Con dos paneles, por id de panel: reemplaza el de la izquierda.
        let c = tab_id(&f, 1);
        let left = f.s.window(f.win).unwrap().tab().panes.iter().next().unwrap().id;
        f.ok("tab.to_pane", id_arg(c).with("pane", ActionArgs::id_value(left.0)));
        let w = f.s.window(f.win).unwrap();
        assert_eq!(w.tabs.len(), 1);
        match &w.tab().panes {
            Panes::Split { left, right, focus, .. } => {
                assert_eq!(left.location, Location::local("/c"));
                assert_eq!(right.id, b_pane);
                assert_eq!(*focus, Side::Left);
            }
            otro => panic!("{otro:?}"),
        }
    }

    #[test]
    fn to_pane_con_un_solo_panel_a_la_izquierda_reemplaza() {
        let mut f = fx3();
        let c = tab_id(&f, 2);
        f.ok("tab.to_pane", id_arg(c).with("side", "left"));
        let w = f.s.window(f.win).unwrap();
        assert_eq!(w.tabs.len(), 2);
        assert_eq!(w.tab().panes.focused().location, Location::local("/c"));
        assert!(matches!(w.tab().panes, Panes::Single(_)));
        // La activa sigue siendo la misma pestaña aunque se quitó otra antes.
        let mut g = fx3();
        g.s.window_mut(g.win).unwrap().active_tab = 2;
        let a = tab_id(&g, 0);
        g.ok("tab.to_pane", id_arg(a).with("side", "right"));
        assert_eq!(g.s.window(g.win).unwrap().active_tab, 1);
    }

    #[test]
    fn to_pane_no_aplica_a_la_activa_ni_sin_destino() {
        let f = fx3();
        let activa = tab_id(&f, 0);
        let otra = tab_id(&f, 1);
        assert!(!f.enabled("tab.to_pane", &id_arg(activa).with("side", "left")));
        assert!(!f.enabled("tab.to_pane", &id_arg(otra)), "sin lado ni panel");
        assert!(!f.enabled("tab.to_pane", &id_arg(otra).with("side", "arriba")));
        assert!(!f.enabled("tab.to_pane", &ActionArgs::new().with("side", "left")));
        assert!(f.enabled("tab.to_pane", &id_arg(otra).with("side", "left")));
    }
}
