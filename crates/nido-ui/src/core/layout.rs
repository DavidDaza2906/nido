//! Layout de los contenedores: fila, columna, stack, scroll y separador.
//!
//! Es un flexbox reducido, en dos pasadas:
//!
//! 1. **Medir** (`measure`): de arriba hacia abajo se pasan [`Constraints`]; cada nodo elige su
//!    tamaño y guarda la posición de sus hijos relativa a él. En una fila (o columna) primero se
//!    miden los hijos sin `grow` y después se reparte lo que sobra entre los que crecen, según
//!    su `grow` y respetando su `min`/`max` (si uno topa, se congela y se reparte de nuevo).
//! 2. **Ubicar** (`place`): se calculan las posiciones absolutas y la parte visible de cada
//!    nodo (los scroll recortan a sus hijos).
//!
//! Las hojas se miden con [`Widget::layout`](crate::Widget::layout).

use super::tree::{Align, Axis, INF, Kind, NodeId, Props, Tree};
use crate::{Constraints, Cx};
use nido_core::geom::{Rect, Size};

/// Arma el layout de todo el árbol para una superficie de tamaño `size`.
pub fn layout(tree: &mut Tree, size: Size, cx: &mut Cx) {
    let root = tree.root();
    let s = measure(tree, root, Constraints::tight(size), cx);
    if let Some(n) = tree.get_mut(root) {
        n.rel = Rect::new(0.0, 0.0, s.w, s.h);
    }
    let full = Rect::new(0.0, 0.0, size.w, size.h);
    place(tree, root, 0.0, 0.0, full);
}

fn main(a: Axis, s: Size) -> f32 {
    match a {
        Axis::Horizontal => s.w,
        Axis::Vertical => s.h,
    }
}

fn cross(a: Axis, s: Size) -> f32 {
    match a {
        Axis::Horizontal => s.h,
        Axis::Vertical => s.w,
    }
}

fn make(a: Axis, main: f32, cross: f32) -> Size {
    match a {
        Axis::Horizontal => Size::new(main, cross),
        Axis::Vertical => Size::new(cross, main),
    }
}

/// Las restricciones del padre combinadas con las propiedades del nodo.
pub(crate) fn constrain(c: Constraints, p: &Props) -> Constraints {
    let mut min = Size::new(p.min.w.max(c.min.w).min(c.max.w), p.min.h.max(c.min.h).min(c.max.h));
    let mut max = Size::new(p.max.w.min(c.max.w).max(min.w), p.max.h.min(c.max.h).max(min.h));
    if let Some(w) = p.width {
        let w = w.clamp(min.w, max.w);
        min.w = w;
        max.w = w;
    }
    if let Some(h) = p.height {
        let h = h.clamp(min.h, max.h);
        min.h = h;
        max.h = h;
    }
    Constraints { min, max }
}

fn sub(s: Size, d: f32) -> Size {
    Size::new((s.w - d).max(0.0), (s.h - d).max(0.0))
}

fn set_rel_size(tree: &mut Tree, id: NodeId, s: Size) {
    if let Some(n) = tree.get_mut(id) {
        n.rel.w = s.w;
        n.rel.h = s.h;
    }
}

fn set_rel_pos(tree: &mut Tree, id: NodeId, x: f32, y: f32) {
    if let Some(n) = tree.get_mut(id) {
        n.rel.x = x;
        n.rel.y = y;
    }
}

/// Mide un nodo (y sus hijos) y devuelve su tamaño.
pub(crate) fn measure(tree: &mut Tree, id: NodeId, c: Constraints, cx: &mut Cx) -> Size {
    let Some(node) = tree.get_mut(id) else { return Size::default() };
    if node.props.hidden {
        node.rel = Rect::default();
        return Size::default();
    }
    let cc = constrain(c, &node.props);
    let s = match &mut node.kind {
        Kind::Leaf(w) => cc.clamp(w.layout(cc, cx)),
        Kind::Splitter(sp) => {
            let axis = sp.axis;
            let t = sp.thickness;
            let cr = cross(axis, cc.max);
            cc.clamp(make(axis, t, if cr.is_finite() { cr } else { 0.0 }))
        }
        Kind::Row => flex(tree, id, cc, Axis::Horizontal, cx),
        Kind::Column => flex(tree, id, cc, Axis::Vertical, cx),
        Kind::Stack => stack(tree, id, cc, cx),
        Kind::Scroll(_) => scroll(tree, id, cc, cx),
    };
    set_rel_size(tree, id, s);
    s
}

fn visible_children(tree: &Tree, id: NodeId) -> (Vec<NodeId>, Vec<NodeId>) {
    let Some(n) = tree.get(id) else { return (vec![], vec![]) };
    n.children.iter().partition(|k| tree.get(**k).is_some_and(|c| !c.props.hidden))
}

fn hide_all(tree: &mut Tree, ids: &[NodeId]) {
    for k in ids {
        if let Some(n) = tree.get_mut(*k) {
            n.rel = Rect::default();
        }
    }
}

/// Restricciones del eje cruzado para un hijo.
fn cross_constraints(align: Align, min_cross: f32, max_cross: f32) -> (f32, f32) {
    if align == Align::Stretch && max_cross.is_finite() {
        (max_cross, max_cross)
    } else {
        (min_cross.min(0.0), max_cross)
    }
}

fn align_offset(align: Align, free: f32) -> f32 {
    match align {
        Align::Stretch | Align::Start => 0.0,
        Align::Center => (free / 2.0).max(0.0),
        Align::End => free.max(0.0),
    }
}

fn flex(tree: &mut Tree, id: NodeId, c: Constraints, axis: Axis, cx: &mut Cx) -> Size {
    let (pad, gap) = tree.get(id).map(|n| (n.props.padding, n.props.gap)).unwrap_or_default();
    let (kids, hidden) = visible_children(tree, id);
    hide_all(tree, &hidden);
    let inner_max = sub(c.max, 2.0 * pad);
    let max_main = main(axis, inner_max);
    let max_cross = cross(axis, inner_max);
    let n = kids.len();
    let gaps = gap * n.saturating_sub(1) as f32;
    let mut sizes = vec![Size::default(); n];
    let props: Vec<(f32, Align)> =
        kids.iter().map(|k| tree.get(*k).map(|n| (n.props.grow.max(0.0), n.props.align)).unwrap_or_default()).collect();
    // Límites propios en el eje principal (los que crecen se recortan a esto antes de medir).
    let limits: Vec<(f32, f32)> = kids
        .iter()
        .map(|k| {
            tree.get(*k)
                .map(|n| {
                    let (lo, hi) = (main(axis, n.props.min), main(axis, n.props.max).max(main(axis, n.props.min)));
                    let fixed = match axis {
                        Axis::Horizontal => n.props.width,
                        Axis::Vertical => n.props.height,
                    };
                    fixed.map(|f| (f.clamp(lo, hi), f.clamp(lo, hi))).unwrap_or((lo, hi))
                })
                .unwrap_or((0.0, INF))
        })
        .collect();
    let mut used = 0.0;

    // 1. Los que no crecen, con su tamaño natural.
    for (i, k) in kids.iter().enumerate() {
        let (g, al) = props[i];
        if g > 0.0 {
            continue;
        }
        let avail = (max_main - used - gaps).max(0.0);
        let (cmin, cmax) = cross_constraints(al, 0.0, max_cross);
        let cc = Constraints { min: make(axis, 0.0, cmin), max: make(axis, avail, cmax) };
        sizes[i] = measure(tree, *k, cc, cx);
        used += main(axis, sizes[i]);
    }

    // 2. Los que crecen se reparten lo que sobra.
    let growers: Vec<usize> = (0..n).filter(|i| props[*i].0 > 0.0).collect();
    if !growers.is_empty() {
        let mut free = (max_main - used - gaps).max(0.0);
        if free.is_finite() {
            let mut open: Vec<usize> = growers.clone();
            // Cada vuelta congela a los que toparon con su min/max; como mucho n vueltas.
            for _ in 0..=growers.len() {
                let total: f32 = open.iter().map(|i| props[*i].0).sum();
                let mut frozen = vec![];
                for &i in &open {
                    let raw = if total > 0.0 { free * props[i].0 / total } else { 0.0 };
                    let share = raw.clamp(limits[i].0, limits[i].1).min(free.max(0.0));
                    let (cmin, cmax) = cross_constraints(props[i].1, 0.0, max_cross);
                    let cc = Constraints { min: make(axis, share, cmin), max: make(axis, share, cmax) };
                    sizes[i] = measure(tree, kids[i], cc, cx);
                    if (main(axis, sizes[i]) - raw).abs() > 0.5 {
                        frozen.push(i);
                    }
                }
                if frozen.is_empty() {
                    break;
                }
                for i in &frozen {
                    free = (free - main(axis, sizes[*i])).max(0.0);
                }
                open.retain(|i| !frozen.contains(i));
                if open.is_empty() {
                    break;
                }
            }
        } else {
            // Sin límite (dentro de un scroll): tamaño natural.
            for &i in &growers {
                let (cmin, cmax) = cross_constraints(props[i].1, 0.0, max_cross);
                let cc = Constraints { min: make(axis, 0.0, cmin), max: make(axis, INF, cmax) };
                sizes[i] = measure(tree, kids[i], cc, cx);
            }
        }
    }

    let total_main: f32 = sizes.iter().map(|s| main(axis, *s)).sum::<f32>() + gaps;
    let max_child_cross = sizes.iter().map(|s| cross(axis, *s)).fold(0.0, f32::max);
    let want_main =
        if !growers.is_empty() && main(axis, c.max).is_finite() { main(axis, c.max) } else { total_main + 2.0 * pad };
    let size = c.clamp(make(axis, want_main, max_child_cross + 2.0 * pad));
    let inner_cross = cross(axis, size) - 2.0 * pad;

    let mut pos = pad;
    for (i, k) in kids.iter().enumerate() {
        let off = pad + align_offset(props[i].1, inner_cross - cross(axis, sizes[i]));
        match axis {
            Axis::Horizontal => set_rel_pos(tree, *k, pos, off),
            Axis::Vertical => set_rel_pos(tree, *k, off, pos),
        }
        pos += main(axis, sizes[i]) + gap;
    }
    size
}

fn stack(tree: &mut Tree, id: NodeId, c: Constraints, cx: &mut Cx) -> Size {
    let pad = tree.get(id).map(|n| n.props.padding).unwrap_or_default();
    let (kids, hidden) = visible_children(tree, id);
    hide_all(tree, &hidden);
    let inner = sub(c.max, 2.0 * pad);
    let mut sizes = Vec::with_capacity(kids.len());
    let mut any_stretch = false;
    for k in &kids {
        let al = tree.get(*k).map(|n| n.props.align).unwrap_or_default();
        let cc = if al == Align::Stretch && inner.w.is_finite() && inner.h.is_finite() {
            any_stretch = true;
            Constraints::tight(inner)
        } else {
            Constraints::loose(inner)
        };
        sizes.push((measure(tree, *k, cc, cx), al));
    }
    let mw = sizes.iter().map(|(s, _)| s.w).fold(0.0, f32::max);
    let mh = sizes.iter().map(|(s, _)| s.h).fold(0.0, f32::max);
    let want = if any_stretch { c.max } else { Size::new(mw + 2.0 * pad, mh + 2.0 * pad) };
    let size = c.clamp(want);
    let (iw, ih) = (size.w - 2.0 * pad, size.h - 2.0 * pad);
    for (k, (s, al)) in kids.iter().zip(sizes) {
        set_rel_pos(tree, *k, pad + align_offset(al, iw - s.w), pad + align_offset(al, ih - s.h));
    }
    size
}

fn scroll(tree: &mut Tree, id: NodeId, c: Constraints, cx: &mut Cx) -> Size {
    let (kids, hidden) = visible_children(tree, id);
    hide_all(tree, &hidden);
    let axis = match tree.get(id).map(|n| &n.kind) {
        Some(Kind::Scroll(s)) => s.axis,
        _ => return Size::default(),
    };
    let vp = c.max;
    let mut content = Size::default();
    if let Some(k) = kids.first() {
        // El contenido ocupa al menos la parte visible y es libre en el eje del scroll.
        let cc = match axis {
            Axis::Vertical => Constraints {
                min: Size::new(vp.w.min(1e9), if vp.h.is_finite() { vp.h } else { 0.0 }),
                max: Size::new(vp.w, INF),
            },
            Axis::Horizontal => Constraints {
                min: Size::new(if vp.w.is_finite() { vp.w } else { 0.0 }, vp.h.min(1e9)),
                max: Size::new(INF, vp.h),
            },
        };
        content = measure(tree, *k, cc, cx);
        set_rel_pos(tree, *k, 0.0, 0.0);
        for extra in kids.iter().skip(1) {
            // Un scroll tiene un solo hijo: el resto no se muestra.
            if let Some(n) = tree.get_mut(*extra) {
                n.rel = Rect::default();
            }
        }
    }
    let size = c.clamp(Size::new(
        if vp.w.is_finite() { vp.w } else { content.w },
        if vp.h.is_finite() { vp.h } else { content.h },
    ));
    if let Some(Kind::Scroll(s)) = tree.get_mut(id).map(|n| &mut n.kind) {
        s.content = main(axis, content);
        s.viewport = main(axis, size);
        s.clamp();
    }
    size
}

/// Calcula posiciones absolutas y recortes visibles.
pub(crate) fn place(tree: &mut Tree, id: NodeId, x: f32, y: f32, clip: Rect) {
    let Some(n) = tree.get_mut(id) else { return };
    let bounds = Rect::new(x, y, n.rel.w, n.rel.h);
    n.bounds = bounds;
    n.clip = if n.props.hidden { Rect::new(x, y, 0.0, 0.0) } else { bounds.intersection(&clip) };
    let child_clip = n.clip;
    let (dx, dy) = match &n.kind {
        Kind::Scroll(s) => match s.axis {
            Axis::Vertical => (0.0, -s.offset),
            Axis::Horizontal => (-s.offset, 0.0),
        },
        _ => (0.0, 0.0),
    };
    let kids = n.children.clone();
    for k in kids {
        let Some(r) = tree.get(k).map(|c| c.rel) else { continue };
        place(tree, k, x + r.x + dx, y + r.y + dy, child_clip);
    }
}

/// Vuelve a ubicar solo el subárbol de un scroll después de mover su offset (sin medir).
pub(crate) fn replace_subtree(tree: &mut Tree, id: NodeId) {
    let Some(n) = tree.get(id) else { return };
    let parent_clip = n.parent.and_then(|p| tree.get(p)).map(|p| p.clip).unwrap_or(n.clip);
    let (x, y) = (n.bounds.x, n.bounds.y);
    place(tree, id, x, y, parent_clip);
}
