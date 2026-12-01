//! La lógica de arrastrar y soltar, sin E/S ni Wayland (W3-4).
//!
//! Todo aquí son funciones puras sobre el [`State`]: el binario (`nido::dnd`) las llama con lo que
//! trae el evento y ejecuta el resultado.
//!
//! - [`target_at`]: qué destino hay bajo el puntero (una carpeta del listado, el panel mismo, un
//!   lugar o dispositivo de la barra lateral, una pestaña) según el hit-test de la `Ui`.
//! - [`decide`]: mover, copiar o enlazar según los modificadores, el disco y la configuración
//!   (`general.drag_same_fs` / `drag_other_fs`). `ctrl+shift` enlaza, `shift` mueve, `ctrl` copia.
//! - [`feedback`]: lo que se le contesta al origen mientras el puntero se mueve.
//! - [`plan_drop`]: qué hacer al soltar: acciones (`ops.drop`) y trabajos (`JobSpec::Download`
//!   para URLs, `JobSpec::WriteData` para una imagen suelta).
//!
//! **Nunca se pierden datos.** Soltar algo sobre sí mismo o dentro de sí mismo se rechaza aquí
//! (guarda léxica, sin tocar el disco) y otra vez en `ops.drop`; un mover que falla lo resuelve
//! `nido-ops` (copia, verifica y recién entonces borra el origen).

use nido_core::action::{ActionArgs, ActionId};
use nido_core::command::JobSpec;
use nido_core::config::DragDefault;
use nido_core::config::General;
use nido_core::i18n::tr;
use nido_core::ids::{EntryId, PaneId, WindowId};
use nido_core::input::{DndAction, HitTarget, Mods};
use nido_core::location::Location;
use nido_core::state::State;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const URI_LIST: &str = "text/uri-list";
pub const GNOME_COPIED: &str = "x-special/gnome-copied-files";

/// Qué tipo de cosa hay bajo el puntero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetKind {
    /// El espacio vacío (o un archivo) de un panel: se suelta en la carpeta del panel.
    Pane,
    /// Una carpeta del listado.
    Folder,
    /// Un lugar de la barra lateral.
    Place,
    /// Un dispositivo montado de la barra lateral.
    Device,
    /// Una pestaña (suelta en la carpeta de su panel con foco).
    Tab,
}

impl TargetKind {
    /// Si el widget bajo el puntero debe mostrar su resalte de "hover" (una fila, un lugar…).
    /// El panel entero se resalta con un marco, no con la fila.
    pub fn highlights_row(self) -> bool {
        !matches!(self, TargetKind::Pane)
    }
}

/// El destino resuelto.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub kind: TargetKind,
    /// La carpeta donde se soltaría.
    pub dest: PathBuf,
    /// El panel, si el destino está en uno (o es el panel con foco para lugares y pestañas).
    pub pane: Option<PaneId>,
    /// La entrada, si el destino es una carpeta del listado.
    pub entry: Option<EntryId>,
}

/// Por qué no se suelta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    /// Soltar algo sobre sí mismo o dentro de sí mismo.
    Itself,
    /// Todo viene ya de esa carpeta: mover ahí no hace nada.
    AlreadyThere,
    /// No hay nada que soltar (ni archivos, ni URLs, ni datos).
    Empty,
}

/// `~` y `~/…` según `home`. `trash:` y rutas vacías no son carpetas: `None`.
pub fn expand_place(path: &str, home: Option<&Path>) -> Option<PathBuf> {
    let p = path.trim();
    if p.is_empty() || p.starts_with("trash:") {
        return None;
    }
    if p == "~" {
        return home.map(Path::to_path_buf);
    }
    if let Some(rest) = p.strip_prefix("~/") {
        return home.map(|h| h.join(rest));
    }
    p.starts_with('/').then(|| PathBuf::from(p))
}

/// `dest` es `src` o está dentro de `src` (comparación por componentes, sin E/S).
pub fn is_inside(dest: &Path, src: &Path) -> bool {
    dest.starts_with(src)
}

/// Si alguna de las `sources` contiene a `dest`.
pub fn drops_into_itself(sources: &[PathBuf], dest: &Path) -> bool {
    sources.iter().any(|s| is_inside(dest, s))
}

/// Si todas las `sources` ya están directamente dentro de `dest`.
pub fn all_in(sources: &[PathBuf], dest: &Path) -> bool {
    !sources.is_empty() && sources.iter().all(|s| s.parent() == Some(dest))
}

fn mount_of<'a>(st: &'a State, p: &Path) -> Option<&'a Path> {
    st.devices
        .iter()
        .filter_map(|d| d.mount.as_deref())
        .filter(|m| p.starts_with(m))
        .max_by_key(|m| m.as_os_str().len())
}

/// Si `a` y `b` están en el mismo disco, según los puntos de montaje que conoce el estado.
/// Sin E/S (un `stat` sobre un montaje de red colgado congelaría la UI), igual que `ops.drop`.
pub fn same_fs(st: &State, a: &Path, b: &Path) -> bool {
    mount_of(st, a) == mount_of(st, b)
}

/// Mover, copiar o enlazar. `mods`: `ctrl+shift` enlaza, `shift` mueve, `ctrl` copia; sin
/// modificadores manda la configuración según el disco. Sin `sources` (un arrastre de otra app,
/// donde todavía no se sabe qué viene) se trata como otro disco.
pub fn decide(general: &General, st: &State, sources: &[PathBuf], dest: &Path, mods: Mods) -> DndAction {
    let ctrl = mods.contains(Mods::CTRL);
    let shift = mods.contains(Mods::SHIFT);
    match (ctrl, shift) {
        (true, true) => return DndAction::Link,
        (false, true) => return DndAction::Move,
        (true, false) => return DndAction::Copy,
        _ => {}
    }
    let same = !sources.is_empty() && sources.iter().all(|s| same_fs(st, s, dest));
    let pref = if same { general.drag_same_fs } else { general.drag_other_fs };
    match pref {
        DragDefault::Move => DndAction::Move,
        DragDefault::Copy => DndAction::Copy,
        DragDefault::Ask => DndAction::Ask,
    }
}

/// El MIME que se acepta de lo que ofrece el origen (el mismo orden con que `nido-wl` lo lee al
/// soltar): lista de URIs, la de Nautilus, la primera imagen.
pub fn accept_mime(mimes: &[String]) -> Option<String> {
    for want in [URI_LIST, GNOME_COPIED] {
        if mimes.iter().any(|m| m == want) {
            return Some(want.to_string());
        }
    }
    mimes.iter().find(|m| m.starts_with("image/")).cloned()
}

/// El destino bajo el puntero. `zone`, `pane` y `args` salen del hit-test de la `Ui`
/// (`Ui::hit`): `args.entry` en un listado, `place` / `device` en la barra lateral, `tab` en la
/// barra de pestañas. `sources` son los archivos que se arrastran si se saben (un arrastre
/// propio); una carpeta que es parte de ellos nunca es destino. `None` = aquí no se puede soltar
/// (encabezado de columnas, papelera, dispositivo sin montar, lugar que no es carpeta, carpeta
/// sin permiso de escritura según su `mode`).
pub fn target_at(
    st: &State,
    window: WindowId,
    zone: Option<HitTarget>,
    pane: Option<PaneId>,
    args: &ActionArgs,
    sources: &[PathBuf],
    home: Option<&Path>,
) -> Option<Target> {
    let win = st.window(window)?;
    let t = match zone {
        Some(HitTarget::Header) | Some(HitTarget::PathBar) => return None,
        Some(HitTarget::Sidebar) => {
            if let Some(d) = args.device() {
                let dev = st.devices.iter().find(|x| x.id == d)?;
                Target { kind: TargetKind::Device, dest: dev.mount.clone()?, pane: Some(win.pane().id), entry: None }
            } else {
                let i = usize::try_from(args.int("place")?).ok()?;
                let place = st.config.places.get(i)?;
                let dest = expand_place(&place.path, home)?;
                Target { kind: TargetKind::Place, dest, pane: Some(win.pane().id), entry: None }
            }
        }
        Some(HitTarget::Tab) => {
            let id = args.tab()?;
            let tab = win.tabs.iter().find(|t| t.id == id)?;
            let dest = tab.panes.focused().location.path().map(Path::to_path_buf)?;
            if matches!(tab.panes.focused().location, Location::Search { .. }) {
                return None;
            }
            Target { kind: TargetKind::Tab, dest, pane: Some(tab.panes.focused().id), entry: None }
        }
        _ => {
            let p = st.pane(pane?)?;
            let Location::Local(cwd) = &p.location else { return None };
            let folder = args.entry("entry").and_then(|id| p.entry(id)).filter(|e| e.is_dir_like());
            match folder {
                Some(e) => {
                    // Una carpeta que se está arrastrando no es destino (ni se ofrece soltar
                    // sobre sí misma ni sobre otra de las seleccionadas arrastradas).
                    if sources.iter().any(|s| s == &e.path) {
                        return None;
                    }
                    // Sin bit de escritura de nadie: no se acepta. `mode == 0` = no se sabe.
                    if e.mode != 0 && e.mode & 0o222 == 0 {
                        return None;
                    }
                    Target { kind: TargetKind::Folder, dest: e.path.clone(), pane: Some(p.id), entry: Some(e.id) }
                }
                None => Target { kind: TargetKind::Pane, dest: cwd.clone(), pane: Some(p.id), entry: None },
            }
        }
    };
    (!drops_into_itself(sources, &t.dest)).then_some(t)
}

/// Lo que se contesta al origen mientras el puntero se mueve.
#[derive(Clone, Debug, PartialEq)]
pub struct Feedback {
    pub target: Option<Target>,
    /// `None` = aquí no se puede soltar.
    pub accept: Option<String>,
    pub action: DndAction,
}

/// El destino y la respuesta para el origen. `mimes` es lo que ofrece el origen. Si todo lo
/// arrastrado ya está en la carpeta destino no se acepta (salvo con ctrl, que duplica): así un
/// arrastre accidental dentro del mismo panel no hace nada.
#[allow(clippy::too_many_arguments)]
pub fn feedback(
    st: &State,
    window: WindowId,
    zone: Option<HitTarget>,
    pane: Option<PaneId>,
    args: &ActionArgs,
    sources: &[PathBuf],
    mods: Mods,
    mimes: &[String],
    home: Option<&Path>,
) -> Feedback {
    let target = target_at(st, window, zone, pane, args, sources, home);
    let accept = accept_mime(mimes);
    let Some(t) = target.as_ref().filter(|_| accept.is_some()) else {
        return Feedback { target: None, accept: None, action: DndAction::Copy };
    };
    let action = decide(&st.config.general, st, sources, &t.dest, mods);
    if all_in(sources, &t.dest) && !mods.contains(Mods::CTRL) {
        return Feedback { target: None, accept: None, action };
    }
    Feedback { target, accept, action }
}

/// Qué hacer al soltar.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// Acciones para el `Registry` (`ops.drop`).
    pub actions: Vec<(ActionId, ActionArgs)>,
    /// Trabajos directos (descargas y datos sueltos).
    pub jobs: Vec<JobSpec>,
}

fn is_remote_url(u: &str) -> bool {
    u.starts_with("http://") || u.starts_with("https://") || u.starts_with("ftp://")
}

/// Un nombre de archivo para bytes sueltos según su MIME (`image/png` → `Imagen soltada.png`).
pub fn data_name(mime: &str) -> String {
    let sub = mime.split('/').nth(1).unwrap_or("bin");
    let sub = sub.split([';', '+']).next().unwrap_or("bin");
    let ext = match sub {
        "jpeg" => "jpg",
        "svg" => "svg",
        s if !s.is_empty() && s.len() <= 8 && s.chars().all(|c| c.is_ascii_alphanumeric()) => s,
        _ => "bin",
    };
    format!("{}.{ext}", tr("Dropped image"))
}

fn action_name(a: DndAction) -> &'static str {
    match a {
        DndAction::Copy => "copy",
        DndAction::Move => "move",
        DndAction::Link => "link",
        DndAction::Ask => "ask",
    }
}

/// El plan de un soltar. `paths`, `uris` y `data` son los del `UiEvent::DndDrop`; `action` la
/// que se negoció con el origen.
///
/// - Los archivos van por `ops.drop` con `paths`, `dest` y `action` (`ask` abre `Modal::DropAsk`).
/// - Las URLs remotas (`http`, `https`, `ftp`) se descargan con `JobSpec::Download`.
/// - Sin archivos ni URLs, `data` (una imagen) se guarda con `JobSpec::WriteData`.
///
/// Si algún archivo es el destino o lo contiene, no se hace nada (`Reject::Itself`).
pub fn plan_drop(
    target: &Target,
    paths: &[PathBuf],
    uris: &[String],
    data: Option<&(String, Arc<[u8]>)>,
    action: DndAction,
) -> Result<Plan, Reject> {
    if drops_into_itself(paths, &target.dest) {
        return Err(Reject::Itself);
    }
    let mut plan = Plan::default();
    let mut dedup: Vec<PathBuf> = vec![];
    for p in paths {
        if !dedup.contains(p) {
            dedup.push(p.clone());
        }
    }
    if !dedup.is_empty() {
        if action == DndAction::Move && all_in(&dedup, &target.dest) {
            return Err(Reject::AlreadyThere);
        }
        let mut a = ActionArgs::new()
            .set_paths("paths", &dedup)
            .set_path("dest", &target.dest)
            // `path` hace que `ops.drop` valga aunque el panel con foco no sea la carpeta destino
            // (una pestaña, un lugar de la barra lateral, la papelera).
            .set_path("path", &target.dest)
            .with("action", action_name(action));
        if let Some(p) = target.pane {
            a = a.with("pane", ActionArgs::id_value(p.0));
        }
        plan.actions.push((ActionId::new("ops.drop"), a));
    }
    let mut had_url = false;
    for u in uris.iter().filter(|u| is_remote_url(u)) {
        plan.jobs.push(JobSpec::Download { url: u.clone(), dest: target.dest.clone() });
        had_url = true;
    }
    if dedup.is_empty()
        && !had_url
        && let Some((mime, bytes)) = data
        && !bytes.is_empty()
    {
        plan.jobs.push(JobSpec::WriteData { bytes: bytes.clone(), name: data_name(mime), dest: target.dest.clone() });
    }
    if plan.actions.is_empty() && plan.jobs.is_empty() {
        return Err(Reject::Empty);
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nido_core::config::{Config, Layout};
    use nido_core::entry::{Entry, EntryKind};
    use nido_core::ids::{DeviceId, TabId};
    use nido_core::state::{Device, DeviceKind, ListStatus};

    fn entry(dir: &str, name: &str) -> Entry {
        let (name, is_dir) = match name.strip_suffix('/') {
            Some(n) => (n, true),
            None => (name, false),
        };
        Entry {
            id: EntryId::fresh(),
            name: name.into(),
            path: PathBuf::from(dir).join(name),
            kind: if is_dir { EntryKind::Dir } else { EntryKind::File },
            size: None,
            mtime: None,
            mode: if is_dir { 0o040755 } else { 0o100644 },
            hidden: false,
            mime: None,
            trash: None,
        }
    }

    fn estado() -> (State, WindowId) {
        let mut s = State::new(Location::local("/p"), Config::default(), Layout::default());
        let w = s.windows[0].id;
        let pane = s.windows[0].pane_mut();
        for n in ["a/", "b/", "ro/", "f.txt"] {
            pane.listing.upsert(entry("/p", n));
        }
        if let Some(e) = pane.listing.entries.iter().find(|e| e.name == "ro").map(|e| e.id) {
            let mut x = pane.listing.by_id(e).unwrap().clone();
            x.mode = 0o040555;
            pane.listing.upsert(x);
        }
        pane.listing.status = ListStatus::Ready;
        (s, w)
    }

    fn id(s: &State, w: WindowId, name: &str) -> EntryId {
        s.window(w).unwrap().pane().listing.entries.iter().find(|e| e.name == name).unwrap().id
    }

    fn pane(s: &State, w: WindowId) -> PaneId {
        s.window(w).unwrap().pane().id
    }

    fn entry_args(id: EntryId) -> ActionArgs {
        ActionArgs::new().with("entry", ActionArgs::id_value(id.0))
    }

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn destino_bajo_el_puntero() {
        let (s, w) = estado();
        let pn = pane(&s, w);
        // Una carpeta del listado.
        let t = target_at(&s, w, Some(HitTarget::Entry), Some(pn), &entry_args(id(&s, w, "a")), &[], None).unwrap();
        assert_eq!((t.kind, t.dest.as_path(), t.pane), (TargetKind::Folder, Path::new("/p/a"), Some(pn)));
        // Un archivo o el vacío: la carpeta del panel.
        let t = target_at(&s, w, Some(HitTarget::Entry), Some(pn), &entry_args(id(&s, w, "f.txt")), &[], None).unwrap();
        assert_eq!((t.kind, t.dest.as_path()), (TargetKind::Pane, Path::new("/p")));
        let t = target_at(&s, w, Some(HitTarget::Empty), Some(pn), &ActionArgs::new(), &[], None).unwrap();
        assert_eq!((t.kind, t.dest.as_path()), (TargetKind::Pane, Path::new("/p")));
        // Encabezado de columnas y barra de ruta: no se suelta.
        assert!(target_at(&s, w, Some(HitTarget::Header), Some(pn), &ActionArgs::new(), &[], None).is_none());
        // Carpeta sin permiso de escritura: no se acepta.
        assert!(target_at(&s, w, Some(HitTarget::Entry), Some(pn), &entry_args(id(&s, w, "ro")), &[], None).is_none());
        // Papelera: no se suelta.
        let mut t2 = s.clone();
        t2.windows[0].pane_mut().location = Location::Trash;
        assert!(target_at(&t2, w, Some(HitTarget::Empty), Some(pn), &ActionArgs::new(), &[], None).is_none());
    }

    #[test]
    fn destino_en_la_barra_lateral_y_las_pestanas() {
        let (mut s, w) = estado();
        s.config.places = vec![
            nido_core::config::Place { label: "Casa".into(), path: "~".into(), icon: None, hidden: false },
            nido_core::config::Place { label: "Docs".into(), path: "~/Docs".into(), icon: None, hidden: false },
            nido_core::config::Place { label: "Papelera".into(), path: "trash:".into(), icon: None, hidden: false },
        ];
        s.devices.push(Device {
            id: DeviceId(7),
            label: "usb".into(),
            kind: DeviceKind::Usb,
            mount: Some(p("/run/media/usb")),
            encrypted: false,
            locked: false,
            can_unmount: true,
            can_eject: true,
            size: None,
            free: None,
            icon: None,
            url: None,
        });
        s.devices.push(Device {
            id: DeviceId(8),
            label: "sin montar".into(),
            kind: DeviceKind::Disk,
            mount: None,
            encrypted: false,
            locked: false,
            can_unmount: false,
            can_eject: false,
            size: None,
            free: None,
            icon: None,
            url: None,
        });
        let home = Some(Path::new("/home/u"));
        let side = |a: ActionArgs| target_at(&s, w, Some(HitTarget::Sidebar), None, &a, &[], home);
        assert_eq!(side(ActionArgs::new().with("place", 0)).unwrap().dest, p("/home/u"));
        assert_eq!(side(ActionArgs::new().with("place", 1)).unwrap().dest, p("/home/u/Docs"));
        assert!(side(ActionArgs::new().with("place", 2)).is_none(), "la papelera no es destino");
        assert!(side(ActionArgs::new().with("place", 9)).is_none());
        let d = side(ActionArgs::new().with("device", ActionArgs::id_value(7))).unwrap();
        assert_eq!((d.kind, d.dest), (TargetKind::Device, p("/run/media/usb")));
        assert!(side(ActionArgs::new().with("device", ActionArgs::id_value(8))).is_none(), "sin montar");
        // Pestaña: la carpeta de su panel con foco.
        let tab: TabId = s.windows[0].tabs[0].id;
        let t = target_at(
            &s,
            w,
            Some(HitTarget::Tab),
            None,
            &ActionArgs::new().with("tab", ActionArgs::id_value(tab.0)),
            &[],
            home,
        )
        .unwrap();
        assert_eq!((t.kind, t.dest), (TargetKind::Tab, p("/p")));
        assert!(
            target_at(
                &s,
                w,
                Some(HitTarget::Tab),
                None,
                &ActionArgs::new().with("tab", ActionArgs::id_value(999)),
                &[],
                home
            )
            .is_none()
        );
    }

    #[test]
    fn lugares_sin_home_no_se_resuelven() {
        assert_eq!(expand_place("~/x", None), None);
        assert_eq!(expand_place("/srv", None), Some(p("/srv")));
        assert_eq!(expand_place("trash:", Some(Path::new("/h"))), None);
        assert_eq!(expand_place("", Some(Path::new("/h"))), None);
        assert_eq!(expand_place("relativa", Some(Path::new("/h"))), None);
    }

    #[test]
    fn nunca_dentro_de_si_mismo() {
        let (s, w) = estado();
        let pn = pane(&s, w);
        // Arrastrando la carpeta "a": ni ella ni nada dentro de ella es destino.
        let src = [p("/p/a")];
        assert!(target_at(&s, w, Some(HitTarget::Entry), Some(pn), &entry_args(id(&s, w, "a")), &src, None).is_none());
        let t = target_at(&s, w, Some(HitTarget::Entry), Some(pn), &entry_args(id(&s, w, "b")), &src, None);
        assert_eq!(t.unwrap().dest, p("/p/b"));
        let dentro = Target { kind: TargetKind::Pane, dest: p("/p/a/hijo"), pane: None, entry: None };
        assert_eq!(plan_drop(&dentro, &src, &[], None, DndAction::Copy), Err(Reject::Itself));
        let ella = Target { dest: p("/p/a"), ..dentro.clone() };
        assert_eq!(plan_drop(&ella, &src, &[], None, DndAction::Move), Err(Reject::Itself));
        // "/p/ab" no es hijo de "/p/a" (comparación por componentes, no por texto).
        let hermana = Target { dest: p("/p/ab"), ..dentro };
        assert!(plan_drop(&hermana, &src, &[], None, DndAction::Copy).is_ok());
        // Un panel que muestra una carpeta dentro de lo arrastrado tampoco es destino.
        let mut dentro_s = s.clone();
        dentro_s.windows[0].pane_mut().location = Location::local("/p/a/x");
        assert!(target_at(&dentro_s, w, Some(HitTarget::Empty), Some(pn), &ActionArgs::new(), &src, None).is_none());
    }

    #[test]
    fn mover_copiar_o_enlazar_segun_disco_y_modificadores() {
        let (mut s, _) = estado();
        s.devices.push(Device {
            id: DeviceId(1),
            label: "usb".into(),
            kind: DeviceKind::Usb,
            mount: Some(p("/run/media/usb")),
            encrypted: false,
            locked: false,
            can_unmount: true,
            can_eject: true,
            size: None,
            free: None,
            icon: None,
            url: None,
        });
        let g = s.config.general.clone();
        let aqui = [p("/p/f.txt")];
        let usb = p("/run/media/usb");
        // Sin modificadores: lo que dice la configuración (mismo disco: mover; otro: copiar).
        assert_eq!(decide(&g, &s, &aqui, Path::new("/p/a"), Mods::NONE), DndAction::Move);
        assert_eq!(decide(&g, &s, &aqui, &usb, Mods::NONE), DndAction::Copy);
        // Un arrastre de otra app (no se saben los archivos): como otro disco.
        assert_eq!(decide(&g, &s, &[], Path::new("/p/a"), Mods::NONE), DndAction::Copy);
        // Modificadores mandan sobre todo.
        assert_eq!(decide(&g, &s, &aqui, &usb, Mods::SHIFT), DndAction::Move);
        assert_eq!(decide(&g, &s, &aqui, Path::new("/p/a"), Mods::CTRL), DndAction::Copy);
        assert_eq!(decide(&g, &s, &aqui, Path::new("/p/a"), Mods::CTRL | Mods::SHIFT), DndAction::Link);
        // Mezcla de discos: basta uno de otro disco.
        let mezcla = [p("/p/f.txt"), p("/run/media/usb/g")];
        assert_eq!(decide(&g, &s, &mezcla, Path::new("/p/a"), Mods::NONE), DndAction::Copy);
        // La configuración cambia el resultado.
        let mut g2 = g.clone();
        g2.drag_same_fs = DragDefault::Ask;
        g2.drag_other_fs = DragDefault::Move;
        assert_eq!(decide(&g2, &s, &aqui, Path::new("/p/a"), Mods::NONE), DndAction::Ask);
        assert_eq!(decide(&g2, &s, &aqui, &usb, Mods::NONE), DndAction::Move);
    }

    #[test]
    fn la_respuesta_al_origen() {
        let (s, w) = estado();
        let pn = pane(&s, w);
        let uri = vec![URI_LIST.to_string(), "text/plain".to_string()];
        let fb = |args: ActionArgs, src: &[PathBuf], mods: Mods, mimes: &[String]| {
            feedback(&s, w, Some(HitTarget::Entry), Some(pn), &args, src, mods, mimes, None)
        };
        let f = fb(entry_args(id(&s, w, "a")), &[p("/q/x")], Mods::NONE, &uri);
        assert_eq!(f.accept.as_deref(), Some(URI_LIST));
        assert_eq!(f.target.unwrap().dest, p("/p/a"));
        // Un MIME que no sabemos leer: no se acepta.
        let f = fb(entry_args(id(&s, w, "a")), &[], Mods::NONE, &["text/html".to_string()]);
        assert_eq!((f.accept, f.target), (None, None));
        // Una imagen suelta se acepta.
        let f = fb(ActionArgs::new(), &[], Mods::NONE, &["image/png".to_string()]);
        assert_eq!(f.accept.as_deref(), Some("image/png"));
        // Carpeta de solo lectura: no.
        let f = fb(entry_args(id(&s, w, "ro")), &[], Mods::NONE, &uri);
        assert_eq!(f.accept, None);
        // Todo ya está en la carpeta: no se acepta, salvo con ctrl (duplicar).
        let f = fb(ActionArgs::new(), &[p("/p/f.txt")], Mods::NONE, &uri);
        assert_eq!(f.accept, None);
        let f = fb(ActionArgs::new(), &[p("/p/f.txt")], Mods::CTRL, &uri);
        assert_eq!((f.accept.is_some(), f.action), (true, DndAction::Copy));
    }

    #[test]
    fn soltar_archivos_va_por_ops_drop() {
        let t = Target { kind: TargetKind::Folder, dest: p("/p/a"), pane: Some(PaneId(3)), entry: None };
        let paths = [p("/q/x"), p("/q/y"), p("/q/x")];
        let plan = plan_drop(&t, &paths, &[], None, DndAction::Move).unwrap();
        assert!(plan.jobs.is_empty());
        let [(id, a)] = &plan.actions[..] else { panic!("{plan:?}") };
        assert_eq!(id.as_str(), "ops.drop");
        assert_eq!(a.paths("paths"), [p("/q/x"), p("/q/y")], "sin duplicados");
        assert_eq!((a.path("dest"), a.str("action"), a.pane()), (Some(p("/p/a")), Some("move"), Some(PaneId(3))));
        // Preguntar: la acción viaja como `ask` (ops.drop abre `Modal::DropAsk`).
        let plan = plan_drop(&t, &paths, &[], None, DndAction::Ask).unwrap();
        assert_eq!(plan.actions[0].1.str("action"), Some("ask"));
        // Mover a donde ya están no hace nada; copiar sí (duplica).
        let aqui = [p("/p/a/x")];
        assert_eq!(plan_drop(&t, &aqui, &[], None, DndAction::Move), Err(Reject::AlreadyThere));
        assert!(plan_drop(&t, &aqui, &[], None, DndAction::Copy).is_ok());
    }

    #[test]
    fn urls_se_descargan_y_los_datos_se_escriben() {
        let t = Target { kind: TargetKind::Pane, dest: p("/p"), pane: None, entry: None };
        let uris = vec!["https://ej.com/a.png".to_string(), "file:///x".to_string(), "ftp://h/b.zip".to_string()];
        let plan = plan_drop(&t, &[], &uris, None, DndAction::Copy).unwrap();
        assert!(plan.actions.is_empty());
        assert_eq!(
            plan.jobs,
            vec![
                JobSpec::Download { url: "https://ej.com/a.png".into(), dest: p("/p") },
                JobSpec::Download { url: "ftp://h/b.zip".into(), dest: p("/p") },
            ]
        );
        // Una imagen suelta.
        let bytes: Arc<[u8]> = Arc::from(&b"\x89PNG"[..]);
        let data = ("image/png".to_string(), bytes.clone());
        let plan = plan_drop(&t, &[], &[], Some(&data), DndAction::Copy).unwrap();
        assert_eq!(plan.jobs, vec![JobSpec::WriteData { bytes, name: "Dropped image.png".into(), dest: p("/p") }]);
        // Con archivos o URLs, los datos sobran.
        let plan = plan_drop(&t, &[p("/q/x")], &[], Some(&data), DndAction::Copy).unwrap();
        assert!(plan.jobs.is_empty() && plan.actions.len() == 1);
        // Nada que soltar.
        assert_eq!(plan_drop(&t, &[], &[], None, DndAction::Copy), Err(Reject::Empty));
        let vacio = ("image/png".to_string(), Arc::<[u8]>::from(&b""[..]));
        assert_eq!(plan_drop(&t, &[], &[], Some(&vacio), DndAction::Copy), Err(Reject::Empty));
        // Nombres según el MIME.
        assert_eq!(data_name("image/jpeg"), "Dropped image.jpg");
        assert_eq!(data_name("image/svg+xml"), "Dropped image.svg");
        assert_eq!(data_name("image/../../x"), "Dropped image.bin");
        assert_eq!(data_name("raro"), "Dropped image.bin");
    }
}
