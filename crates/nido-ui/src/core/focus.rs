//! Foco del teclado: qué hoja recibe las teclas y cómo se navega entre las que pueden tenerlo.
//!
//! Pueden tener el foco los nodos con `props.focusable`, visibles. El orden de navegación es el
//! del árbol (preorden): de arriba hacia abajo y de izquierda a derecha según cómo se armó.

use super::tree::{NodeId, Tree};

/// Los nodos que pueden tener el foco ahora, en orden de navegación.
pub fn focusables(tree: &Tree) -> Vec<NodeId> {
    tree.visible_preorder(tree.root())
        .into_iter()
        .filter(|id| tree.get(*id).is_some_and(|n| n.props.focusable && !n.clip.is_empty()))
        .collect()
}

/// El siguiente (o el anterior, con `back`) después de `cur`, dando la vuelta.
pub fn next(tree: &Tree, cur: Option<NodeId>, back: bool) -> Option<NodeId> {
    let v = focusables(tree);
    if v.is_empty() {
        return None;
    }
    let pos = cur.and_then(|c| v.iter().position(|x| *x == c));
    let i = match (pos, back) {
        (None, false) => 0,
        (None, true) => v.len() - 1,
        (Some(i), false) => (i + 1) % v.len(),
        (Some(i), true) => (i + v.len() - 1) % v.len(),
    };
    Some(v[i])
}

/// El nodo que toma el foco al hacer clic en `id`: él mismo o el ancestro más cercano que
/// puede tenerlo.
pub fn target(tree: &Tree, id: NodeId) -> Option<NodeId> {
    tree.ancestors(id).find(|a| tree.get(*a).is_some_and(|n| n.props.focusable))
}

/// Si el foco sigue siendo válido (existe, puede tenerlo y no está oculto).
pub fn valid(tree: &Tree, id: NodeId) -> bool {
    tree.get(id).is_some_and(|n| n.props.focusable) && !tree.is_hidden(id)
}
