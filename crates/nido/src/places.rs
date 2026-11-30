//! Barra lateral: lugares, dispositivos, red y papelera (dueño: **W3-2**).
//!
//! El widget vive en `nido_ui::sidebar::Sidebar`; aquí solo se enchufa y se le cubren dos
//! cosas que un widget no puede hacer:
//!
//! 1. **Los clics izquierdos** sobre la barra le llegan antes que al keymap. `keymap.toml` liga
//!    `mouse:left@sidebar` a `nav.open`, que dispararía al apretar (sin dejar arrastrar ni
//!    distinguir un dispositivo sin montar). El módulo le pasa `Down(Left)` al widget cuando cae
//!    dentro de la barra y, mientras esté apretado, también el movimiento y el `Up`. Los demás
//!    botones siguen el camino normal (keymap con `place`/`device` de `hit_args`).
//! 2. **La papelera llena o vacía.** Se mira `Trash/files` en un hilo (al crear la ventana y
//!    cada vez que termina un trabajo de papelera); el resultado es un `AtomicBool` que lee el
//!    widget al pintar. Un cambio se refleja en el siguiente `sync` (el módulo daña la barra).
//!
//! Plegar una sección, reordenar y ocultar lugares ya no viven en el widget: son acciones
//! (`sidebar.toggle_section`, `sidebar.move_place`, `sidebar.hide_place`, RFC 0008) que escriben
//! el `State`, y el widget lee de ahí.

use crate::hooks::{Hx, Module};
use nido_core::event::Event;
use nido_core::geom::Rect;
use nido_core::ids::{SurfaceId, WindowId};
use nido_core::input::{Button, Mods, PointerKind, UiEvent};
use nido_core::location::Location;
use nido_core::state::JobKind;
use nido_ui::sidebar::Sidebar;
use nido_ui::{Response, Slot, Ui};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Places {
    /// Ventanas con un clic izquierdo apretado dentro de la barra.
    grab: HashSet<WindowId>,
    trash_full: Arc<AtomicBool>,
    /// Hay un hilo mirando la papelera.
    checking: Arc<AtomicBool>,
    /// Lo último que se pintó (para dañar la barra cuando cambia).
    shown: bool,
}

impl Default for Places {
    fn default() -> Self {
        Places {
            grab: HashSet::new(),
            trash_full: Arc::new(AtomicBool::new(false)),
            checking: Arc::new(AtomicBool::new(false)),
            shown: false,
        }
    }
}

/// La carpeta de los archivos de la papelera: `$XDG_DATA_HOME/Trash/files` o
/// `~/.local/share/Trash/files`.
pub fn trash_files_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(base.join("Trash/files"))
}

/// ¿Hay algo en esa carpeta? (lee una sola entrada).
pub fn dir_has_entries(dir: &Path) -> bool {
    std::fs::read_dir(dir).map(|mut d| d.next().is_some()).unwrap_or(false)
}

impl Places {
    /// Mira la papelera en un hilo. Nunca más de uno a la vez.
    fn check_trash(&self) {
        if self.checking.swap(true, Ordering::SeqCst) {
            return;
        }
        let (full, checking) = (self.trash_full.clone(), self.checking.clone());
        let spawned = std::thread::Builder::new().name("nido-papelera".into()).spawn({
            let checking = checking.clone();
            move || {
                if let Some(d) = trash_files_dir() {
                    full.store(dir_has_entries(&d), Ordering::Relaxed);
                }
                checking.store(false, Ordering::SeqCst);
            }
        });
        if let Err(e) = spawned {
            log::warn!("no se pudo mirar la papelera: {e}");
            checking.store(false, Ordering::SeqCst);
        }
    }

    /// Pasa un evento de mouse al widget de la barra. `None` si no hay barra.
    fn forward(ui: &mut Ui, ev: &UiEvent, hx: &mut Hx) -> Option<Response> {
        let id = ui.slot(Slot::Sidebar);
        let mut cx = hx.cx();
        let bounds = ui.bounds(id, &mut cx)?;
        let w = ui.tree_mut().get_mut(id)?.widget_mut()?;
        Some(w.event(ev, bounds, &mut cx))
    }

    /// El área visible de la barra, en coordenadas de la ventana.
    fn visible_area(ui: &mut Ui, hx: &mut Hx) -> Option<Rect> {
        let id = ui.slot(Slot::Sidebar);
        let mut cx = hx.cx();
        ui.bounds(id, &mut cx)?;
        Some(ui.tree().get(id)?.clip())
    }
}

impl Module for Places {
    fn name(&self) -> &'static str {
        "places"
    }

    fn setup(&mut self, ui: &mut Ui, _hx: &mut Hx) {
        let mut sb = Sidebar::new();
        sb.set_trash_flag(self.trash_full.clone());
        ui.plug(Slot::Sidebar, Box::new(sb));
        self.check_trash();
    }

    fn sync(&mut self, ui: &mut Ui, hx: &mut Hx) -> Response {
        let now = self.trash_full.load(Ordering::Relaxed);
        if now == self.shown {
            return Response::default();
        }
        self.shown = now;
        match Self::visible_area(ui, hx) {
            Some(r) => Response { damage: Some(r), ..Default::default() },
            None => Response::default(),
        }
    }

    fn input(&mut self, surface: SurfaceId, ev: &UiEvent, ui: &mut Ui, hx: &mut Hx) -> Option<Response> {
        let SurfaceId::Window(w) = surface else { return None };
        let UiEvent::Pointer { kind, pos, mods, .. } = ev else { return None };
        match kind {
            PointerKind::Down(Button::Left) if *mods == Mods::NONE => {
                if !Self::visible_area(ui, hx)?.contains(*pos) {
                    return None;
                }
                self.grab.insert(w);
                Self::forward(ui, ev, hx)
            }
            PointerKind::Move | PointerKind::Up(Button::Left) if self.grab.contains(&w) => {
                if matches!(kind, PointerKind::Up(_)) {
                    self.grab.remove(&w);
                }
                Self::forward(ui, ev, hx).or_else(|| Some(Response::consumed()))
            }
            _ => None,
        }
    }

    fn event(&mut self, ev: &Event, _hx: &mut Hx) {
        let trash = match ev {
            Event::JobDone { kind, .. } => {
                matches!(kind, JobKind::Trash | JobKind::Restore | JobKind::DeleteFromTrash | JobKind::EmptyTrash)
            }
            Event::Changed { loc, .. } => *loc == Location::Trash,
            _ => false,
        };
        if trash {
            self.check_trash();
        }
    }

    fn window_closed(&mut self, window: WindowId) {
        self.grab.remove(&window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, Msg, Services};
    use crate::shot::{headless, settle};
    use nido_core::command::Command;
    use nido_core::geom::Point;
    use nido_core::ids::DeviceId;
    use nido_core::state::{Device, DeviceKind, SidebarSection};
    use std::time::Duration;

    #[test]
    fn papelera_vacia_y_llena() {
        let d = std::env::temp_dir().join(format!("nido-w32-papelera-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert!(!dir_has_entries(&d));
        std::fs::write(d.join("a.txt"), "x").unwrap();
        assert!(dir_has_entries(&d));
        assert!(!dir_has_entries(&d.join("no-existe")));
        let _ = std::fs::remove_dir_all(&d);
    }

    fn dispositivo(id: u64, kind: DeviceKind, mount: Option<&str>) -> Device {
        Device {
            id: DeviceId(id),
            label: format!("disp{id}"),
            kind,
            mount: mount.map(PathBuf::from),
            encrypted: false,
            locked: false,
            can_unmount: mount.is_some(),
            can_eject: false,
            size: None,
            free: None,
            icon: None,
            url: None,
        }
    }

    fn pointer(app: &mut App, w: WindowId, kind: PointerKind, p: Point, t: u32) {
        app.input(SurfaceId::Window(w), UiEvent::Pointer { kind, pos: p, mods: Mods::NONE, time_ms: t });
        app.flush();
    }

    /// Plegar, reordenar y ocultar pasan por acciones que escriben el estado (RFC 0008), y el
    /// estado serializado lo conserva.
    #[test]
    fn plegar_reordenar_y_ocultar_viven_en_el_estado() {
        let dir = std::env::temp_dir().join(format!("nido-w48-lateral-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (mut app, rx) = headless(Services::ListOnly, None, 1.0);
        let w = app.open(vec![Location::Local(dir.clone())], None);
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        let b = {
            let ui = app.ui(w).unwrap();
            ui.tree().get(ui.slot(Slot::Sidebar)).unwrap().bounds()
        };
        // Clic en el título «Lugares»: la sección queda plegada en el estado.
        let titulo = Point::new(b.x + 60.0, b.y + 4.0 + 13.0);
        pointer(&mut app, w, PointerKind::Move, titulo, 1);
        pointer(&mut app, w, PointerKind::Down(Button::Left), titulo, 2);
        pointer(&mut app, w, PointerKind::Up(Button::Left), titulo, 3);
        assert_eq!(app.state.window(w).unwrap().sidebar.collapsed, vec![SidebarSection::Places]);
        // Otro clic la despliega.
        pointer(&mut app, w, PointerKind::Down(Button::Left), titulo, 12);
        pointer(&mut app, w, PointerKind::Up(Button::Left), titulo, 13);
        assert!(app.state.window(w).unwrap().sidebar.collapsed.is_empty());

        // Arrastrar el lugar 1 más abajo: `place_order` cambia en el estado.
        let place = |i: f32| Point::new(b.x + 60.0, b.y + 4.0 + 26.0 + i * 30.0 + 15.0);
        pointer(&mut app, w, PointerKind::Move, place(1.0), 20);
        pointer(&mut app, w, PointerKind::Down(Button::Left), place(1.0), 21);
        pointer(&mut app, w, PointerKind::Move, place(4.0), 22);
        pointer(&mut app, w, PointerKind::Up(Button::Left), place(4.0), 23);
        let n = app.state.config.places.len();
        let orden = app.state.window(w).unwrap().sidebar.order(n);
        assert_ne!(orden, (0..n).collect::<Vec<_>>());
        assert_eq!(orden[4], 1, "el lugar 1 quedó donde se soltó: {orden:?}");

        // Ocultar: la fila desaparece y se avisa para guardar.
        app.record_routed(true);
        app.dispatch(
            w,
            nido_core::action::ActionId::new("sidebar.hide_place"),
            nido_core::action::ActionArgs::new().with("place", 0),
        );
        app.flush();
        assert!(app.state.config.places[0].hidden);

        // Todo sobrevive a serializar el estado y leerlo de nuevo.
        let otro: nido_core::State = toml::from_str(&toml::to_string(&app.state).unwrap()).unwrap();
        assert_eq!(otro.windows[0].sidebar.order(n), orden);
        assert!(otro.config.places[0].hidden);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// El clic izquierdo pasa por el módulo (no por `nav.open` del keymap): un lugar navega, un
    /// dispositivo sin montar manda `Mount`, y arrastrar un lugar no navega.
    #[test]
    fn clics_de_punta_a_punta() {
        let dir = std::env::temp_dir().join(format!("nido-w32-app-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lugar")).unwrap();
        let (mut app, rx) = headless(Services::ListOnly, None, 1.0);
        app.state.config.places[1].path = dir.join("lugar").to_string_lossy().into_owned();
        let w = app.open(vec![Location::Local(dir.clone())], None);
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        app.on_msg(Msg::Event(Box::new(Event::DevicesChanged(vec![
            dispositivo(7, DeviceKind::Usb, None),
            dispositivo(8, DeviceKind::Disk, Some("/run/media/x/y")),
        ]))));
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        let b = {
            let ui = app.ui(w).unwrap();
            ui.tree().get(ui.slot(Slot::Sidebar)).unwrap().bounds()
        };
        assert!(b.h > 100.0, "la barra tiene alto: {b:?}");
        // Filas: 4 de margen, título (26), lugares de 30.
        let place = |i: f32| Point::new(b.x + 60.0, b.y + 4.0 + 26.0 + i * 30.0 + 15.0);

        // Arrastrar el lugar 1 hacia abajo no navega.
        let (a, z) = (place(1.0), place(4.0));
        pointer(&mut app, w, PointerKind::Move, a, 1);
        pointer(&mut app, w, PointerKind::Down(Button::Left), a, 2);
        pointer(&mut app, w, PointerKind::Move, z, 3);
        pointer(&mut app, w, PointerKind::Up(Button::Left), z, 4);
        assert_eq!(app.state.window(w).unwrap().pane().location, Location::Local(dir.clone()));

        // El lugar 1 quedó después del 4 (fila 4): un clic ahí navega a su carpeta.
        let p = place(4.0);
        pointer(&mut app, w, PointerKind::Move, p, 10);
        pointer(&mut app, w, PointerKind::Down(Button::Left), p, 11);
        pointer(&mut app, w, PointerKind::Up(Button::Left), p, 12);
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        assert_eq!(
            app.state.window(w).unwrap().pane().location,
            Location::Local(dir.join("lugar")),
            "el clic en un lugar navega con el panel con foco"
        );

        // Dispositivo sin montar: Command::Mount.
        app.record_routed(true);
        let n_places = app.state.config.places.iter().filter(|p| !p.hidden).count() as f32;
        let dev_y = b.y + 4.0 + 26.0 + n_places * 30.0 + 6.0 + 26.0 + 15.0;
        let p = Point::new(b.x + 60.0, dev_y);
        pointer(&mut app, w, PointerKind::Move, p, 20);
        pointer(&mut app, w, PointerKind::Down(Button::Left), p, 21);
        pointer(&mut app, w, PointerKind::Up(Button::Left), p, 22);
        let r = std::mem::take(&mut app.routed);
        assert!(r.iter().any(|c| matches!(c, Command::Mount(DeviceId(7)))), "{r:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
