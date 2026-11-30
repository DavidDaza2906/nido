//! Arrastrar y soltar (dueño: **W3-4**).
//!
//! La lógica pura (destino bajo el puntero, mover/copiar/enlazar, rechazos, plan de soltar) vive
//! en `nido_ui::dnd`; este módulo la conecta con la `Ui`, la plataforma y los servicios.
//!
//! ## Flujo
//!
//! - **Salir** (`PlatformRequest::StartDrag`, lo pide la selección con mouse): se recuerdan los
//!   archivos ([`Dnd::dragging`]) y se le pasa el arrastre a `nido-wl`, que ofrece `text/uri-list`
//!   (más `x-special/gnome-copied-files` y texto). Al terminar llega `DragFinished`: si el
//!   destino (otra app) movió los archivos (`Some(Move)`) se refrescan los paneles. Nada se
//!   borra desde aquí.
//! - **Entrar** (`DndEnter` / `DndMotion` desde `nido-wl`, también cuando el origen es nido
//!   mismo: soltar en otra carpeta, otro panel, la barra lateral o una pestaña): se le manda a
//!   la `Ui` un `Pointer::Move` sintético en esa posición (así la fila, el lugar o la pestaña bajo
//!   el puntero se resaltan con su hover y `Ui::hit` devuelve `entry` / `place` / `device` /
//!   `tab`); con el resultado se calcula el destino y se contesta con
//!   `PlatformRequest::DndFeedback` (aceptar solo si el destino se puede escribir y el origen
//!   ofrece archivos o una imagen). Si el destino es el panel mismo (no una fila) se le dibuja un
//!   marco de acento ([`Framed`]).
//! - **Soltar** (`DndDrop`): [`nido_ui::dnd::plan_drop`] decide. Archivos: `ops.drop`
//!   (`paths`, `dest`, `action`; `ask` abre `Modal::DropAsk`). URLs `http(s)`/`ftp`:
//!   `JobSpec::Download`. Una imagen suelta: `JobSpec::WriteData`. Soltar algo sobre sí mismo o
//!   dentro de sí mismo se rechaza (y `ops.drop` lo vuelve a rechazar). Un mover que falla no
//!   borra el origen: lo garantiza `nido-ops` (copia y verifica antes de borrar).
//!
//! La acción (`mover` / `copiar` / `enlazar` / `preguntar`) sale de los modificadores del
//! arrastre (`shift` mueve, `ctrl` copia, `ctrl+shift` enlaza) y, sin ellos, de
//! `general.drag_same_fs` / `drag_other_fs`. Al soltar vale la acción que el compositor
//! devuelve en `DndDrop::action` (la negociada con el origen a partir de lo que se contestó).
//!
//! ## Pasos manuales (requieren manos y apps reales; no se pudieron probar sin ellas)
//!
//! 1. **Dentro de nido, a una carpeta.** Abrir nido con `~/prueba` que tenga `a.txt` y una
//!    subcarpeta `sub`. Arrastrar `a.txt` sobre `sub`: la fila `sub` se resalta mientras el
//!    puntero está encima; al soltar, `a.txt` pasa a `sub` (mismo disco: mover por defecto). Con
//!    `ctrl` apretado al soltar se copia; con `ctrl+shift`, se enlaza; con `shift`, se mueve.
//! 2. **A otro panel.** Con la vista dividida, arrastrar un archivo al panel de al lado: el
//!    panel recibe un marco de acento y el archivo aparece en él.
//! 3. **A la barra lateral y a una pestaña.** Arrastrar un archivo sobre un lugar (Descargas) y
//!    sobre una pestaña de otra carpeta: se resalta y se mueve ahí. Sobre la papelera, el
//!    cursor no debe aceptar. (Dependen de que las barras de W3-2 y W3-3 informen `place` /
//!    `device` / `tab` en `hit_args` y resalten su fila con el `Pointer::Move`.)
//! 4. **Rechazos.** Arrastrar una carpeta sobre sí misma o sobre una de sus subcarpetas: no se
//!    acepta (cursor de prohibido) y no pasa nada al soltar. Arrastrar un archivo y soltarlo en
//!    la misma carpeta: tampoco (con `ctrl` sí duplica).
//! 5. **Preguntar.** En `config.toml` poner `drag_same_fs = "ask"`; arrastrar a otra carpeta: debe
//!    abrirse el diálogo `DropAsk` (de W3-6) con copiar / mover / enlazar.
//! 6. **Hacia otras apps.** Arrastrar un archivo desde nido hasta una conversación de Telegram
//!    Desktop (debe adjuntarlo) y hasta una pestaña de Firefox (debe subirlo / abrirlo). Arrastrar
//!    hasta otro gestor de archivos (Nautilus/Dolphin): copia o mueve según la tecla; si mueve,
//!    nido refresca el panel de origen al terminar.
//! 7. **Desde otras apps.** Arrastrar un archivo desde Nautilus a un panel de nido: se copia
//!    (otro disco por defecto; `ctrl` / `shift` lo cambian). Arrastrar desde Firefox una imagen
//!    de una página: debe aparecer `Imagen soltada.png` (o la URL se descarga con `Download`).
//!    Arrastrar un enlace `https://…/archivo.zip` desde Firefox: se descarga en la carpeta.
//!    Arrastrar desde Telegram un adjunto: se guarda como archivo.
//! 8. **Sin pérdidas.** Arrastrar a una carpeta sin permiso de escritura (`chmod 555`): no se
//!    acepta. Mover entre discos y cancelar a la mitad: el origen sigue donde estaba.

use crate::hooks::{Hx, Module};
use nido_core::action::{ActionArgs, ActionId};
use nido_core::command::Command;
use nido_core::config::InputContext;
use nido_core::geom::{Point, Rect, Size};
use nido_core::ids::{JobId, PaneId, SurfaceId, WindowId};
use nido_core::input::{Button, DndAction, HitTarget, Mods, PointerKind, UiEvent};
use nido_core::state::State;
use nido_px::Canvas;
use nido_ui::dnd::{self, Feedback, Reject};
use nido_ui::{Constraints, Cx, NodeId, PaneSlot, PlatformRequest, Response, Slot, Ui, Widget};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

/// Qué panel lleva el marco de "se soltaría aquí" (compartido con los [`Framed`]).
#[derive(Default)]
struct Mark {
    pane: Option<PaneId>,
}

/// Envuelve la vista de un panel y le dibuja encima el marco de destino de soltar. Delega todo lo
/// demás tal cual.
struct Framed {
    inner: Box<dyn Widget>,
    pane: PaneId,
    mark: Rc<RefCell<Mark>>,
    /// Mientras este widget vive, el `Weak` que guarda el módulo se puede subir.
    _alive: Rc<()>,
}

/// El hueco que queda un instante mientras se envuelve la vista.
struct Hole;

impl Widget for Hole {
    fn layout(&mut self, c: Constraints, _cx: &mut Cx) -> Size {
        c.clamp(Size::default())
    }
    fn paint(&mut self, _canvas: &mut Canvas, _bounds: Rect, _cx: &mut Cx) {}
    fn event(&mut self, _ev: &UiEvent, _bounds: Rect, _cx: &mut Cx) -> Response {
        Response::default()
    }
}

impl Widget for Framed {
    fn layout(&mut self, c: Constraints, cx: &mut Cx) -> Size {
        self.inner.layout(c, cx)
    }
    fn paint(&mut self, canvas: &mut Canvas, bounds: Rect, cx: &mut Cx) {
        self.inner.paint(canvas, bounds, cx);
        if self.mark.borrow().pane == Some(self.pane) {
            let c = cx.theme.colors.accent;
            canvas.fill_rect(bounds, c.with_alpha(28));
            let r = Rect::new(bounds.x + 1.5, bounds.y + 1.5, (bounds.w - 3.0).max(0.0), (bounds.h - 3.0).max(0.0));
            canvas.stroke_rounded(r, 6.0, 3.0, c);
        }
    }
    fn event(&mut self, ev: &UiEvent, bounds: Rect, cx: &mut Cx) -> Response {
        self.inner.event(ev, bounds, cx)
    }
    fn hit(&self, p: Point, bounds: Rect) -> Option<HitTarget> {
        self.inner.hit(p, bounds)
    }
    fn hit_args(&self, p: Point, bounds: Rect) -> ActionArgs {
        self.inner.hit_args(p, bounds)
    }
    fn input_context(&self) -> InputContext {
        self.inner.input_context()
    }
    fn sync(&mut self, state: &State, cx: &mut Cx) -> bool {
        self.inner.sync(state, cx)
    }
    fn animating(&self) -> bool {
        self.inner.animating()
    }
    fn tick(&mut self, now: u32) -> bool {
        self.inner.tick(now)
    }
}

/// Lo que trae un `DndDrop`: archivos, URIs, datos sueltos y la acción negociada.
type Dropped<'a> = (&'a [PathBuf], &'a [String], Option<&'a (String, std::sync::Arc<[u8]>)>, DndAction);

/// Lo que se sabe de un arrastre que está sobre la ventana.
#[derive(Default)]
struct Over {
    mimes: Vec<String>,
    mods: Mods,
    /// Lo último que se le contestó al origen (para no repetirlo en cada movimiento).
    last: Option<(Option<String>, DndAction)>,
}

pub struct Dnd {
    /// Archivos de un arrastre que empezó en nido y no terminó.
    dragging: Option<Vec<PathBuf>>,
    /// Ese arrastre se soltó dentro de nido (la acción ya la hizo `ops.drop`).
    dropped_here: bool,
    /// La hoja que empezó el arrastre todavía tiene capturado el puntero: el compositor se
    /// queda con el botón soltado (agarre de DnD) y el `Up` nunca llega. Mientras siga así, los
    /// `Move` sintéticos irían solo a esa hoja y la vista del otro panel (o la barra lateral)
    /// no sabría qué hay bajo el puntero: se soltaría en la carpeta del panel en vez de en la
    /// carpeta señalada.
    held: bool,
    over: Option<Over>,
    /// El destino bajo el puntero ahora (para tests y depuración).
    current: Option<dnd::Target>,
    mark: Rc<RefCell<Mark>>,
    frames: HashMap<(WindowId, NodeId), Weak<()>>,
    /// Para resolver `~` de los lugares de la barra lateral.
    pub home: Option<PathBuf>,
}

impl Default for Dnd {
    fn default() -> Self {
        Dnd {
            dragging: None,
            dropped_here: false,
            held: false,
            over: None,
            current: None,
            mark: Rc::default(),
            frames: HashMap::new(),
            home: Some(crate::app::home()),
        }
    }
}

impl Dnd {
    /// Los archivos que se están arrastrando desde nido, si hay un arrastre propio en curso.
    pub fn dragging(&self) -> Option<&[PathBuf]> {
        self.dragging.as_deref()
    }

    /// El destino que hay bajo el puntero durante un arrastre sobre la ventana.
    pub fn target(&self) -> Option<&dnd::Target> {
        self.current.as_ref()
    }

    /// Suelta la captura del puntero que dejó el `Down` que empezó un arrastre propio (un `Up`
    /// sintético; la selección ya está en reposo y no hace nada con él).
    fn release(&mut self, surface: SurfaceId, pos: Point, ui: &mut Ui, hx: &mut Hx) -> Response {
        if !std::mem::take(&mut self.held) {
            return Response::default();
        }
        let up = UiEvent::Pointer { kind: PointerKind::Up(Button::Left), pos, mods: Mods::NONE, time_ms: hx.now_ms };
        let mut cx = hx.cx();
        ui.event(surface, &up, &mut cx)
    }

    /// Qué hay bajo `pos` y qué se le contesta al origen. De paso mueve el hover de la `Ui`.
    fn probe(&mut self, surface: SurfaceId, pos: Point, mods: Mods, ui: &mut Ui, hx: &mut Hx) -> (Feedback, Response) {
        let state: &State = hx.state;
        let window = hx.window;
        let mv = UiEvent::Pointer { kind: PointerKind::Move, pos, mods, time_ms: hx.now_ms };
        let (mut r, hit) = {
            let mut cx = hx.cx();
            let r = ui.event(surface, &mv, &mut cx);
            let h = ui.hit(pos, &mut cx);
            (r, h)
        };
        let (zone, pane, args) = match hit {
            Some(h) => (h.target, h.pane, h.args),
            None => (None, None, ActionArgs::new()),
        };
        let sources: Vec<PathBuf> = self.dragging.clone().unwrap_or_default();
        let mimes = self.over.as_ref().map(|o| o.mimes.clone()).unwrap_or_default();
        let fb = dnd::feedback(state, window, zone, pane, &args, &sources, mods, &mimes, self.home.as_deref());
        // Solo se resalta la fila si el destino es una fila; si no, se apaga el hover.
        if !fb.target.as_ref().is_some_and(|t| t.kind.highlights_row()) {
            let leave = UiEvent::Pointer { kind: PointerKind::Leave, pos, mods, time_ms: hx.now_ms };
            let mut cx = hx.cx();
            r = r.merge(ui.event(surface, &leave, &mut cx));
        }
        (fb, r)
    }

    /// Cambia el marco del panel destino y daña lo que hace falta.
    fn set_mark(&mut self, pane: Option<PaneId>, ui: &mut Ui) {
        let old = self.mark.borrow().pane;
        if old == pane {
            return;
        }
        self.mark.borrow_mut().pane = pane;
        for p in [old, pane].into_iter().flatten() {
            ui.damage_pane(p);
        }
    }

    fn motion(&mut self, surface: SurfaceId, pos: Point, mods: Mods, ui: &mut Ui, hx: &mut Hx) -> Response {
        if let Some(o) = self.over.as_mut() {
            o.mods = mods;
        }
        let (fb, mut r) = self.probe(surface, pos, mods, ui, hx);
        let mark = fb.target.as_ref().filter(|t| t.kind == dnd::TargetKind::Pane).and_then(|t| t.pane);
        self.set_mark(mark, ui);
        self.current = fb.target.clone();
        let answer = (fb.accept.clone(), fb.action);
        if self.over.as_ref().is_some_and(|o| o.last.as_ref() != Some(&answer)) {
            if let Some(o) = self.over.as_mut() {
                o.last = Some(answer.clone());
            }
            r.platform.push(PlatformRequest::DndFeedback { accept: answer.0, action: answer.1 });
        }
        r
    }

    fn leave(&mut self, surface: SurfaceId, ui: &mut Ui, hx: &mut Hx) -> Response {
        self.over = None;
        self.current = None;
        self.set_mark(None, ui);
        let ev =
            UiEvent::Pointer { kind: PointerKind::Leave, pos: Point::default(), mods: Mods::NONE, time_ms: hx.now_ms };
        let mut cx = hx.cx();
        ui.event(surface, &ev, &mut cx)
    }

    #[allow(clippy::too_many_arguments)]
    fn dropped(&mut self, surface: SurfaceId, pos: Point, ev: Dropped<'_>, ui: &mut Ui, hx: &mut Hx) -> Response {
        let (paths, uris, data, action) = ev;
        let mods = self.over.as_ref().map(|o| o.mods).unwrap_or_default();
        let (fb, mut r) = self.probe(surface, pos, mods, ui, hx);
        self.over = None;
        self.current = None;
        self.set_mark(None, ui);
        let leave = UiEvent::Pointer { kind: PointerKind::Leave, pos, mods, time_ms: hx.now_ms };
        {
            let mut cx = hx.cx();
            r = r.merge(ui.event(surface, &leave, &mut cx));
        }
        // El destino se vuelve a resolver sin las exigencias de "aceptar": aquí ya se soltó.
        let Some(target) = fb.target else {
            log::debug!("soltar: aquí no se puede soltar");
            return r;
        };
        if self.dragging.is_some() {
            self.dropped_here = true;
        }
        match dnd::plan_drop(&target, paths, uris, data, action) {
            Ok(plan) => {
                for spec in plan.jobs {
                    hx.cmd.send(Command::Job { id: JobId::fresh(), spec, origin: Some(hx.window) });
                }
                r.actions.extend(plan.actions);
            }
            Err(Reject::Itself) => log::warn!("soltar: no se puede soltar algo sobre sí mismo ni dentro de sí mismo"),
            Err(why) => log::debug!("soltar: nada que hacer ({why:?})"),
        }
        r
    }

    /// Refrescar los paneles de la ventana (después de que otra app movió archivos nuestros).
    fn refresh(&self, hx: &Hx) -> Vec<(ActionId, ActionArgs)> {
        let Some(w) = hx.state.window(hx.window) else { return vec![] };
        w.tab()
            .panes
            .iter()
            .filter(|p| p.location.path().is_some())
            .map(|p| (ActionId::new("nav.refresh"), ActionArgs::new().with("pane", ActionArgs::id_value(p.id.0))))
            .collect()
    }
}

impl Module for Dnd {
    fn name(&self) -> &'static str {
        "dnd"
    }

    /// Envuelve la vista de cada panel con el marco de destino (si todavía no lo está: la `Ui`
    /// cambia el widget cuando el panel cambia de vista).
    fn sync(&mut self, ui: &mut Ui, hx: &mut Hx) -> Response {
        let window = hx.window;
        for slot in [PaneSlot::First, PaneSlot::Second] {
            let id = ui.slot(Slot::View(slot));
            if self.frames.get(&(window, id)).is_some_and(|w| w.strong_count() > 0) {
                continue;
            }
            let Some(pane) = ui.tree().pane_of(id) else { continue };
            let Some(old) = ui.tree_mut().set_widget(id, Box::new(Hole)) else { continue };
            let alive = Rc::new(());
            self.frames.insert((window, id), Rc::downgrade(&alive));
            let framed = Framed { inner: old, pane, mark: self.mark.clone(), _alive: alive };
            ui.tree_mut().set_widget(id, Box::new(framed));
            ui.relayout();
            ui.damage_pane(pane);
        }
        Response::default()
    }

    fn input(&mut self, surface: SurfaceId, ev: &UiEvent, ui: &mut Ui, hx: &mut Hx) -> Option<Response> {
        if !matches!(surface, SurfaceId::Window(_)) {
            return None;
        }
        match ev {
            UiEvent::DndEnter { pos, mimes } => {
                self.over = Some(Over { mimes: mimes.clone(), ..Over::default() });
                let r = self.release(surface, *pos, ui, hx);
                Some(r.merge(self.motion(surface, *pos, Mods::NONE, ui, hx)))
            }
            UiEvent::DndMotion { pos, mods } => {
                if self.over.is_none() {
                    self.over = Some(Over::default());
                }
                let r = self.release(surface, *pos, ui, hx);
                Some(r.merge(self.motion(surface, *pos, *mods, ui, hx)))
            }
            UiEvent::DndLeave => Some(self.leave(surface, ui, hx)),
            UiEvent::DndDrop { pos, paths, uris, data, action } => {
                let r = self.release(surface, *pos, ui, hx);
                Some(r.merge(self.dropped(surface, *pos, (paths, uris, data.as_ref(), *action), ui, hx)))
            }
            _ => None,
        }
    }

    fn after_input(&mut self, surface: SurfaceId, ev: &UiEvent, _r: &Response, ui: &mut Ui, hx: &mut Hx) -> Response {
        let UiEvent::DragFinished { action } = ev else { return Response::default() };
        let was_ours = self.dragging.take().is_some();
        let here = std::mem::take(&mut self.dropped_here);
        // Se soltó fuera de la ventana (o se canceló): la captura sigue puesta. Fuera de
        // cualquier hoja, para que el próximo `Enter` del puntero arme el hover de cero.
        let mut r = if matches!(surface, SurfaceId::Window(_)) {
            self.release(surface, Point::new(-1.0, -1.0), ui, hx)
        } else {
            self.held = false;
            Response::default()
        };
        // Lo movió otra app: lo que había aquí ya no está.
        if was_ours && !here && *action == Some(DndAction::Move) {
            r.actions.extend(self.refresh(hx));
        }
        r
    }

    fn request(&mut self, req: PlatformRequest, _ui: &mut Ui, hx: &mut Hx) -> Option<PlatformRequest> {
        match req {
            PlatformRequest::StartDrag { paths, icon } => {
                self.dragging = Some(paths.clone());
                self.dropped_here = false;
                self.held = true;
                hx.plat.start_drag(hx.window, paths, icon);
                None
            }
            PlatformRequest::DndFeedback { accept, action } => {
                hx.plat.dnd_feedback(accept, action);
                None
            }
            other => Some(other),
        }
    }

    fn window_closed(&mut self, window: WindowId) {
        self.frames.retain(|(w, _), _| *w != window);
        self.over = None;
        self.mark.borrow_mut().pane = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, Msg, Services};
    use crate::plat::Call;
    use crate::shot::{headless, settle};
    use nido_core::command::JobSpec;
    use nido_core::location::Location;
    use nido_core::state::Modal;
    use nido_ui::dnd::URI_LIST;
    use std::path::Path;
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Dir {
            let p = std::env::temp_dir().join(format!("nido-w34-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(p.join("alfa/hijo")).unwrap();
            std::fs::create_dir_all(p.join("beta")).unwrap();
            std::fs::write(p.join("gamma.txt"), "g").unwrap();
            std::fs::write(p.join("delta.md"), "d").unwrap();
            Dir(p)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn abrir(dir: &Path) -> (App, Receiver<Msg>, WindowId) {
        let (mut app, rx) = headless(Services::ListOnly, None, 1.0);
        app.record_routed(true);
        let w = app.open(vec![Location::Local(dir.to_path_buf())], None);
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        (app, rx, w)
    }

    fn sup(w: WindowId) -> SurfaceId {
        SurfaceId::Window(w)
    }

    fn uri_mimes() -> Vec<String> {
        vec![dnd::URI_LIST.into(), "text/plain".into()]
    }

    /// La zona de la vista del primer panel.
    fn vista(app: &mut App, w: WindowId) -> Rect {
        let ui = app.ui_mut(w).unwrap();
        let id = ui.slot(Slot::View(PaneSlot::First));
        ui.tree().bounds(id).expect("la vista tiene lugar")
    }

    /// Mueve el arrastre (en cuadrícula, la vista por defecto) hasta que el destino sea `dest`.
    fn buscar(app: &mut App, w: WindowId, dest: &Path) -> Point {
        let b = vista(app, w);
        let mut y = b.y + 4.0;
        while y < b.y + b.h.min(300.0) {
            let mut x = b.x + 10.0;
            while x < b.x + b.w.min(500.0) {
                let p = Point::new(x, y);
                app.input(sup(w), UiEvent::DndMotion { pos: p, mods: Mods::NONE });
                if app.mods.dnd.target().is_some_and(|t| t.dest == dest) {
                    return p;
                }
                x += 12.0;
            }
            y += 12.0;
        }
        panic!("no hay un destino {dest:?} en la vista {b:?}");
    }

    fn feedback(app: &App) -> Option<(Option<String>, DndAction)> {
        app.plat.calls().iter().rev().find_map(|c| match c {
            Call::DndFeedback(a, b) => Some((a.clone(), *b)),
            _ => None,
        })
    }

    fn jobs(app: &mut App) -> Vec<(JobSpec, Option<WindowId>)> {
        std::mem::take(&mut app.routed)
            .into_iter()
            .filter_map(|c| match c {
                Command::Job { spec, origin, .. } => Some((spec, origin)),
                _ => None,
            })
            .collect()
    }

    fn arrastrar_desde_nido(app: &mut App, w: WindowId, paths: Vec<PathBuf>) {
        let r = Response { platform: vec![PlatformRequest::StartDrag { paths, icon: None }], ..Response::default() };
        app.respond(w, sup(w), r);
    }

    fn soltar(app: &mut App, w: WindowId, pos: Point, paths: Vec<PathBuf>, action: DndAction) {
        app.input(sup(w), UiEvent::DndDrop { pos, paths, uris: vec![], data: None, action });
        app.flush();
    }

    fn vacio(app: &mut App, w: WindowId) -> Point {
        let b = vista(app, w);
        Point::new(b.x + b.w - 30.0, b.y + b.h - 30.0)
    }

    #[test]
    fn el_destino_es_la_carpeta_bajo_el_puntero_o_el_panel() {
        let d = Dir::new("destino");
        let (mut app, _rx, w) = abrir(&d.0);
        app.input(sup(w), UiEvent::DndEnter { pos: Point::new(300.0, 300.0), mimes: uri_mimes() });
        // Sobre cada carpeta del listado, esa carpeta.
        for sub in ["alfa", "beta"] {
            buscar(&mut app, w, &d.0.join(sub));
            let t = app.mods.dnd.target().unwrap();
            assert_eq!(t.kind, dnd::TargetKind::Folder);
        }
        // Y en el vacío del panel, la carpeta del panel.
        let p = vacio(&mut app, w);
        app.input(sup(w), UiEvent::DndMotion { pos: p, mods: Mods::NONE });
        let t = app.mods.dnd.target().unwrap();
        assert_eq!((t.kind, t.dest.as_path()), (dnd::TargetKind::Pane, d.0.as_path()));
        assert_eq!(feedback(&app).map(|f| f.0), Some(Some(URI_LIST.to_string())));
        // Un origen que solo ofrece HTML no se acepta.
        app.input(sup(w), UiEvent::DndLeave);
        assert!(app.mods.dnd.target().is_none());
        app.input(sup(w), UiEvent::DndEnter { pos: p, mimes: vec!["text/html".into()] });
        assert_eq!(feedback(&app).map(|f| f.0), Some(None));
    }

    #[test]
    fn arrastre_propio_a_otra_carpeta_mueve_copia_o_enlaza() {
        let d = Dir::new("propio");
        let (mut app, _rx, w) = abrir(&d.0);
        let gamma = d.0.join("gamma.txt");
        arrastrar_desde_nido(&mut app, w, vec![gamma.clone()]);
        assert!(app.plat.calls().contains(&Call::StartDrag(vec![gamma.clone()])));
        assert_eq!(app.mods.dnd.dragging(), Some(&[gamma.clone()][..]));
        app.input(sup(w), UiEvent::DndEnter { pos: Point::new(300.0, 300.0), mimes: uri_mimes() });
        let p = buscar(&mut app, w, &d.0.join("beta"));
        // Mismo disco: mover por defecto.
        assert_eq!(feedback(&app), Some((Some(URI_LIST.into()), DndAction::Move)));
        // Los modificadores cambian la acción.
        for (mods, esperada) in
            [(Mods::CTRL, DndAction::Copy), (Mods::CTRL | Mods::SHIFT, DndAction::Link), (Mods::SHIFT, DndAction::Move)]
        {
            app.input(sup(w), UiEvent::DndMotion { pos: p, mods });
            assert_eq!(feedback(&app).unwrap().1, esperada, "{mods:?}");
        }
        app.routed.clear();
        soltar(&mut app, w, p, vec![gamma.clone()], DndAction::Move);
        let j = jobs(&mut app);
        assert_eq!(j.len(), 1, "{j:?}");
        assert_eq!(j[0].0, JobSpec::Move { sources: vec![gamma.clone()], dest: d.0.join("beta") });
        assert_eq!(j[0].1, Some(w));
        // Nada se tocó en el disco: mover es trabajo de nido-ops, y aquí no corrió.
        assert!(gamma.exists());
        // Copiar y enlazar salen como pidió el compositor.
        for (acc, esperado) in [(DndAction::Copy, "copy"), (DndAction::Link, "link")] {
            app.input(sup(w), UiEvent::DndEnter { pos: p, mimes: uri_mimes() });
            let p = buscar(&mut app, w, &d.0.join("beta"));
            soltar(&mut app, w, p, vec![gamma.clone()], acc);
            let j = jobs(&mut app);
            let ok = match (&j[..], esperado) {
                ([(JobSpec::Copy { dest, .. }, _)], "copy") | ([(JobSpec::Link { dest, .. }, _)], "link") => {
                    dest == &d.0.join("beta")
                }
                _ => false,
            };
            assert!(ok, "{esperado}: {j:?}");
        }
    }

    #[test]
    fn no_se_suelta_una_carpeta_sobre_si_misma_ni_dentro_de_si_misma() {
        let d = Dir::new("rechazo");
        let (mut app, rx, w) = abrir(&d.0);
        let alfa = d.0.join("alfa");
        // Se ubica la carpeta alfa antes de empezar a arrastrarla.
        app.input(sup(w), UiEvent::DndEnter { pos: Point::new(300.0, 300.0), mimes: uri_mimes() });
        let p = buscar(&mut app, w, &alfa);
        app.input(sup(w), UiEvent::DndLeave);
        arrastrar_desde_nido(&mut app, w, vec![alfa.clone()]);
        app.input(sup(w), UiEvent::DndEnter { pos: p, mimes: uri_mimes() });
        // Sobre sí misma: no hay destino y no se acepta.
        assert!(app.mods.dnd.target().is_none());
        assert_eq!(feedback(&app).map(|f| f.0), Some(None));
        // Sobre beta sí se acepta.
        buscar(&mut app, w, &d.0.join("beta"));
        assert!(feedback(&app).is_some_and(|f| f.0.is_some()));
        app.input(sup(w), UiEvent::DndMotion { pos: p, mods: Mods::NONE });
        app.routed.clear();
        soltar(&mut app, w, p, vec![alfa.clone()], DndAction::Copy);
        assert!(jobs(&mut app).is_empty(), "no se hace nada al soltar una carpeta sobre sí misma");
        // Dentro de sí misma: el panel pasa a mirar una subcarpeta de alfa.
        app.dispatch(w, ActionId::new("nav.go"), ActionArgs::new().set_path("path", &alfa.join("hijo")));
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        arrastrar_desde_nido(&mut app, w, vec![alfa.clone()]);
        let p = vacio(&mut app, w);
        app.input(sup(w), UiEvent::DndEnter { pos: p, mimes: uri_mimes() });
        assert!(app.mods.dnd.target().is_none());
        assert_eq!(feedback(&app).map(|f| f.0), Some(None));
        app.routed.clear();
        soltar(&mut app, w, p, vec![alfa.clone()], DndAction::Move);
        assert!(jobs(&mut app).is_empty());
        assert!(alfa.join("hijo").is_dir());
    }

    #[test]
    fn soltar_en_la_misma_carpeta_no_hace_nada_salvo_con_ctrl() {
        let d = Dir::new("misma");
        let (mut app, _rx, w) = abrir(&d.0);
        let gamma = d.0.join("gamma.txt");
        arrastrar_desde_nido(&mut app, w, vec![gamma.clone()]);
        let p = vacio(&mut app, w);
        app.input(sup(w), UiEvent::DndEnter { pos: p, mimes: uri_mimes() });
        assert_eq!(feedback(&app).map(|f| f.0), Some(None));
        app.routed.clear();
        soltar(&mut app, w, p, vec![gamma.clone()], DndAction::Move);
        assert!(jobs(&mut app).is_empty());
        app.input(sup(w), UiEvent::DndEnter { pos: p, mimes: uri_mimes() });
        app.input(sup(w), UiEvent::DndMotion { pos: p, mods: Mods::CTRL });
        assert_eq!(feedback(&app), Some((Some(URI_LIST.into()), DndAction::Copy)));
    }

    #[test]
    fn desde_otra_app_archivos_urls_e_imagenes() {
        let d = Dir::new("externo");
        let (mut app, _rx, w) = abrir(&d.0);
        let p = vacio(&mut app, w);
        // Archivos de otro lugar: otro disco por defecto, copiar.
        app.input(sup(w), UiEvent::DndEnter { pos: p, mimes: uri_mimes() });
        assert_eq!(feedback(&app), Some((Some(URI_LIST.into()), DndAction::Copy)));
        let otro = PathBuf::from("/otro/lugar/f.txt");
        app.routed.clear();
        soltar(&mut app, w, p, vec![otro.clone()], DndAction::Copy);
        assert_eq!(jobs(&mut app)[0].0, JobSpec::Copy { sources: vec![otro], dest: d.0.clone() });
        // Una URL desde el navegador: se descarga.
        app.input(sup(w), UiEvent::DndEnter { pos: p, mimes: uri_mimes() });
        app.input(
            sup(w),
            UiEvent::DndDrop {
                pos: p,
                paths: vec![],
                uris: vec!["https://ej.com/a.zip".into()],
                data: None,
                action: DndAction::Copy,
            },
        );
        app.flush();
        assert_eq!(jobs(&mut app)[0].0, JobSpec::Download { url: "https://ej.com/a.zip".into(), dest: d.0.clone() });
        // Una imagen suelta: se escribe.
        let bytes: std::sync::Arc<[u8]> = std::sync::Arc::from(&b"\x89PNG\r\n"[..]);
        app.input(sup(w), UiEvent::DndEnter { pos: p, mimes: vec!["image/png".into()] });
        assert_eq!(feedback(&app).map(|f| f.0), Some(Some("image/png".to_string())));
        app.input(
            sup(w),
            UiEvent::DndDrop {
                pos: p,
                paths: vec![],
                uris: vec![],
                data: Some(("image/png".into(), bytes.clone())),
                action: DndAction::Copy,
            },
        );
        app.flush();
        assert_eq!(
            jobs(&mut app)[0].0,
            JobSpec::WriteData { bytes, name: "Imagen soltada.png".into(), dest: d.0.clone() }
        );
    }

    #[test]
    fn preguntar_abre_drop_ask() {
        let d = Dir::new("ask");
        let (mut app, _rx, w) = abrir(&d.0);
        app.state.config.general.drag_same_fs = nido_core::config::DragDefault::Ask;
        let gamma = d.0.join("gamma.txt");
        arrastrar_desde_nido(&mut app, w, vec![gamma.clone()]);
        app.input(sup(w), UiEvent::DndEnter { pos: Point::new(300.0, 300.0), mimes: uri_mimes() });
        let p = buscar(&mut app, w, &d.0.join("beta"));
        assert_eq!(feedback(&app).unwrap().1, DndAction::Ask);
        app.routed.clear();
        soltar(&mut app, w, p, vec![gamma.clone()], DndAction::Ask);
        assert!(jobs(&mut app).is_empty(), "preguntar no lanza nada todavía");
        let m = app.state.window(w).unwrap().modals.last().cloned();
        match m {
            Some(Modal::DropAsk { dest, paths, .. }) => {
                assert_eq!((dest, paths), (d.0.join("beta"), vec![gamma]));
            }
            otro => panic!("se esperaba DropAsk: {otro:?}"),
        }
    }

    #[test]
    fn si_otra_app_movio_se_refresca_y_si_se_cancela_no() {
        let d = Dir::new("fin");
        let (mut app, rx, w) = abrir(&d.0);
        let gamma = d.0.join("gamma.txt");
        let listados = |app: &mut App| {
            std::mem::take(&mut app.routed).iter().filter(|c| matches!(c, Command::List { .. })).count()
        };
        // Cancelado: no hay nada que refrescar.
        arrastrar_desde_nido(&mut app, w, vec![gamma.clone()]);
        app.routed.clear();
        app.input(sup(w), UiEvent::DragFinished { action: None });
        app.flush();
        assert_eq!(listados(&mut app), 0);
        assert!(app.mods.dnd.dragging().is_none());
        // Copiado por otra app: tampoco.
        arrastrar_desde_nido(&mut app, w, vec![gamma.clone()]);
        app.routed.clear();
        app.input(sup(w), UiEvent::DragFinished { action: Some(DndAction::Copy) });
        app.flush();
        assert_eq!(listados(&mut app), 0);
        // Movido por otra app: se vuelve a listar.
        arrastrar_desde_nido(&mut app, w, vec![gamma.clone()]);
        app.routed.clear();
        app.input(sup(w), UiEvent::DragFinished { action: Some(DndAction::Move) });
        app.flush();
        assert!(listados(&mut app) >= 1, "se refresca el panel");
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        // Un mover hecho dentro de nido (ya lo hizo ops.drop) no refresca por su cuenta.
        arrastrar_desde_nido(&mut app, w, vec![gamma.clone()]);
        app.input(sup(w), UiEvent::DndEnter { pos: Point::new(300.0, 300.0), mimes: uri_mimes() });
        let p = buscar(&mut app, w, &d.0.join("beta"));
        soltar(&mut app, w, p, vec![gamma.clone()], DndAction::Move);
        app.routed.clear();
        app.input(sup(w), UiEvent::DragFinished { action: Some(DndAction::Move) });
        app.flush();
        assert_eq!(listados(&mut app), 0);
    }

    #[test]
    fn con_el_servicio_real_mover_a_una_carpeta_y_no_perder_nada() {
        // De punta a punta con `nido-ops` de verdad, pero solo `nido-ops`: `Services::All`
        // también levantaría dispositivos (D-Bus de sesión y de sistema), papelera y miniaturas
        // reales. Los trabajos que enruta la app se le pasan a mano.
        use nido_core::event::EventSink;
        use nido_core::service::Service;
        let d = Dir::new("real");
        let (mut app, rx, w) = abrir(&d.0);
        let mut ops = nido_ops::OpsService::new();
        let sink = EventSink::new(|_| {});
        let mut correr = |app: &mut App| {
            let mut n = 0;
            for c in std::mem::take(&mut app.routed) {
                if matches!(c, Command::Job { .. }) && ops.handles(&c) {
                    ops.handle(c, &sink);
                    n += 1;
                }
            }
            n
        };
        let gamma = d.0.join("gamma.txt");
        arrastrar_desde_nido(&mut app, w, vec![gamma.clone()]);
        app.input(sup(w), UiEvent::DndEnter { pos: Point::new(300.0, 300.0), mimes: uri_mimes() });
        let p = buscar(&mut app, w, &d.0.join("beta"));
        app.routed.clear();
        soltar(&mut app, w, p, vec![gamma.clone()], DndAction::Move);
        assert_eq!(correr(&mut app), 1);
        let t0 = std::time::Instant::now();
        while gamma.exists() && t0.elapsed() < Duration::from_secs(10) {
            let _ = rx.recv_timeout(Duration::from_millis(20));
        }
        assert!(!gamma.exists() && d.0.join("beta/gamma.txt").is_file(), "se movió");
        // Una carpeta sobre una subcarpeta suya: no llega ningún trabajo a nido-ops.
        let alfa = d.0.join("alfa");
        app.routed.clear();
        app.dispatch(
            w,
            ActionId::new("ops.drop"),
            ActionArgs::new()
                .set_paths("paths", std::slice::from_ref(&alfa))
                .set_path("dest", &alfa.join("hijo"))
                .set_path("path", &alfa.join("hijo"))
                .with("action", "move"),
        );
        app.flush();
        assert_eq!(correr(&mut app), 0, "no se manda nada");
        assert!(alfa.join("hijo").is_dir(), "la carpeta sigue entera");
        ops.shutdown();
        app.shutdown();
    }

    /// Busca, dentro de la vista de `slot`, un punto cuyo destino sea `dest`.
    fn buscar_en(app: &mut App, w: WindowId, slot: PaneSlot, dest: &Path) -> Point {
        let b = {
            let ui = app.ui_mut(w).unwrap();
            let id = ui.slot(Slot::View(slot));
            ui.tree().bounds(id).expect("la vista tiene lugar")
        };
        let mut y = b.y + 4.0;
        while y < b.y + b.h.min(300.0) {
            let mut x = b.x + 10.0;
            while x < b.x + b.w {
                let p = Point::new(x, y);
                app.input(sup(w), UiEvent::DndMotion { pos: p, mods: Mods::NONE });
                if app.mods.dnd.target().is_some_and(|t| t.dest == dest && t.kind == dnd::TargetKind::Folder) {
                    return p;
                }
                x += 12.0;
            }
            y += 12.0;
        }
        panic!("no hay un destino {dest:?} en la vista {b:?}");
    }

    /// Suma de los píxeles de un cuadrado de 16 px alrededor de `p`.
    fn mancha(app: &mut App, w: WindowId, p: Point) -> u64 {
        app.flush();
        app.render();
        let c = app.canvas(sup(w)).unwrap();
        let ancho = c.size().w as usize;
        let px = c.pixels();
        let mut s = 0u64;
        for y in (p.y as usize).saturating_sub(8)..(p.y as usize + 8) {
            for x in (p.x as usize).saturating_sub(8)..(p.x as usize + 8) {
                let i = (y * ancho + x) * 4;
                s += px[i..i + 3].iter().map(|v| *v as u64).sum::<u64>();
            }
        }
        s
    }

    #[test]
    fn arrastre_real_de_un_panel_al_otro_resalta_la_carpeta_destino() {
        let d = Dir::new("dospaneles");
        let (mut app, rx, w) = abrir(&d.0);
        app.dispatch(w, ActionId::new("pane.toggle_split"), ActionArgs::new());
        settle(&mut app, &rx, Duration::from_millis(60), Duration::from_secs(10));
        let alfa = d.0.join("alfa");
        app.input(sup(w), UiEvent::DndEnter { pos: Point::new(1.0, 1.0), mimes: uri_mimes() });
        let pa = buscar_en(&mut app, w, PaneSlot::First, &alfa);
        let pb = buscar_en(&mut app, w, PaneSlot::Second, &d.0.join("beta"));
        app.input(sup(w), UiEvent::DndLeave);
        let quieto = mancha(&mut app, w, pb);
        // Un arrastre de verdad: apretar sobre alfa y mover más allá del umbral.
        let ptr = |kind, pos| UiEvent::Pointer { kind, pos, mods: Mods::NONE, time_ms: 1000 };
        app.input(sup(w), ptr(PointerKind::Enter, pa));
        app.input(sup(w), ptr(PointerKind::Down(Button::Left), pa));
        app.input(sup(w), ptr(PointerKind::Move, Point::new(pa.x + 40.0, pa.y + 40.0)));
        app.flush();
        assert_eq!(app.mods.dnd.dragging(), Some(&[alfa.clone()][..]), "empezó el arrastre");
        // El compositor le quita el puntero a la ventana y manda el arrastre.
        app.input(sup(w), ptr(PointerKind::Leave, pa));
        app.input(sup(w), UiEvent::DndEnter { pos: pb, mimes: uri_mimes() });
        assert_eq!(app.mods.dnd.target().map(|t| t.dest.clone()), Some(d.0.join("beta")));
        let encima = mancha(&mut app, w, pb);
        assert_ne!(quieto, encima, "la carpeta del otro panel se resalta bajo el puntero");
        // Y se suelta en esa carpeta, no en la del panel.
        app.routed.clear();
        soltar(&mut app, w, pb, vec![alfa.clone()], DndAction::Move);
        let j = jobs(&mut app);
        assert_eq!(j.len(), 1, "{j:?}");
        assert_eq!(j[0].0, JobSpec::Move { sources: vec![alfa.clone()], dest: d.0.join("beta") });
        // Al terminar, el puntero vuelve a mandar el hover a donde esté.
        app.input(sup(w), UiEvent::DragFinished { action: Some(DndAction::Move) });
        app.input(sup(w), ptr(PointerKind::Enter, pb));
        app.input(sup(w), ptr(PointerKind::Move, pb));
        assert_ne!(quieto, mancha(&mut app, w, pb), "después del arrastre el hover sigue andando");
    }

    fn guardar(app: &mut App, w: WindowId, nombre: &str) {
        app.flush();
        app.render();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/shots/ola-3");
        let _ = std::fs::create_dir_all(&dir);
        let c = app.canvas(sup(w)).expect("hay lienzo");
        c.save_png(&dir.join(nombre)).expect("guardar la captura");
    }

    #[test]
    fn capturas_del_resalte() {
        let d = Dir::new("capturas");
        let (mut app, _rx, w) = abrir(&d.0);
        guardar(&mut app, w, "W3-4-0-reposo.png");
        // Sobre una carpeta: su fila se resalta.
        app.input(sup(w), UiEvent::DndEnter { pos: Point::new(300.0, 300.0), mimes: uri_mimes() });
        buscar(&mut app, w, &d.0.join("beta"));
        guardar(&mut app, w, "W3-4-1-sobre-carpeta.png");
        // En el vacío del panel: marco de acento.
        let p = vacio(&mut app, w);
        app.input(sup(w), UiEvent::DndMotion { pos: p, mods: Mods::NONE });
        assert_eq!(app.mods.dnd.target().unwrap().kind, dnd::TargetKind::Pane);
        guardar(&mut app, w, "W3-4-2-sobre-el-panel.png");
        // Al salir, todo se apaga.
        app.input(sup(w), UiEvent::DndLeave);
        guardar(&mut app, w, "W3-4-3-despues.png");
    }
}
