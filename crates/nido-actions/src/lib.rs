//! # nido-actions
//!
//! Implementa cada id de [`BUILTIN`](nido_core::action::BUILTIN) como una acción del
//! [`Registry`]. Solo usa `nido-core`: muta el `State` y manda `Command`s por el `Ctx`.
//!
//! ## Reglas que siguen todas las acciones
//!
//! - Actúan sobre `ctx.target_pane(args)` (el panel donde ocurrió el clic), no sobre el que
//!   tiene el foco. Las entradas salen de `entries` / `entry` / la selección / el cursor, en
//!   ese orden (`common::item_entries`); `paths` / `path` las reemplazan por rutas explícitas.
//! - Las que navegan llaman a `Pane::navigate` y mandan `pane.list_command()`; si la ubicación
//!   es `Device`/`Remote` mandan `Mount`/`Connect` en su lugar.
//! - `enabled()` refleja si tiene sentido ahora (pegar sin portapapeles, deshacer sin
//!   `State::undo`, escribir en la papelera…). No hace E/S.
//! - Los trabajos salen con `JobId::fresh()` y `origin = Some(ventana)`.
//! - Las que abren diálogos empujan un `Modal` en `Window::modals`. El diálogo, al confirmar,
//!   vuelve a disparar **la misma acción** con los argumentos completos (`name`, `confirmed`…),
//!   así que cada acción tiene dos fases: sin ellos pregunta, con ellos hace.
//! - Ninguna acción hace E/S ni espera: todo lo lento se manda como `Command`. `ops.drop`
//!   decide copiar o mover (`drag_same_fs` / `drag_other_fs`) con los puntos de montaje de
//!   `State::devices`, sin `stat` (un montaje de red colgado congelaría la UI).
//!
//! ## Convenciones propias (sin tocar `nido-core`)
//!
//! - **Argumentos de teclado de la UI** (los agrega quien conoce la geometría, con
//!   `ActionArgs::with_default`): `step` para `sel.next/prev/extend_*` (por defecto 1; en una
//!   cuadrícula la UI manda las columnas) y `page` para `sel.page_*` (elementos por página,
//!   por defecto 10).
//! - **Recargar configuración** (`win.reload_config`) manda `Command::Plugin` al plugin
//!   reservado `nido` con `name = "reload_config"`. Los `Plugin` los atiende el binario antes
//!   que `nido-lua`; ese nombre reservado le dice que recargue los cuatro archivos.
//! - **Barra de ruta en modo texto** (`nav.edit_path`) conmuta `State::layout.pathbar` entre
//!   `Text` y `Crumbs` (argumento `on` opcional para forzarlo). Ver `rfcs/0006-W2-9-estado-de-ui-para-acciones.md`.
//! - **Barra lateral** (`sidebar.*`, RFC 0008): plegado y orden en `Window::sidebar`
//!   (`collapsed`, `place_order`); ocultar escribe `config.places[i].hidden` y manda
//!   `Command::Plugin` `nido`/`save_places`.
//! - **Cortar y pegar** (`ops.paste` con un corte) lanza el `Move` y anota su id en
//!   `State::clipboard.moving`; `State::apply` vacía el portapapeles solo si ese `JobDone` es `Done`.
//! - **Ayuda** (`win.help`) abre la paleta de comandos, que lista cada acción con su atajo.
//!
//! Los tests de cada módulo comprueban el estado antes y después y los `Command`s enviados con
//! `CommandSink::collecting()`.

mod common;
mod dev;
mod nav;
mod open;
mod ops;
mod pane;
mod pick;
mod sel;
mod sidebar;
mod tab;
mod vault;
mod view;
mod win;

#[cfg(test)]
mod testutil;

use common::R;
use nido_core::action::{ActionArgs, Ctx, FnAction, Query, Registry};

type Run = fn(&mut Ctx, &ActionArgs) -> R;

/// Una acción con título e icono (nombre del tema freedesktop; vacío = sin icono).
pub(crate) fn act(id: &'static str, title: &'static str, icon: &'static str, run: Run) -> FnAction {
    let a = FnAction::new(id, nido_core::i18n::tr(title), run);
    if icon.is_empty() { a } else { a.icon(icon) }
}

/// Atajo para registrar con `enabled()`.
pub(crate) fn act_if(
    id: &'static str,
    title: &'static str,
    icon: &'static str,
    run: Run,
    enabled: fn(&Query) -> bool,
) -> FnAction {
    act(id, title, icon, run).enabled_when(enabled)
}

/// Registra todas las acciones integradas. Un test verifica que el conjunto registrado es
/// exactamente [`BUILTIN`](nido_core::action::BUILTIN): ni una menos, ni una más. Llamarla dos
/// veces es inofensivo (reemplaza).
pub fn register_builtin(r: &mut Registry) {
    nav::register(r);
    sel::register(r);
    sidebar::register(r);
    ops::register(r);
    open::register(r);
    view::register(r);
    tab::register(r);
    pane::register(r);
    win::register(r);
    dev::register(r);
    pick::register(r);
    vault::register(r);
}

#[cfg(test)]
mod tests {
    use super::*;
    use nido_core::action::{ActionId, ActionQuery, BUILTIN};
    use nido_core::config::{DEFAULT_KEYMAP, Keymap, KeymapFile};
    use std::collections::BTreeSet;

    fn registry() -> Registry {
        let mut r = Registry::new();
        register_builtin(&mut r);
        r
    }

    #[test]
    fn registra_exactamente_builtin() {
        let r = registry();
        let have: BTreeSet<String> = r.list().into_iter().map(|i| i.id.as_str().to_string()).collect();
        let want: BTreeSet<String> = BUILTIN.iter().map(|s| s.to_string()).collect();
        let faltan: Vec<_> = want.difference(&have).collect();
        let sobran: Vec<_> = have.difference(&want).collect();
        assert!(faltan.is_empty(), "faltan en el registro: {faltan:?}");
        assert!(sobran.is_empty(), "sobran en el registro: {sobran:?}");
        assert_eq!(r.list().len(), BUILTIN.len());
    }

    #[test]
    fn registrar_dos_veces_no_duplica() {
        let mut r = registry();
        register_builtin(&mut r);
        assert_eq!(r.list().len(), BUILTIN.len());
    }

    #[test]
    fn todas_tienen_titulo() {
        for i in registry().list() {
            assert!(!i.title.trim().is_empty(), "{} no tiene título", i.id);
        }
    }

    /// Todos los ids de los `defaults/*.toml` existen en el registro (o son de plugins).
    #[test]
    fn los_defaults_solo_usan_acciones_registradas() {
        let r = registry();
        let existe = |id: &ActionId| id.is_plugin() || r.contains(id);

        let f: KeymapFile = toml::from_str(DEFAULT_KEYMAP).expect("keymap.toml válido");
        let (km, errs) = Keymap::resolve(&f);
        assert!(errs.is_empty(), "{errs:?}");
        for b in f.bind.iter() {
            assert!(existe(&b.action), "keymap.toml usa una acción sin registrar: {}", b.action);
        }
        for b in km.keys.iter().map(|(_, b)| b).chain(km.mouse.iter().map(|(_, b)| b)) {
            assert!(existe(&b.action), "keymap.toml usa una acción sin registrar: {}", b.action);
        }

        let menus = nido_core::config::Menus::default();
        for a in menus.actions() {
            assert!(existe(a), "menus.toml usa una acción sin registrar: {a}");
        }
        let layout = nido_core::config::Layout::default();
        for t in layout
            .toolbar
            .iter()
            .filter(|t| !matches!(t.action.as_str(), "ui.title" | "ui.spacer" | "ui.search" | "ui.view" | "ui.nav"))
        {
            assert!(existe(&t.action), "layout.toml usa una acción sin registrar: {}", t.action);
        }
    }

    /// Ni una tecla ni un atajo de mouse repetido en el mismo contexto: el segundo nunca se usaría.
    #[test]
    fn el_keymap_no_repite_atajos() {
        let f: KeymapFile = toml::from_str(DEFAULT_KEYMAP).unwrap();
        let (km, _) = Keymap::resolve(&f);
        let mut vistos = BTreeSet::new();
        for (c, b) in &km.keys {
            assert!(vistos.insert(format!("{c}/{:?}", b.when)), "atajo repetido: {c}");
        }
        let mut mouse = Vec::new();
        for (c, _) in &km.mouse {
            assert!(!mouse.contains(&c), "atajo de mouse repetido: {c:?}");
            mouse.push(c);
        }
    }

    /// Cada atajo por defecto se puede despachar con sus propios `args` (más lo que agrega la UI
    /// según dónde ocurrió): nunca devuelve `Unknown`, `BadArgs` ni `Duplicate`. Que esté
    /// desactivado o falle por el estado de la prueba sí vale.
    #[test]
    fn los_atajos_por_defecto_se_pueden_despachar() {
        use crate::testutil::{Fx, eid};
        use nido_core::ActionError;
        use nido_core::input::HitTarget;

        let f: KeymapFile = toml::from_str(DEFAULT_KEYMAP).unwrap();
        let (km, _) = Keymap::resolve(&f);
        let mut casos: Vec<(String, nido_core::config::Binding, bool)> = vec![];
        for (c, b) in &km.keys {
            casos.push((c.to_string(), b.clone(), false));
        }
        for (c, b) in &km.mouse {
            casos.push((format!("{c:?}"), b.clone(), c.target == HitTarget::Entry));
        }
        assert!(casos.len() > 100);
        for (que, b, sobre_entrada) in casos {
            let mut fx = Fx::new("/p", &["a.txt", "b.txt", "d/"]);
            fx.select(&["a.txt"]);
            let mut args = b.args.clone();
            if sobre_entrada {
                args = args.with_default("entry", eid(fx.id("b.txt")));
            }
            let r = fx.run(b.action.as_str(), args);
            assert!(
                !matches!(r, Err(ActionError::Unknown(_) | ActionError::BadArgs { .. } | ActionError::Duplicate(_))),
                "{que} → {}: {r:?}",
                b.action
            );
        }
    }
}
