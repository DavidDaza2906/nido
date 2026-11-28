//! `sel.*`: selección y cursor. El cursor se mueve en el orden en que la vista muestra las
//! entradas (`Pane::visible_order`): filtro y orden aplicados.

use crate::common::*;
use crate::{act, act_if};
use nido_core::action::{ActionArgs, Ctx, Query, Registry};
use nido_core::ids::EntryId;
use nido_core::sort::fold_str;
use nido_core::state::{Pane, ViewMode};

pub(crate) fn register(r: &mut Registry) {
    r.replace(act_if("sel.all", "Seleccionar todo", "edit-select-all", all, some_ok));
    r.replace(act("sel.none", "Quitar la selección", "edit-select-none", clear));
    r.replace(act_if("sel.invert", "Invertir la selección", "edit-select-invert", invert, some_ok));
    r.replace(act("sel.set", "Seleccionar", "", set).hidden_from_palette());
    r.replace(act("sel.toggle", "Alternar selección", "", toggle).hidden_from_palette());
    r.replace(act("sel.range", "Seleccionar hasta aquí", "", range).hidden_from_palette());
    r.replace(act("sel.rect", "Seleccionar rectángulo", "", rect).hidden_from_palette());
    r.replace(act_if("sel.next", "Siguiente", "", next, listing_ok).hidden_from_palette());
    r.replace(act_if("sel.prev", "Anterior", "", prev, listing_ok).hidden_from_palette());
    r.replace(act_if("sel.left", "Izquierda", "", left, grid_ok).hidden_from_palette());
    r.replace(act_if("sel.right", "Derecha", "", right, grid_ok).hidden_from_palette());
    r.replace(act_if("sel.page_down", "Página abajo", "", page_down, listing_ok).hidden_from_palette());
    r.replace(act_if("sel.page_up", "Página arriba", "", page_up, listing_ok).hidden_from_palette());
    r.replace(act_if("sel.first", "Primero", "", first, listing_ok).hidden_from_palette());
    r.replace(act_if("sel.last", "Último", "", last, listing_ok).hidden_from_palette());
    r.replace(act_if("sel.extend_next", "Extender selección abajo", "", extend_next, listing_ok).hidden_from_palette());
    r.replace(
        act_if("sel.extend_prev", "Extender selección arriba", "", extend_prev, listing_ok).hidden_from_palette(),
    );
    r.replace(act("sel.type_ahead", "Saltar por nombre", "", type_ahead).hidden_from_palette());
}

fn some_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| !p.visible_unsorted().is_empty())
}

fn listing_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| !p.listing.entries.is_empty())
}

fn grid_ok(q: &Query) -> bool {
    q.target_pane().is_some_and(|p| matches!(p.view, ViewMode::Grid { .. }) && !p.listing.entries.is_empty())
}

// ---------------------------------------------------------------- piezas

/// Selecciona solo `id` y lo deja como cursor y ancla.
fn select_only(p: &mut Pane, id: EntryId) {
    p.selection.ids.clear();
    p.selection.ids.insert(id);
    p.selection.anchor = Some(id);
    p.cursor = Some(id);
}

/// Selecciona de `from` a `to` (inclusive) en el orden de la vista. Si alguno no está visible,
/// solo `to`.
fn select_between(p: &mut Pane, vis: &[EntryId], from: EntryId, to: EntryId, add: bool) {
    let pos = |id| vis.iter().position(|&x| x == id);
    let set: Vec<EntryId> = match (pos(from), pos(to)) {
        (Some(a), Some(b)) => vis[a.min(b)..=a.max(b)].to_vec(),
        _ => vec![to],
    };
    if !add {
        p.selection.ids.clear();
    }
    p.selection.ids.extend(set);
    p.cursor = Some(to);
}

/// Mueve el cursor `delta` posiciones (con tope en los extremos). Con `extend` la selección
/// crece desde el ancla; si no, se reemplaza por la entrada nueva. `isize::MIN` y `isize::MAX`
/// saltan al primero y al último.
fn move_cursor(p: &mut Pane, delta: isize, extend: bool) {
    let vis = visible_ids(p);
    if vis.is_empty() {
        return;
    }
    let cur = p.cursor.and_then(|c| vis.iter().position(|&x| x == c));
    let last = vis.len() as isize - 1;
    let to = match cur {
        _ if delta == isize::MIN => 0,
        _ if delta == isize::MAX => last,
        None if delta >= 0 => 0,
        None => last,
        Some(i) => (i as isize + delta).clamp(0, last),
    };
    let id = vis[to as usize];
    if extend {
        let anchor = p.selection.anchor.or(cur.map(|i| vis[i])).unwrap_or(id);
        p.selection.anchor = Some(anchor);
        select_between(p, &vis, anchor, id, false);
    } else {
        select_only(p, id);
    }
}

fn step(args: &ActionArgs, default: i64) -> isize {
    args.int("step").filter(|s| *s > 0).unwrap_or(default).min(1_000_000) as isize
}

fn page(args: &ActionArgs) -> isize {
    args.int("page").filter(|s| *s > 0).unwrap_or(10).min(1_000_000) as isize
}

fn with_pane(ctx: &mut Ctx, args: &ActionArgs, id: &'static str, f: impl FnOnce(&mut Pane)) -> R {
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane(id))?;
    f(p);
    Ok(())
}

fn entry_arg(p: &Pane, args: &ActionArgs, id: &'static str) -> Result<EntryId, nido_core::ActionError> {
    let e = args.entry("entry").ok_or_else(|| bad(id, "entry", "falta la entrada"))?;
    p.entry(e).map(|e| e.id).ok_or_else(|| bad(id, "entry", "esa entrada no está en el listado"))
}

// ---------------------------------------------------------------- acciones

fn all(ctx: &mut Ctx, args: &ActionArgs) -> R {
    with_pane(ctx, args, "sel.all", |p| {
        let vis = visible_ids(p);
        p.selection.ids = vis.iter().copied().collect();
        if p.selection.anchor.is_none() {
            p.selection.anchor = vis.first().copied();
        }
    })
}

fn clear(ctx: &mut Ctx, args: &ActionArgs) -> R {
    with_pane(ctx, args, "sel.none", |p| {
        p.selection.ids.clear();
        p.selection.anchor = None;
    })
}

fn invert(ctx: &mut Ctx, args: &ActionArgs) -> R {
    with_pane(ctx, args, "sel.invert", |p| {
        let vis = visible_ids(p);
        p.selection.ids = vis.into_iter().filter(|id| !p.selection.ids.contains(id)).collect();
    })
}

fn set(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("sel.set"))?;
    let id = entry_arg(p, args, "sel.set")?;
    select_only(p, id);
    Ok(())
}

fn toggle(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("sel.toggle"))?;
    let id = match args.entry("entry") {
        Some(_) => entry_arg(p, args, "sel.toggle")?,
        None => match p.cursor {
            Some(c) => c,
            None => return Ok(()),
        },
    };
    if !p.selection.ids.remove(&id) {
        p.selection.ids.insert(id);
    }
    p.selection.anchor = Some(id);
    p.cursor = Some(id);
    Ok(())
}

fn range(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("sel.range"))?;
    let to = entry_arg(p, args, "sel.range")?;
    let from = p.selection.anchor.or(p.cursor).unwrap_or(to);
    let vis = visible_ids(p);
    select_between(p, &vis, from, to, args.bool("add").unwrap_or(false));
    p.selection.anchor = Some(from);
    Ok(())
}

fn rect(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("sel.rect"))?;
    let ids: Vec<EntryId> = args.entries("entries").into_iter().filter(|id| p.entry(*id).is_some()).collect();
    if !args.bool("add").unwrap_or(false) {
        p.selection.ids.clear();
    }
    p.selection.ids.extend(ids.iter().copied());
    if p.selection.anchor.is_none() {
        p.selection.anchor = ids.first().copied();
    }
    Ok(())
}

fn next(ctx: &mut Ctx, args: &ActionArgs) -> R {
    with_pane(ctx, args, "sel.next", |p| move_cursor(p, step(args, 1), false))
}

fn prev(ctx: &mut Ctx, args: &ActionArgs) -> R {
    with_pane(ctx, args, "sel.prev", |p| move_cursor(p, -step(args, 1), false))
}

fn left(ctx: &mut Ctx, args: &ActionArgs) -> R {
    with_pane(ctx, args, "sel.left", |p| move_cursor(p, -1, false))
}

fn right(ctx: &mut Ctx, args: &ActionArgs) -> R {
    with_pane(ctx, args, "sel.right", |p| move_cursor(p, 1, false))
}

fn page_down(ctx: &mut Ctx, args: &ActionArgs) -> R {
    with_pane(ctx, args, "sel.page_down", |p| move_cursor(p, page(args), false))
}

fn page_up(ctx: &mut Ctx, args: &ActionArgs) -> R {
    with_pane(ctx, args, "sel.page_up", |p| move_cursor(p, -page(args), false))
}

fn first(ctx: &mut Ctx, args: &ActionArgs) -> R {
    with_pane(ctx, args, "sel.first", |p| move_cursor(p, isize::MIN, false))
}

fn last(ctx: &mut Ctx, args: &ActionArgs) -> R {
    with_pane(ctx, args, "sel.last", |p| move_cursor(p, isize::MAX, false))
}

fn extend_next(ctx: &mut Ctx, args: &ActionArgs) -> R {
    with_pane(ctx, args, "sel.extend_next", |p| move_cursor(p, step(args, 1), true))
}

fn extend_prev(ctx: &mut Ctx, args: &ActionArgs) -> R {
    with_pane(ctx, args, "sel.extend_prev", |p| move_cursor(p, -step(args, 1), true))
}

/// Salta a la primera entrada visible cuyo nombre empieza con `text` (sin distinguir
/// mayúsculas ni acentos), buscando desde el cursor (inclusive) y dando la vuelta.
fn type_ahead(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let text = fold_str(args.str("text").ok_or_else(|| bad("sel.type_ahead", "text", "falta el texto"))?);
    if text.is_empty() {
        return Ok(());
    }
    with_pane(ctx, args, "sel.type_ahead", |p| {
        let vis = visible_ids(p);
        let start = p.cursor.and_then(|c| vis.iter().position(|&x| x == c)).unwrap_or(0);
        let hit = (0..vis.len())
            .map(|k| vis[(start + k) % vis.len()])
            .find(|id| p.entry(*id).is_some_and(|e| fold_str(&e.name_lossy()).starts_with(&text)));
        if let Some(id) = hit {
            select_only(p, id);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use nido_core::ActionError;

    fn names(f: &Fx) -> Vec<String> {
        let p = f.pane();
        let mut v: Vec<_> = p.selected().iter().map(|e| e.name_lossy().into_owned()).collect();
        v.sort();
        v
    }

    fn cursor(f: &Fx) -> Option<String> {
        let p = f.pane();
        p.cursor.and_then(|c| p.entry(c)).map(|e| e.name_lossy().into_owned())
    }

    fn fx() -> Fx {
        // Orden de la vista: carpetas primero, luego por nombre natural: d, a, b, c10, c2 → d, a, b, c2, c10.
        Fx::new("/p", &["a", "b", "c2", "c10", "d/", ".oculto"])
    }

    #[test]
    fn all_none_invert_solo_ven_lo_visible() {
        let mut f = fx();
        f.ok("sel.all", none());
        assert_eq!(names(&f), vec!["a", "b", "c10", "c2", "d"], "sin ocultos");
        f.ok("sel.none", none());
        assert!(f.pane().selection.ids.is_empty() && f.pane().selection.anchor.is_none());
        f.select(&["a", "b"]);
        f.ok("sel.invert", none());
        assert_eq!(names(&f), vec!["c10", "c2", "d"]);
        assert!(f.take().is_empty());
    }

    #[test]
    fn all_con_todo_oculto_esta_desactivado() {
        let f = Fx::new("/p", &[".a"]);
        assert!(!f.enabled("sel.all", &none()));
        assert!(!f.enabled("sel.invert", &none()));
    }

    #[test]
    fn set_toggle_range() {
        let mut f = fx();
        let (a, c2) = (f.id("a"), f.id("c2"));
        f.ok("sel.set", ActionArgs::new().with("entry", eid(a)));
        assert_eq!(names(&f), vec!["a"]);
        assert_eq!(f.pane().selection.anchor, Some(a));
        assert_eq!(cursor(&f).as_deref(), Some("a"));

        f.ok("sel.toggle", ActionArgs::new().with("entry", eid(c2)));
        assert_eq!(names(&f), vec!["a", "c2"]);
        f.ok("sel.toggle", ActionArgs::new().with("entry", eid(c2)));
        assert_eq!(names(&f), vec!["a"]);
        // Sin entry usa el cursor (que quedó en c2).
        f.ok("sel.toggle", none());
        assert_eq!(names(&f), vec!["a", "c2"]);

        // Rango desde el ancla (c2) hasta b, en el orden de la vista: d, a, b, c2, c10.
        let b = f.id("b");
        f.ok("sel.range", ActionArgs::new().with("entry", eid(b)));
        assert_eq!(names(&f), vec!["b", "c2"]);
        assert_eq!(cursor(&f).as_deref(), Some("b"));
        assert_eq!(f.pane().selection.anchor, Some(c2), "el ancla no se mueve");
    }

    #[test]
    fn set_con_entrada_inexistente_es_error() {
        let mut f = fx();
        let r = f.run("sel.set", ActionArgs::new().with("entry", 999_999_999));
        assert!(matches!(r, Err(ActionError::BadArgs { .. })));
        assert!(matches!(f.run("sel.set", none()), Err(ActionError::BadArgs { .. })));
    }

    #[test]
    fn rect_reemplaza_o_suma() {
        let mut f = fx();
        f.select(&["a"]);
        let ids: toml::Value = vec![eid(f.id("b")), eid(f.id("c2"))].into();
        f.ok("sel.rect", ActionArgs::new().with("entries", ids.clone()));
        assert_eq!(names(&f), vec!["b", "c2"]);
        f.select(&["a"]);
        f.ok("sel.rect", ActionArgs::new().with("entries", ids).with("add", true));
        assert_eq!(names(&f), vec!["a", "b", "c2"]);
    }

    #[test]
    fn next_prev_siguen_el_orden_de_la_vista() {
        let mut f = fx();
        f.ok("sel.next", none());
        assert_eq!(cursor(&f).as_deref(), Some("d"), "sin cursor entra por el primero");
        f.ok("sel.next", none());
        f.ok("sel.next", none());
        assert_eq!(cursor(&f).as_deref(), Some("b"));
        assert_eq!(names(&f), vec!["b"]);
        f.ok("sel.next", none());
        f.ok("sel.next", none());
        assert_eq!(cursor(&f).as_deref(), Some("c10"));
        f.ok("sel.next", none());
        assert_eq!(cursor(&f).as_deref(), Some("c10"), "no da la vuelta");
        f.ok("sel.prev", none());
        assert_eq!(cursor(&f).as_deref(), Some("c2"), "a2 < a10: orden natural");
        f.ok("sel.prev", ActionArgs::new().with("step", 3));
        assert_eq!(cursor(&f).as_deref(), Some("d"));
    }

    #[test]
    fn prev_sin_cursor_entra_por_el_ultimo() {
        let mut f = fx();
        f.ok("sel.prev", none());
        assert_eq!(cursor(&f).as_deref(), Some("c10"));
    }

    #[test]
    fn first_last_y_paginas() {
        let mut f = fx();
        f.ok("sel.last", none());
        assert_eq!(cursor(&f).as_deref(), Some("c10"));
        f.ok("sel.first", none());
        assert_eq!(cursor(&f).as_deref(), Some("d"));
        f.ok("sel.page_down", ActionArgs::new().with("page", 2));
        assert_eq!(cursor(&f).as_deref(), Some("b"));
        f.ok("sel.page_down", none());
        assert_eq!(cursor(&f).as_deref(), Some("c10"));
        f.ok("sel.page_up", ActionArgs::new().with("page", 3));
        assert_eq!(cursor(&f).as_deref(), Some("a"));
    }

    #[test]
    fn left_right_solo_en_cuadricula() {
        let mut f = fx();
        assert!(matches!(f.pane().view, ViewMode::Grid { .. }));
        f.ok("sel.right", none());
        f.ok("sel.right", none());
        assert_eq!(cursor(&f).as_deref(), Some("a"));
        f.ok("sel.left", none());
        assert_eq!(cursor(&f).as_deref(), Some("d"));
        f.ok("view.list", none());
        assert!(!f.enabled("sel.left", &none()) && !f.enabled("sel.right", &none()));
    }

    #[test]
    fn extend_crece_desde_el_ancla_y_se_encoge() {
        let mut f = fx();
        f.select(&["a"]);
        f.ok("sel.extend_next", none());
        f.ok("sel.extend_next", none());
        assert_eq!(names(&f), vec!["a", "b", "c2"]);
        assert_eq!(cursor(&f).as_deref(), Some("c2"));
        f.ok("sel.extend_prev", none());
        assert_eq!(names(&f), vec!["a", "b"]);
        // Pasando por encima del ancla cambia de lado.
        f.ok("sel.extend_prev", none());
        f.ok("sel.extend_prev", none());
        assert_eq!(names(&f), vec!["a", "d"]);
        assert_eq!(f.pane().selection.anchor, Some(f.id("a")));
    }

    #[test]
    fn el_cursor_respeta_el_filtro() {
        let mut f = fx();
        f.pane_mut().filter.pattern = "c".into();
        f.ok("sel.next", none());
        assert_eq!(cursor(&f).as_deref(), Some("c2"));
        f.ok("sel.next", none());
        assert_eq!(cursor(&f).as_deref(), Some("c10"));
        f.ok("sel.all", none());
        assert_eq!(names(&f), vec!["c10", "c2"]);
    }

    #[test]
    fn type_ahead_salta_y_conserva_si_sigue_coincidiendo() {
        let mut f = Fx::new("/p", &["Álbum", "alfa", "beta", "bola"]);
        f.ok("sel.type_ahead", ActionArgs::new().with("text", "b"));
        assert_eq!(cursor(&f).as_deref(), Some("beta"));
        f.ok("sel.type_ahead", ActionArgs::new().with("text", "bo"));
        assert_eq!(cursor(&f).as_deref(), Some("bola"));
        f.ok("sel.type_ahead", ActionArgs::new().with("text", "al"));
        assert_eq!(cursor(&f).as_deref(), Some("Álbum"), "da la vuelta");
        f.ok("sel.type_ahead", ActionArgs::new().with("text", "alb"));
        assert_eq!(cursor(&f).as_deref(), Some("Álbum"), "sin acentos ni mayúsculas");
        // Sin coincidencias no cambia nada.
        f.ok("sel.type_ahead", ActionArgs::new().with("text", "zzz"));
        assert_eq!(cursor(&f).as_deref(), Some("Álbum"));
        assert!(matches!(f.run("sel.type_ahead", none()), Err(ActionError::BadArgs { .. })));
    }

    #[test]
    fn actua_en_el_panel_del_clic() {
        use nido_core::state::{Panes, Side};
        let mut f = fx();
        let right = Pane::new(nido_core::Location::local("/q"), &f.s.config, &f.s.layout);
        let rid = right.id;
        let w = f.s.window_mut(f.win).unwrap();
        let Panes::Single(left) = std::mem::replace(&mut w.tab_mut().panes, Panes::Single(right.clone())) else {
            unreachable!()
        };
        w.tab_mut().panes = Panes::Split { left, right, focus: Side::Left, ratio: 0.5 };
        f.s.pane_mut(rid).unwrap().listing.upsert(entry("/q", "z"));
        f.ok("sel.all", ActionArgs::new().with("pane", ActionArgs::id_value(rid.0)));
        assert_eq!(f.s.pane(rid).unwrap().selection.ids.len(), 1);
        assert!(f.pane().selection.ids.is_empty(), "el panel con foco no cambió");
    }
}
