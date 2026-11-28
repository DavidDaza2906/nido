//! `pick.*`: el diálogo de archivos (`--pick` y el portal). El resultado queda en
//! `Window::pick.done`; el binario lo lee, responde y cierra la ventana.

use crate::act_if;
use crate::common::*;
use nido_core::action::{ActionArgs, Ctx, Query, Registry};
use nido_core::location::Location;
use nido_core::state::{ListStatus, Modal, PickMode, PickResult};
use std::path::PathBuf;

pub(crate) fn register(r: &mut Registry) {
    r.replace(act_if("pick.accept", "Aceptar", "dialog-ok", accept, open_ok));
    r.replace(act_if("pick.cancel", "Cancelar", "dialog-cancel", cancel, open_ok));
    r.replace(
        act_if("pick.filter", "Cambiar el filtro de tipos", "view-filter", filter, filter_ok).hidden_from_palette(),
    );
}

/// Esta ventana es un diálogo de archivos que todavía espera una respuesta.
fn open_ok(q: &Query) -> bool {
    q.win().and_then(|w| w.pick.as_ref()).is_some_and(|p| p.done.is_none())
}

fn filter_ok(q: &Query) -> bool {
    open_ok(q)
        && q.args
            .int("index")
            .and_then(|i| usize::try_from(i).ok())
            .is_some_and(|i| q.win().and_then(|w| w.pick.as_ref()).is_some_and(|p| i < p.filters.len()))
}

/// Lo que hay que hacer con un `pick.accept`.
enum Plan {
    /// Entrar en una carpeta en vez de aceptar.
    Enter(PathBuf),
    /// Pedir confirmación: el archivo ya existe (modo guardar).
    Overwrite(PathBuf),
    Accept(Vec<PathBuf>),
    Nothing,
}

/// Acepta. Según el modo:
///
/// - **Abrir**: los archivos seleccionados (solo uno si no es `multiple`). Si lo único que hay
///   bajo el cursor es una carpeta, entra en ella. Un `name` escrito vale como ruta.
/// - **Guardar**: `name` en la carpeta actual (o, sin él, el archivo bajo el cursor o el nombre
///   sugerido). Si ya existe pide confirmación (`Modal::ConfirmOverwrite`) y vuelve a llamarse
///   con `confirmed = true`. Si `name` es una carpeta, entra en ella.
/// - **Carpeta**: las carpetas seleccionadas o, sin ninguna, la carpeta actual.
///
/// Que el archivo exista se mira en el listado ya cargado (no hay E/S). Si no se puede saber
/// (listado a medias, o una ruta absoluta fuera de la carpeta del panel), se confirma igual.
pub(crate) fn accept(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let (mode, multiple, filter, suggested) = {
        let w = ctx.win().ok_or_else(|| no_pane("pick.accept"))?;
        let pk = w
            .pick
            .as_ref()
            .filter(|p| p.done.is_none())
            .ok_or_else(|| nido_core::ActionError::Failed("esta ventana no es un diálogo de archivos".into()))?;
        (pk.mode, pk.multiple, pk.current_filter, pk.name.clone())
    };
    let confirmed = args.bool("confirmed").unwrap_or(false);
    let plan = {
        let p = ctx.target_pane(args).ok_or_else(|| no_pane("pick.accept"))?;
        let cur = match &p.location {
            Location::Local(d) => Some(d.clone()),
            _ => None,
        };
        let typed = args.str("name").map(str::trim).filter(|s| !s.is_empty());
        // Una ruta escrita: absoluta o relativa a la carpeta actual.
        let typed_path = match typed {
            Some(n) if n.starts_with('/') => Some(PathBuf::from(n)),
            Some(n) => {
                valid_name(n).map_err(|why| bad("pick.accept", "name", why))?;
                cur.as_ref().map(|d| d.join(n))
            }
            None => None,
        };
        let is_dir = |path: &PathBuf| p.listing.by_path(path).is_some_and(|e| e.is_dir_like());
        let exists = |path: &PathBuf| p.listing.by_path(path).is_some();
        let ents = item_entries(p, args);
        let dirs: Vec<PathBuf> = ents.iter().filter(|e| e.is_dir_like()).map(|e| e.path.clone()).collect();
        let files: Vec<PathBuf> = ents.iter().filter(|e| !e.is_dir_like()).map(|e| e.path.clone()).collect();
        match mode {
            PickMode::Open => match typed_path {
                Some(path) if is_dir(&path) => Plan::Enter(path),
                Some(path) => Plan::Accept(vec![path]),
                None if !files.is_empty() => {
                    let mut v = files;
                    if !multiple {
                        v.truncate(1);
                    }
                    Plan::Accept(v)
                }
                None => match dirs.into_iter().next() {
                    Some(d) => Plan::Enter(d),
                    None => Plan::Nothing,
                },
            },
            PickMode::Save => {
                // Lo escrito manda: si aquí no hay carpeta local donde ponerlo, no se cae al
                // archivo del cursor (se guardaría encima de otro).
                if typed.is_some() && typed_path.is_none() {
                    return Err(bad("pick.accept", "name", "aquí no se puede guardar"));
                }
                // Solo se sabe si existe cuando está en la carpeta del panel y el listado ya
                // terminó; si no se sabe, se pregunta igual (mejor una pregunta de más que
                // pisar un archivo sin avisar).
                let known = |path: &PathBuf| {
                    p.listing.status == ListStatus::Ready && cur.as_deref().is_some_and(|d| path.parent() == Some(d))
                };
                let target = match typed_path {
                    Some(path) => Some(path),
                    None => match (files.first(), dirs.first()) {
                        (Some(f), _) => Some(f.clone()),
                        (None, Some(d)) => return enter(ctx, args, d.clone()),
                        (None, None) => cur
                            .as_ref()
                            .filter(|_| !suggested.trim().is_empty() && valid_name(suggested.trim()).is_ok())
                            .map(|d| d.join(suggested.trim())),
                    },
                };
                match target {
                    None => return Err(bad("pick.accept", "name", "falta el nombre del archivo")),
                    Some(path) if is_dir(&path) => Plan::Enter(path),
                    Some(path) if !confirmed && (exists(&path) || !known(&path)) => Plan::Overwrite(path),
                    Some(path) => Plan::Accept(vec![path]),
                }
            }
            PickMode::Dir => {
                let mut v = if dirs.is_empty() { cur.into_iter().collect() } else { dirs };
                if !multiple {
                    v.truncate(1);
                }
                if v.is_empty() { Plan::Nothing } else { Plan::Accept(v) }
            }
        }
    };
    match plan {
        Plan::Nothing => Ok(()),
        Plan::Enter(d) => enter(ctx, args, d),
        Plan::Overwrite(path) => {
            let wid = ctx.window;
            if let Some(w) = ctx.state.window_mut(wid) {
                push_modal(w, Modal::ConfirmOverwrite { paths: vec![path] });
            }
            Ok(())
        }
        Plan::Accept(paths) => {
            let w = ctx.win_mut().ok_or_else(|| no_pane("pick.accept"))?;
            w.modals.retain(|m| !matches!(m, Modal::ConfirmOverwrite { .. }));
            if let Some(pk) = &mut w.pick {
                pk.done = Some(PickResult::Accepted { paths, filter });
            }
            Ok(())
        }
    }
}

fn enter(ctx: &mut Ctx, args: &ActionArgs, dir: PathBuf) -> R {
    let cmd = ctx.cmd;
    let p = ctx.target_pane_mut(args).ok_or_else(|| no_pane("pick.accept"))?;
    navigate(p, Location::Local(dir), cmd);
    Ok(())
}

fn cancel(ctx: &mut Ctx, _args: &ActionArgs) -> R {
    let w = ctx.win_mut().ok_or_else(|| no_pane("pick.cancel"))?;
    if let Some(pk) = &mut w.pick
        && pk.done.is_none()
    {
        pk.done = Some(PickResult::Cancelled);
    }
    Ok(())
}

/// Cambia el filtro de tipos (`index` dentro de `Pick::filters`) y deja sus patrones en
/// `Filter::globs` de todos los paneles de la ventana.
fn filter(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let i = args
        .int("index")
        .and_then(|i| usize::try_from(i).ok())
        .ok_or_else(|| bad("pick.filter", "index", "falta el índice"))?;
    let w = ctx.win_mut().ok_or_else(|| no_pane("pick.filter"))?;
    let pk = w.pick.as_mut().ok_or_else(|| bad("pick.filter", "index", "esta ventana no es un diálogo de archivos"))?;
    let globs =
        pk.filters.get(i).map(|(_, g)| g.clone()).ok_or_else(|| bad("pick.filter", "index", "no hay ese filtro"))?;
    pk.current_filter = i;
    for t in &mut w.tabs {
        for p in t.panes.iter_mut() {
            p.filter.globs = globs.clone();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use nido_core::ActionError;
    use nido_core::command::Command;
    use nido_core::state::Pick;

    fn pick(mode: PickMode, multiple: bool) -> Pick {
        Pick {
            mode,
            multiple,
            title: "t".into(),
            accept: "Abrir".into(),
            filters: vec![
                ("Imágenes".into(), vec!["*.png".into(), "image/*".into()]),
                ("Todo".into(), vec!["*".into()]),
            ],
            current_filter: 0,
            name: String::new(),
            files: vec![],
            done: None,
        }
    }

    fn fx(mode: PickMode, multiple: bool) -> Fx {
        let mut f = Fx::new("/p", &["a.png", "b.png", "d/"]);
        f.s.window_mut(f.win).unwrap().pick = Some(pick(mode, multiple));
        f
    }

    fn done(f: &Fx) -> Option<PickResult> {
        f.s.window(f.win).unwrap().pick.as_ref().unwrap().done.clone()
    }

    #[test]
    fn solo_funcionan_en_un_dialogo() {
        let mut f = Fx::new("/p", &["a"]);
        assert!(!f.enabled("pick.accept", &none()) && !f.enabled("pick.cancel", &none()));
        assert!(matches!(f.run("pick.accept", none()), Err(ActionError::Disabled(_))));
        let g = fx(PickMode::Open, false);
        assert!(g.enabled("pick.accept", &none()) && g.enabled("pick.cancel", &none()));
    }

    #[test]
    fn abrir_acepta_los_archivos_elegidos() {
        let mut f = fx(PickMode::Open, true);
        f.select(&["a.png", "b.png"]);
        f.ok("pick.accept", none());
        assert_eq!(
            done(&f),
            Some(PickResult::Accepted { paths: vec!["/p/a.png".into(), "/p/b.png".into()], filter: 0 })
        );
        assert!(!f.enabled("pick.accept", &none()), "ya respondió");
        assert!(f.take().is_empty());
    }

    #[test]
    fn abrir_sin_multiple_toma_uno_solo() {
        let mut f = fx(PickMode::Open, false);
        f.select(&["a.png", "b.png"]);
        f.ok("pick.accept", none());
        assert!(matches!(done(&f), Some(PickResult::Accepted { paths, .. }) if paths.len() == 1));
    }

    #[test]
    fn abrir_con_una_carpeta_bajo_el_cursor_entra_en_ella() {
        let mut f = fx(PickMode::Open, false);
        f.select(&["d"]);
        f.ok("pick.accept", none());
        assert_eq!(done(&f), None);
        assert_eq!(f.pane().location, Location::local("/p/d"));
        assert!(matches!(&f.take()[..], [Command::List { .. }]));
    }

    #[test]
    fn abrir_con_nada_no_hace_nada() {
        let mut f = fx(PickMode::Open, false);
        f.ok("pick.accept", none());
        assert_eq!(done(&f), None);
        assert!(f.take().is_empty());
    }

    #[test]
    fn doble_clic_en_un_archivo_lo_elige() {
        let mut f = fx(PickMode::Open, false);
        let a = f.id("a.png");
        f.ok("nav.open", ActionArgs::new().with("entry", eid(a)));
        assert_eq!(done(&f), Some(PickResult::Accepted { paths: vec!["/p/a.png".into()], filter: 0 }));
        assert!(f.take().is_empty(), "no se lanza ninguna aplicación");
    }

    #[test]
    fn guardar_con_nombre_nuevo_acepta() {
        let mut f = fx(PickMode::Save, false);
        f.ok("pick.accept", ActionArgs::new().with("name", "nuevo.txt"));
        assert_eq!(done(&f), Some(PickResult::Accepted { paths: vec!["/p/nuevo.txt".into()], filter: 0 }));
    }

    #[test]
    fn guardar_sobre_uno_existente_pide_confirmacion() {
        let mut f = fx(PickMode::Save, false);
        f.ok("pick.accept", ActionArgs::new().with("name", "a.png"));
        assert_eq!(done(&f), None);
        assert_eq!(f.s.window(f.win).unwrap().modals, vec![Modal::ConfirmOverwrite { paths: vec!["/p/a.png".into()] }]);
        f.ok("pick.accept", ActionArgs::new().with("name", "a.png").with("confirmed", true));
        assert_eq!(done(&f), Some(PickResult::Accepted { paths: vec!["/p/a.png".into()], filter: 0 }));
        assert!(f.s.window(f.win).unwrap().modals.is_empty());
    }

    #[test]
    fn guardar_con_nombre_de_carpeta_entra_en_ella() {
        let mut f = fx(PickMode::Save, false);
        f.ok("pick.accept", ActionArgs::new().with("name", "d"));
        assert_eq!(done(&f), None);
        assert_eq!(f.pane().location, Location::local("/p/d"));
    }

    #[test]
    fn guardar_sin_nombre_usa_el_sugerido_o_falla() {
        let mut f = fx(PickMode::Save, false);
        assert!(matches!(f.run("pick.accept", none()), Err(ActionError::BadArgs { .. })));
        f.s.window_mut(f.win).unwrap().pick.as_mut().unwrap().name = "sugerido.txt".into();
        f.ok("pick.accept", none());
        assert_eq!(done(&f), Some(PickResult::Accepted { paths: vec!["/p/sugerido.txt".into()], filter: 0 }));
    }

    #[test]
    fn guardar_rechaza_nombres_con_barra_relativos() {
        let mut f = fx(PickMode::Save, false);
        assert!(matches!(
            f.run("pick.accept", ActionArgs::new().with("name", "x/y")),
            Err(ActionError::BadArgs { .. })
        ));
        // Una ruta absoluta escrita sí vale, pero fuera de la carpeta listada no se sabe si
        // existe: se confirma antes.
        f.ok("pick.accept", ActionArgs::new().with("name", "/otro/z.txt"));
        assert_eq!(done(&f), None);
        assert_eq!(
            f.s.window(f.win).unwrap().modals,
            vec![Modal::ConfirmOverwrite { paths: vec!["/otro/z.txt".into()] }]
        );
        f.ok("pick.accept", ActionArgs::new().with("name", "/otro/z.txt").with("confirmed", true));
        assert_eq!(done(&f), Some(PickResult::Accepted { paths: vec!["/otro/z.txt".into()], filter: 0 }));
    }

    #[test]
    fn guardar_con_el_listado_a_medias_confirma() {
        // Un archivo que todavía no llegó en el listado podría existir.
        let mut f = fx(PickMode::Save, false);
        f.pane_mut().listing.status = ListStatus::Loading;
        f.ok("pick.accept", ActionArgs::new().with("name", "nuevo.txt"));
        assert_eq!(done(&f), None);
        assert_eq!(
            f.s.window(f.win).unwrap().modals,
            vec![Modal::ConfirmOverwrite { paths: vec!["/p/nuevo.txt".into()] }]
        );
    }

    #[test]
    fn guardar_con_nombre_donde_no_hay_carpeta_no_pisa_el_del_cursor() {
        let mut f = fx(PickMode::Save, false);
        f.select(&["a.png"]);
        f.pane_mut().location = Location::Search { root: "/p".into(), query: "a".into() };
        assert!(matches!(
            f.run("pick.accept", ActionArgs::new().with("name", "nuevo.txt")),
            Err(ActionError::BadArgs { .. })
        ));
        assert_eq!(done(&f), None);
        assert!(f.s.window(f.win).unwrap().modals.is_empty());
    }

    #[test]
    fn carpeta_acepta_la_actual_o_la_elegida() {
        let mut f = fx(PickMode::Dir, false);
        f.ok("pick.accept", none());
        assert_eq!(done(&f), Some(PickResult::Accepted { paths: vec!["/p".into()], filter: 0 }));
        let mut g = fx(PickMode::Dir, false);
        g.select(&["d"]);
        g.ok("pick.accept", none());
        assert_eq!(done(&g), Some(PickResult::Accepted { paths: vec!["/p/d".into()], filter: 0 }));
    }

    #[test]
    fn cancel_marca_cancelado_una_sola_vez() {
        let mut f = fx(PickMode::Open, false);
        f.ok("pick.cancel", none());
        assert_eq!(done(&f), Some(PickResult::Cancelled));
        assert!(!f.enabled("pick.cancel", &none()));
    }

    #[test]
    fn filter_cambia_los_patrones_de_los_paneles() {
        let mut f = fx(PickMode::Open, false);
        f.ok("pick.filter", ActionArgs::new().with("index", 1));
        assert_eq!(f.s.window(f.win).unwrap().pick.as_ref().unwrap().current_filter, 1);
        assert_eq!(f.pane().filter.globs, vec!["*".to_string()]);
        f.ok("pick.filter", ActionArgs::new().with("index", 0));
        assert_eq!(f.pane().filter.globs, vec!["*.png".to_string(), "image/*".to_string()]);
        // El filtro elegido viaja en el resultado.
        f.select(&["a.png"]);
        f.ok("pick.filter", ActionArgs::new().with("index", 1));
        f.ok("pick.accept", none());
        assert!(matches!(done(&f), Some(PickResult::Accepted { filter: 1, .. })));
        let g = fx(PickMode::Open, false);
        assert!(!g.enabled("pick.filter", &ActionArgs::new().with("index", 2)));
    }
}
