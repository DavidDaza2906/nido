//! `sidebar.*`: plegar secciones, reordenar y ocultar lugares de la barra lateral (RFC 0008).
//!
//! Todo se guarda en el `State`, así sobrevive a `save_state`/`load_state` (y a recrear la `Ui`):
//!
//! - el plegado, en `Window::sidebar.collapsed`;
//! - el orden, en `Window::sidebar.place_order` (una permutación de `config.places`);
//! - lo oculto, en `config.places[i].hidden`, y se avisa al binario con el `Command::Plugin`
//!   reservado `nido` / `save_places` para que lo escriba en `config.toml`;
//! - los nombres: el de un lugar en `config.places[i].label` y el de un servidor en
//!   `config.server_names` (por su dirección), y se guardan igual.
//!
//! `sidebar.show_hidden` vuelve a mostrar todos los ocultos; `sidebar.rename` abre el diálogo
//! «Cambiar nombre», que termina en `sidebar.set_name`.

use crate::act_if;
use crate::common::*;
use nido_core::action::{ActionArgs, Ctx, Query, Registry};
use nido_core::command::Command;
use nido_core::ids::PluginId;
use nido_core::state::{DeviceKind, Modal, SidebarSection};

pub(crate) fn register(r: &mut Registry) {
    r.replace(
        act_if("sidebar.toggle_section", "Plegar o desplegar la sección", "", toggle_section, section_ok)
            .hidden_from_palette(),
    );
    r.replace(act_if("sidebar.move_place", "Mover el lugar", "", move_place, move_ok).hidden_from_palette());
    r.replace(act_if("sidebar.hide_place", "Ocultar el lugar", "", hide_place, hide_ok).hidden_from_palette());
    r.replace(act_if("sidebar.show_hidden", "Mostrar lugares ocultos", "view-visible", show_hidden, |q| {
        q.state.config.places.iter().any(|p| p.hidden)
    }));
    r.replace(act_if("sidebar.rename", "Cambiar nombre", "edit-rename", rename, rename_ok).hidden_from_palette());
    r.replace(act_if("sidebar.set_name", "Poner nombre", "", set_name, set_name_ok).hidden_from_palette());
}

fn save(ctx: &mut Ctx) {
    ctx.send(Command::Plugin {
        plugin: PluginId("nido".into()),
        name: "save_places".into(),
        payload: toml::Value::Table(toml::Table::new()),
    });
}

/// La dirección del servidor `device` de los argumentos, si es uno de red.
fn server_url(q_state: &nido_core::State, args: &ActionArgs) -> Option<String> {
    let id = args.device()?;
    let d = q_state.devices.iter().find(|d| d.id == id)?;
    (d.kind == DeviceKind::Network).then(|| d.url.clone()).flatten()
}

/// Vuelve a mostrar todos los lugares ocultos.
fn show_hidden(ctx: &mut Ctx, _args: &ActionArgs) -> R {
    let mut any = false;
    for p in &mut ctx.state.config.places {
        any |= std::mem::replace(&mut p.hidden, false);
    }
    if any {
        save(ctx);
    }
    Ok(())
}

fn rename_ok(q: &Query) -> bool {
    q.win().is_some() && (place_arg(q, "place").is_some() || server_url(q.state, q.args).is_some())
}

/// Abre «Cambiar nombre» para el lugar `place` o el servidor `device`.
fn rename(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let n = ctx.state.config.places.len();
    let place = args.int("place").and_then(|i| usize::try_from(i).ok()).filter(|i| *i < n);
    let url = if place.is_some() { None } else { server_url(ctx.state, args) };
    if place.is_none() && url.is_none() {
        return Err(bad("sidebar.rename", "place", "ni un lugar ni un servidor"));
    }
    let w = ctx.win_mut().ok_or_else(|| no_pane("sidebar.rename"))?;
    push_modal(w, Modal::RenameSidebar { place, url });
    Ok(())
}

fn set_name_ok(q: &Query) -> bool {
    q.args.str("name").is_some() && (place_arg(q, "place").is_some() || q.args.str("url").is_some())
}

/// Pone el nombre `name` al lugar `place` o al servidor `url`. En un servidor, un nombre vacío
/// vuelve al que da el sistema; un lugar no puede quedar sin nombre.
fn set_name(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let name = args.str("name").ok_or_else(|| bad("sidebar.set_name", "name", "falta el nombre"))?.trim().to_string();
    let n = ctx.state.config.places.len();
    if let Some(i) = args.int("place") {
        let i = usize::try_from(i)
            .ok()
            .filter(|i| *i < n)
            .ok_or_else(|| bad("sidebar.set_name", "place", "ese lugar no existe"))?;
        if name.is_empty() {
            return Err(bad("sidebar.set_name", "name", "un lugar necesita un nombre"));
        }
        if ctx.state.config.places[i].label == name {
            return Ok(());
        }
        ctx.state.config.places[i].label = name;
    } else {
        let url =
            args.str("url").ok_or_else(|| bad("sidebar.set_name", "url", "falta el lugar o el servidor"))?.to_string();
        let names = &mut ctx.state.config.server_names;
        let before = names.get(&url).cloned();
        if name.is_empty() {
            names.remove(&url);
        } else {
            names.insert(url.clone(), name);
        }
        if names.get(&url) == before.as_ref() {
            return Ok(());
        }
    }
    save(ctx);
    Ok(())
}

fn section(args: &ActionArgs) -> Option<SidebarSection> {
    match args.str("section")? {
        "places" => Some(SidebarSection::Places),
        "devices" => Some(SidebarSection::Devices),
        "network" => Some(SidebarSection::Network),
        "system" => Some(SidebarSection::System),
        _ => None,
    }
}

fn section_ok(q: &Query) -> bool {
    q.win().is_some() && section(q.args).is_some()
}

/// Pliega o despliega una sección. `on = true` la pliega, `on = false` la despliega; sin `on`
/// la alterna.
fn toggle_section(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let s = section(args).ok_or_else(|| bad("sidebar.toggle_section", "section", "places, devices o network"))?;
    let w = ctx.win_mut().ok_or_else(|| no_pane("sidebar.toggle_section"))?;
    let now = w.sidebar.collapsed.contains(&s);
    let fold = args.bool("on").unwrap_or(!now);
    w.sidebar.collapsed.retain(|x| *x != s);
    if fold {
        w.sidebar.collapsed.push(s);
    }
    Ok(())
}

/// El índice `k` de los argumentos si es un lugar de `config.places`.
fn place_arg(q: &Query, k: &str) -> Option<usize> {
    let i = usize::try_from(q.args.int(k)?).ok()?;
    (i < q.state.config.places.len()).then_some(i)
}

fn move_ok(q: &Query) -> bool {
    q.win().is_some()
        && place_arg(q, "place").is_some()
        && (q.args.int("before").is_none() || place_arg(q, "before").is_some())
}

/// Mueve el lugar `place` para que quede antes de `before` (sin él, al final).
fn move_place(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let n = ctx.state.config.places.len();
    let idx = |k: &str| usize::try_from(args.int(k)?).ok().filter(|i| *i < n);
    let place = idx("place").ok_or_else(|| bad("sidebar.move_place", "place", "ese lugar no existe"))?;
    let before = match args.int("before") {
        None => None,
        Some(_) => Some(idx("before").ok_or_else(|| bad("sidebar.move_place", "before", "ese lugar no existe"))?),
    };
    let w = ctx.win_mut().ok_or_else(|| no_pane("sidebar.move_place"))?;
    let mut order = w.sidebar.order(n);
    if before == Some(place) {
        return Ok(());
    }
    order.retain(|p| *p != place);
    let at = before.and_then(|b| order.iter().position(|p| *p == b)).unwrap_or(order.len());
    order.insert(at, place);
    w.sidebar.place_order = order;
    Ok(())
}

fn hide_ok(q: &Query) -> bool {
    q.win().is_some() && place_arg(q, "place").is_some()
}

/// Oculta (`on = true`) o muestra (`on = false`) un lugar; sin `on` alterna.
fn hide_place(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let n = ctx.state.config.places.len();
    let i = args
        .int("place")
        .and_then(|i| usize::try_from(i).ok())
        .filter(|i| *i < n)
        .ok_or_else(|| bad("sidebar.hide_place", "place", "ese lugar no existe"))?;
    let p = &mut ctx.state.config.places[i];
    p.hidden = args.bool("on").unwrap_or(!p.hidden);
    ctx.send(Command::Plugin {
        plugin: PluginId("nido".into()),
        name: "save_places".into(),
        payload: toml::Value::Table(toml::Table::new()),
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use nido_core::ActionError;
    use nido_core::state::State;

    fn place(i: i64) -> ActionArgs {
        ActionArgs::new().with("place", i)
    }

    fn order(f: &Fx) -> Vec<usize> {
        f.s.window(f.win).unwrap().sidebar.order(f.s.config.places.len())
    }

    /// El estado serializado y leído de nuevo (lo que hace `nido shot --save-state/--state`).
    fn roundtrip(f: &Fx) -> State {
        let text = toml::to_string(&f.s).expect("serializa");
        toml::from_str(&text).expect("lee")
    }

    #[test]
    fn toggle_section_alterna_fija_y_persiste() {
        let mut f = Fx::new("/a", &[]);
        let col = |f: &Fx| f.s.window(f.win).unwrap().sidebar.collapsed.clone();
        f.ok("sidebar.toggle_section", ActionArgs::new().with("section", "devices"));
        assert_eq!(col(&f), vec![SidebarSection::Devices]);
        f.ok("sidebar.toggle_section", ActionArgs::new().with("section", "places").with("on", true));
        f.ok("sidebar.toggle_section", ActionArgs::new().with("section", "places").with("on", true));
        assert_eq!(col(&f), vec![SidebarSection::Devices, SidebarSection::Places], "on no duplica");
        assert_eq!(roundtrip(&f).windows[0].sidebar.collapsed, col(&f), "se persiste");
        f.ok("sidebar.toggle_section", ActionArgs::new().with("section", "devices"));
        f.ok("sidebar.toggle_section", ActionArgs::new().with("section", "places").with("on", false));
        assert!(col(&f).is_empty());
        assert!(!f.enabled("sidebar.toggle_section", &ActionArgs::new().with("section", "otra")));
        assert!(!f.enabled("sidebar.toggle_section", &none()));
        assert!(matches!(f.run("sidebar.toggle_section", none()), Err(ActionError::Disabled(_))));
    }

    #[test]
    fn move_place_antes_de_otro_o_al_final_y_persiste() {
        let mut f = Fx::new("/a", &[]);
        assert!(f.s.config.places.len() >= 5);
        assert_eq!(&order(&f)[..4], &[0, 1, 2, 3]);
        f.ok("sidebar.move_place", place(3).with("before", 1));
        assert_eq!(&order(&f)[..5], &[0, 3, 1, 2, 4]);
        f.ok("sidebar.move_place", place(0));
        assert_eq!(*order(&f).last().unwrap(), 0);
        f.ok("sidebar.move_place", place(2).with("before", 2));
        let o = order(&f);
        let mut sorted = o.clone();
        sorted.sort();
        assert_eq!(sorted, (0..f.s.config.places.len()).collect::<Vec<_>>(), "sigue siendo una permutación");
        assert_eq!(roundtrip(&f).windows[0].sidebar.place_order, o, "se persiste");
        assert!(!f.enabled("sidebar.move_place", &place(99)));
        assert!(!f.enabled("sidebar.move_place", &place(1).with("before", 99)));
        assert!(!f.enabled("sidebar.move_place", &none()));
    }

    #[test]
    fn un_orden_que_ya_no_es_permutacion_se_ignora() {
        let mut f = Fx::new("/a", &[]);
        f.s.window_mut(f.win).unwrap().sidebar.place_order = vec![1, 1, 0];
        assert_eq!(order(&f), (0..f.s.config.places.len()).collect::<Vec<_>>());
        // Un estado viejo, sin el campo, se lee con el orden natural.
        let mut text = toml::to_string(&f.s).unwrap();
        text = text.lines().filter(|l| !l.starts_with("place_order")).collect::<Vec<_>>().join("\n");
        let back: State = toml::from_str(&text).expect("sin place_order");
        assert!(back.windows[0].sidebar.place_order.is_empty());
    }

    fn saves(f: &mut Fx) -> usize {
        f.take().iter().filter(|c| matches!(c, Command::Plugin { name, .. } if name == "save_places")).count()
    }

    #[test]
    fn mostrar_lugares_ocultos() {
        let mut f = Fx::new("/a", &[]);
        assert!(!f.enabled("sidebar.show_hidden", &none()), "sin ocultos no aparece en el menú");
        f.ok("sidebar.hide_place", place(1));
        f.ok("sidebar.hide_place", place(2));
        f.take();
        assert!(f.enabled("sidebar.show_hidden", &none()));
        f.ok("sidebar.show_hidden", none());
        assert!(f.s.config.places.iter().all(|p| !p.hidden));
        assert_eq!(saves(&mut f), 1);
        assert!(roundtrip(&f).config.places.iter().all(|p| !p.hidden), "se persiste");
    }

    #[test]
    fn cambiar_nombre_de_un_lugar_y_de_un_servidor() {
        use nido_core::ids::DeviceId;
        use nido_core::state::Device;
        let mut f = Fx::new("/a", &[]);
        f.s.devices.push(Device {
            id: DeviceId(7),
            label: "server en 192.168.2.18".into(),
            kind: DeviceKind::Network,
            mount: Some("/run/user/1000/gvfs/sftp:host=192.168.2.18,user=server".into()),
            encrypted: false,
            locked: false,
            can_unmount: true,
            can_eject: false,
            size: None,
            free: None,
            icon: None,
            url: Some("sftp://server@192.168.2.18/".into()),
        });
        // El clic derecho sobre el lugar 1 abre el diálogo para ese lugar.
        f.ok("sidebar.rename", place(1));
        assert_eq!(f.s.window(f.win).unwrap().modals.last(), Some(&Modal::RenameSidebar { place: Some(1), url: None }));
        f.ok("win.escape", none());
        // Sobre el servidor, para su dirección.
        let dev = ActionArgs::new().with("device", ActionArgs::id_value(7));
        f.ok("sidebar.rename", dev);
        assert_eq!(
            f.s.window(f.win).unwrap().modals.last(),
            Some(&Modal::RenameSidebar { place: None, url: Some("sftp://server@192.168.2.18/".into()) })
        );
        f.take();
        // Poner los nombres.
        f.ok("sidebar.set_name", place(1).with("name", "  Mi escritorio "));
        assert_eq!(f.s.config.places[1].label, "Mi escritorio");
        let url = || ActionArgs::new().with("url", "sftp://server@192.168.2.18/");
        f.ok("sidebar.set_name", url().with("name", "Homelab"));
        assert_eq!(f.s.config.server_names.get("sftp://server@192.168.2.18/").map(String::as_str), Some("Homelab"));
        assert_eq!(saves(&mut f), 2);
        let back = roundtrip(&f);
        assert_eq!(back.config.places[1].label, "Mi escritorio");
        assert_eq!(back.config.server_names.len(), 1);
        // Mismo nombre: nada que guardar. Vacío en un servidor: vuelve al de siempre.
        f.ok("sidebar.set_name", url().with("name", "Homelab"));
        assert_eq!(saves(&mut f), 0);
        f.ok("sidebar.set_name", url().with("name", ""));
        assert!(f.s.config.server_names.is_empty());
        assert_eq!(saves(&mut f), 1);
        // Un lugar no puede quedar sin nombre.
        assert!(f.run("sidebar.set_name", place(1).with("name", " ")).is_err());
        assert_eq!(f.s.config.places[1].label, "Mi escritorio");
    }

    #[test]
    fn hide_place_alterna_fija_y_avisa_para_guardar() {
        let mut f = Fx::new("/a", &[]);
        f.take();
        f.ok("sidebar.hide_place", place(2));
        assert!(f.s.config.places[2].hidden);
        assert!(matches!(
            &f.take()[..],
            [Command::Plugin { plugin, name, .. }] if plugin.0 == "nido" && name == "save_places"
        ));
        assert!(roundtrip(&f).config.places[2].hidden, "se persiste");
        f.ok("sidebar.hide_place", place(2).with("on", true));
        assert!(f.s.config.places[2].hidden, "on = true no alterna");
        f.ok("sidebar.hide_place", place(2).with("on", false));
        assert!(!f.s.config.places[2].hidden);
        assert!(!f.enabled("sidebar.hide_place", &place(99)));
        assert!(!f.enabled("sidebar.hide_place", &none()));
    }
}
