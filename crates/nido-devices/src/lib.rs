//! # nido-devices
//!
//! Discos, particiones, cifrados, teléfonos, cámaras y red: udisks2 y gvfs por D-Bus.
//!
//! Implementa [`Service`] para el [`Router`](nido_core::Router). `handle` nunca bloquea: el
//! trabajo va a hilos propios y responde con eventos.
//!
//! - **udisks2** con `zbus` (sin tokio): lista unidades y particiones, monta, desmonta, expulsa
//!   (`Eject` o `PowerOff`) y desbloquea LUKS con contraseña. Un disco LUKS es un solo
//!   [`Device`] (`encrypted`, `locked`); la contraseña viaja en un [`Secret`] y no se registra
//!   en ningún sitio.
//! - **gvfs** para MTP/PTP/AFC y red (`smb`, `sftp`, `ftp`, `dav`, `nfs`): se leen los montajes
//!   del `MountTracker` y se monta con `gio mount`. Cada montaje trae su ruta FUSE
//!   (`/run/user/$UID/gvfs/…`) y se navega como `Location::Local`.
//! - **`DevicesChanged`** sale al arrancar, tras cada operación y cada vez que udisks2 o gvfs
//!   anuncian un cambio por señal (enchufar, desenchufar, montar desde fuera). Sin polling:
//!   los hilos vigilantes duermen en el socket de D-Bus.
//! - Si falta `gvfs-mtp` (o el backend de otro protocolo que se intenta usar) se avisa con
//!   `Event::Notice`, una sola vez por backend y proceso.
//!
//! ## Cómo se usa
//!
//! El binario registra `DevicesService::new()` en el `Router` y envía una vez
//! `Command::RefreshDevices` al arrancar: eso arranca los hilos vigilantes, que desde ahí
//! emiten `DevicesChanged` solos. También se pueden arrancar con [`DevicesService::start`].
//!
//! ## Eventos
//!
//! | Comando | Éxito | Fallo |
//! |---|---|---|
//! | `RefreshDevices` | `DevicesChanged` | `Notice` (udisks2 no disponible) |
//! | `Mount`, `Unlock` | `Mounted` + `DevicesChanged` | `MountFailed` (`needs_password` si es LUKS sin contraseña o con una incorrecta) |
//! | `Unmount` | `DevicesChanged` | `Notice` de error («en uso», «no autorizado»…) |
//! | `Eject` | `Notice` info «ya se puede retirar» + `DevicesChanged` | `Notice` de error |
//! | `Connect` | `Mounted { url, at }` + `DevicesChanged` | `MountFailed { url }` (`needs_password` si el servidor pide credenciales) |
//!
//! ## Pruebas
//!
//! [`DevicesConfig`] permite apuntar a un bus privado y a un `gio` falso; los tests levantan un
//! `dbus-daemon` propio con un udisks2 y un gvfs de mentira. Hay además tests que hablan con
//! el udisks2 real, de solo lectura (`cargo test -p nido-devices -- --ignored` para los que
//! tocan el sistema de verdad).

mod bus;
mod gvfs;
mod model;
mod udisks;
mod vault;

pub use bus::BusSpec;
pub use gvfs::{
    AFC, Backend, GPHOTO2, MTP, NFS, SMB, backend_for_scheme, backend_installed, default_gvfs_dirs,
    missing_backend_notice,
};

use gvfs::{RawMount, TRACKER_IFACE, TRACKER_PATH, redact, scheme_of};
use model::{Item, Target};
use nido_core::command::Secret;
use nido_core::event::{Event, EventSink, NoticeLevel};
use nido_core::i18n::{fill, tr};
use nido_core::state::Device;
use nido_core::{Command, DeviceId, Service};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

/// Ajustes del servicio. `Default` es lo que usa el binario real.
#[derive(Clone, Debug)]
pub struct DevicesConfig {
    /// Bus de udisks2 (el del sistema).
    pub system_bus: BusSpec,
    /// Bus de gvfs (el de sesión).
    pub session_bus: BusSpec,
    /// Dónde buscar los demonios de gvfs para saber si falta un backend.
    pub gvfs_dirs: Vec<PathBuf>,
    /// El programa `gio`.
    pub gio: PathBuf,
    /// Tiempo máximo de un `gio mount`.
    pub gio_timeout: Duration,
    /// Avisar al arrancar si falta `gvfs-mtp`.
    pub warn_missing_mtp: bool,
}

impl Default for DevicesConfig {
    fn default() -> Self {
        Self {
            system_bus: BusSpec::Default,
            session_bus: BusSpec::Default,
            gvfs_dirs: default_gvfs_dirs(),
            gio: vault::herramienta("gio", &["/usr/bin", "/bin", "/usr/local/bin"])
                .unwrap_or_else(|| PathBuf::from("/usr/bin/gio")),
            gio_timeout: Duration::from_secs(90),
            warn_missing_mtp: true,
        }
    }
}

#[derive(Default)]
struct State {
    ids: HashMap<String, DeviceId>,
    udisks: Vec<Item>,
    gvfs: Vec<Item>,
    last: Option<Vec<Device>>,
    warned: HashSet<String>,
    started: bool,
}

/// Estado compartido por el servicio y sus hilos.
pub(crate) struct Shared {
    cfg: DevicesConfig,
    pub(crate) system: bus::Bus,
    pub(crate) session: bus::Bus,
    st: Mutex<State>,
    pub(crate) refresh_lock: Mutex<()>,
    gvfs_lock: Mutex<()>,
    stop: AtomicBool,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Shared {
    pub(crate) fn st(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Un id estable por clave (`udisks:/ruta`, `gvfs:url`).
    pub(crate) fn id_for(&self, key: &str) -> DeviceId {
        *self.st().ids.entry(key.to_owned()).or_insert_with(DeviceId::fresh)
    }

    /// Emite `DevicesChanged` con la unión de udisks2 y gvfs, si cambió o con `force`.
    pub(crate) fn publish(&self, out: &EventSink, force: bool) {
        let mut st = self.st();
        let list: Vec<Device> = st.udisks.iter().chain(st.gvfs.iter()).map(|i| i.device.clone()).collect();
        if force || st.last.as_ref() != Some(&list) {
            st.last = Some(list.clone());
            out.send(Event::DevicesChanged(list));
        }
    }

    /// Un aviso que se da una sola vez por clave.
    pub(crate) fn notice_once(&self, out: &EventSink, key: &str, level: NoticeLevel, text: String) {
        if self.st().warned.insert(key.to_owned()) {
            out.send(Event::Notice { level, text });
        }
    }

    pub(crate) fn unavailable(&self, out: &EventSink, key: &str, text: &str) {
        self.notice_once(out, key, NoticeLevel::Warning, text.to_owned());
    }

    fn target(&self, id: DeviceId) -> Option<Target> {
        let st = self.st();
        st.udisks.iter().chain(st.gvfs.iter()).find(|i| i.device.id == id).map(|i| i.target.clone())
    }

    fn spawn(self: &Arc<Self>, name: &str, f: impl FnOnce(Arc<Shared>) + Send + 'static) {
        let me = self.clone();
        let r = std::thread::Builder::new().name(format!("nido-devices-{name}")).spawn(move || f(me));
        match r {
            Ok(h) => {
                let mut t = self.threads.lock().unwrap_or_else(|e| e.into_inner());
                t.retain(|h| !h.is_finished());
                t.push(h);
            }
            Err(e) => log::warn!("devices: no se pudo crear el hilo {name}: {e}"),
        }
    }

    // -----------------------------------------------------------------------------------
    // Arranque
    // -----------------------------------------------------------------------------------

    fn start(self: &Arc<Self>, out: &EventSink) {
        {
            let mut st = self.st();
            if st.started {
                return;
            }
            st.started = true;
        }
        if self.cfg.warn_missing_mtp && !backend_installed(&MTP, &self.cfg.gvfs_dirs) {
            self.notice_once(out, "backend:mtp", NoticeLevel::Warning, missing_backend_notice(&MTP));
        }
        let o = out.clone();
        if self.system.enabled() {
            self.spawn("udisks", move |s| udisks::watch(s, o));
        } else {
            self.publish(out, true);
        }
        if self.session.enabled() {
            let o = out.clone();
            self.spawn("gvfs", move |s| gvfs_watch(s, o));
        }
    }

    fn refresh_all(&self, out: &EventSink) {
        if self.system.enabled()
            && let Err(e) = self.refresh_udisks(out, false)
        {
            self.unavailable(out, "udisks", &fill(tr("udisks2 is not available: {e}"), &[("e", &e.to_string())]));
        }
        if self.session.enabled() {
            let _ = self.refresh_gvfs(out);
        }
        self.publish(out, true);
    }

    // -----------------------------------------------------------------------------------
    // gvfs
    // -----------------------------------------------------------------------------------

    fn list_gvfs(&self) -> Result<Vec<RawMount>, String> {
        let conn = self.session.get()?;
        zbus::block_on(async {
            let m = bus::call(&conn, gvfs::DAEMON, TRACKER_PATH, TRACKER_IFACE, "ListMounts", &()).await?;
            m.body().deserialize::<Vec<RawMount>>()
        })
        .map_err(|e| bus::describe(&e).1)
    }

    pub(crate) fn refresh_gvfs(&self, out: &EventSink) -> Result<(), String> {
        let _g = self.gvfs_lock.lock().unwrap_or_else(|e| e.into_inner());
        let raw = self.list_gvfs()?;
        let items = gvfs::build(&raw, &mut |k| self.id_for(k));
        self.st().gvfs = items;
        self.publish(out, false);
        Ok(())
    }

    /// Monta una dirección con `gio` y avisa con `Mounted` o `MountFailed`.
    fn gvfs_connect(&self, out: &EventSink, url: &str) {
        let shown = redact(url.trim());
        let fail = |err: String, needs_password: bool| {
            out.send(Event::MountFailed { device: None, url: Some(shown.clone()), err, needs_password });
        };
        let scheme = match scheme_of(url) {
            Ok(s) => s.to_ascii_lowercase(),
            Err(e) => return fail(e, false),
        };
        if let Some(b) = backend_for_scheme(&scheme)
            && !backend_installed(&b, &self.cfg.gvfs_dirs)
        {
            let text = missing_backend_notice(&b);
            self.notice_once(out, &format!("backend:{}", b.name), NoticeLevel::Warning, text.clone());
            return fail(text, false);
        }
        // La contraseña escrita en la dirección no va en la línea de comandos (la vería
        // cualquiera con `ps`): se le contesta a `gio` por su entrada estándar.
        let (target, creds) = match gvfs::split_password(url.trim()) {
            Some((bare, c)) => (bare, Some(c)),
            None => (url.trim().to_owned(), None),
        };
        match gvfs::run_gio_with(&self.cfg.gio, &["mount", &target], self.cfg.gio_timeout, creds) {
            Err(e) => return fail(e, false),
            Ok(o) if !o.ok && !o.stderr.to_lowercase().contains("already mounted") => {
                let auth = gvfs::looks_like_auth_failure(&o.stderr);
                return fail(gvfs::first_error_line(&o.stderr), auth);
            }
            Ok(_) => {}
        }
        if let Err(e) = self.refresh_gvfs(out) {
            return fail(fill(tr("mounted, but gvfs could not be read: {e}"), &[("e", &e.to_string())]), false);
        }
        let want = shown.trim_end_matches('/').to_owned();
        let st = self.st();
        let found =
            st.gvfs
                .iter()
                .find(|i| i.device.url.as_deref().map(|u| u.trim_end_matches('/')) == Some(&want))
                .or_else(|| {
                    // La URL pedida puede traer usuario, puerto, ruta o un alias del protocolo
                    // (`ssh` → `sftp`) que gvfs normaliza: primero el mismo servidor y recurso,
                    // después solo el servidor.
                    let w = gvfs::mount_key(&want)?;
                    let same =
                        |share: bool| {
                            st.gvfs.iter().find(|i| {
                                i.device.url.as_deref().and_then(gvfs::mount_key).is_some_and(|k| {
                                    k.0 == w.0 && k.1 == w.1 && (!share || (k.2.is_some() && k.2 == w.2))
                                })
                            })
                        };
                    same(true).or_else(|| same(false))
                })
                .map(|i| (i.device.id, i.device.mount.clone()));
        drop(st);
        match found {
            Some((id, Some(at))) => {
                out.send(Event::Mounted { device: Some(id), url: Some(shown), at });
            }
            Some((_, None)) => fail(
                tr("gvfs mounted the address, but it exposes no folder (is gvfsd-fuse not running?)").into(),
                false,
            ),
            None => fail(tr("gio reported it mounted, but gvfs does not list it").into(), false),
        }
    }

    /// `gio mount -u|-e <url>`.
    fn gvfs_leave(&self, out: &EventSink, id: DeviceId, url: &str, eject: bool) {
        let label = self.label_of_pub(id);
        let flag = if eject { "-e" } else { "-u" };
        let verb =
            if eject { tr("Could not eject “{label}”: {e}") } else { tr("Could not unmount “{label}”: {e}") };
        match gvfs::run_gio(&self.cfg.gio, &["mount", flag, url], self.cfg.gio_timeout) {
            Ok(o) if o.ok => {
                if eject {
                    out.send(Event::Notice {
                        level: NoticeLevel::Info,
                        text: fill(tr("“{label}” can now be safely removed"), &[("label", &label)]),
                    });
                }
            }
            Ok(o) => out.send(Event::Notice {
                level: NoticeLevel::Error,
                text: fill(verb, &[("label", &label), ("e", &gvfs::first_error_line(&o.stderr))]),
            }),
            Err(e) => out.send(Event::Notice {
                level: NoticeLevel::Error,
                text: fill(verb, &[("label", &label), ("e", &e.to_string())]),
            }),
        }
        let _ = self.refresh_gvfs(out);
    }

    fn label_of_pub(&self, id: DeviceId) -> String {
        let st = self.st();
        st.udisks
            .iter()
            .chain(st.gvfs.iter())
            .find(|i| i.device.id == id)
            .map(|i| i.device.label.clone())
            .unwrap_or_else(|| "dispositivo".to_owned())
    }

    fn unknown(&self, out: &EventSink, id: DeviceId, mount: bool) {
        if mount {
            out.send(Event::MountFailed {
                device: Some(id),
                url: None,
                err: tr("that device no longer exists").into(),
                needs_password: false,
            });
        } else {
            out.send(Event::Notice { level: NoticeLevel::Warning, text: tr("That device no longer exists").into() });
        }
    }
}

/// Hilo vigilante de gvfs: lee los montajes y duerme hasta una señal `Mounted`/`Unmounted`.
fn gvfs_watch(shared: Arc<Shared>, out: EventSink) {
    let Ok(conn) = shared.session.get() else {
        log::debug!("devices: sin bus de sesión; gvfs no se vigila");
        return;
    };
    let rule = signal_rule_for_tracker();
    let Some(rule) = rule else { return };
    let mut stream = match zbus::block_on(bus::signals(&conn, rule)) {
        Ok(s) => s,
        Err(e) => {
            log::debug!("devices: no se pudo vigilar gvfs: {e}");
            return;
        }
    };
    // Si gvfs no está (o aún no corre), no es un error: simplemente no hay montajes.
    if let Err(e) = shared.refresh_gvfs(&out) {
        log::debug!("devices: gvfs no responde: {e}");
    }
    while let Some(msg) = zbus::block_on(bus::next(&mut stream)) {
        if shared.stopped() {
            break;
        }
        if msg.is_ok() {
            let _ = shared.refresh_gvfs(&out);
        }
    }
}

fn signal_rule_for_tracker() -> Option<zbus::MatchRule<'static>> {
    bus::signal_rule()
        .interface(TRACKER_IFACE)
        .path(TRACKER_PATH)
        .build()
        .map_err(|e| log::warn!("devices: regla de gvfs inválida: {e}"))
        .ok()
}

/// El servicio que se registra en el `Router`.
pub struct DevicesService {
    shared: Arc<Shared>,
}

impl Default for DevicesService {
    fn default() -> Self {
        Self::new()
    }
}

impl DevicesService {
    pub fn new() -> Self {
        Self::with_config(DevicesConfig::default())
    }

    pub fn with_config(cfg: DevicesConfig) -> Self {
        let shared = Shared {
            system: bus::Bus::new(cfg.system_bus.clone(), true),
            session: bus::Bus::new(cfg.session_bus.clone(), false),
            cfg,
            st: Mutex::new(State::default()),
            refresh_lock: Mutex::new(()),
            gvfs_lock: Mutex::new(()),
            stop: AtomicBool::new(false),
            threads: Mutex::new(Vec::new()),
        };
        Self { shared: Arc::new(shared) }
    }

    /// Arranca los hilos vigilantes (idempotente). `handle` lo llama solo con el primer
    /// comando; úsalo para que los eventos de enchufar lleguen aunque aún no haya comandos.
    pub fn start(&self, out: &EventSink) {
        self.shared.start(out);
    }

    fn run(&self, name: &'static str, out: &EventSink, f: impl FnOnce(&Shared, &EventSink) + Send + 'static) {
        let out = out.clone();
        self.shared.spawn(name, move |s| {
            let o = out.clone();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&s, &o)));
            if r.is_err() {
                o.send(Event::Notice {
                    level: NoticeLevel::Error,
                    text: fill(tr("Internal error in devices ({name})"), &[("name", name)]),
                });
            }
        });
    }
}

fn spawn(out: &EventSink, f: impl FnOnce(&EventSink) + Send + 'static) {
    let o = out.clone();
    if let Err(e) = std::thread::Builder::new().name("nido-boveda".into()).spawn(move || f(&o)) {
        out.send(Event::Notice {
            level: nido_core::event::NoticeLevel::Error,
            text: fill(tr("vault: {e}"), &[("e", &e.to_string())]),
        });
    }
}

impl Service for DevicesService {
    fn name(&self) -> &'static str {
        "devices"
    }

    fn handles(&self, cmd: &Command) -> bool {
        matches!(
            cmd,
            Command::RefreshDevices
                | Command::Mount(_)
                | Command::Unlock { .. }
                | Command::Unmount(_)
                | Command::Eject(_)
                | Command::Connect { .. }
                | Command::VaultCreate { .. }
                | Command::VaultOpen { .. }
                | Command::VaultClose { .. }
        )
    }

    fn handle(&mut self, cmd: Command, out: &EventSink) {
        self.shared.start(out);
        match cmd {
            Command::RefreshDevices => self.run("refresh", out, |s, o| s.refresh_all(o)),
            Command::Mount(id) => self.run("mount", out, move |s, o| match s.target(id) {
                Some(Target::Udisks(p)) => s.udisks_mount(o, id, &p, None),
                Some(Target::Gvfs(u)) => s.gvfs_connect(o, &u),
                None => s.unknown(o, id, true),
            }),
            Command::Unlock { device, passphrase } => {
                self.run("unlock", out, move |s, o| unlock(s, o, device, passphrase))
            }
            Command::Unmount(id) => self.run("unmount", out, move |s, o| match s.target(id) {
                Some(Target::Udisks(p)) => s.udisks_unmount(o, id, &p),
                Some(Target::Gvfs(u)) => s.gvfs_leave(o, id, &u, false),
                None => s.unknown(o, id, false),
            }),
            Command::Eject(id) => self.run("eject", out, move |s, o| match s.target(id) {
                Some(Target::Udisks(p)) => s.udisks_eject(o, id, &p),
                Some(Target::Gvfs(u)) => s.gvfs_leave(o, id, &u, true),
                None => s.unknown(o, id, false),
            }),
            Command::Connect { url } => self.run("connect", out, move |s, o| s.gvfs_connect(o, &url)),
            // gocryptfs tarda (scrypt): cada una en su hilo, sin pasar por la cola de discos.
            Command::VaultCreate { cipher, passphrase } => spawn(out, move |o| vault::create(cipher, passphrase.0, o)),
            Command::VaultOpen { cipher, passphrase } => spawn(out, move |o| vault::open(cipher, passphrase.0, o)),
            Command::VaultClose { mount } => spawn(out, move |o| vault::close(mount, o)),
            other => {
                out.send(Event::Notice {
                    level: NoticeLevel::Warning,
                    text: fill(tr("devices does not handle {other}"), &[("other", &format!("{other:?}"))]),
                });
            }
        }
    }

    fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        // Cerrar las conexiones hace terminar los flujos de señales y, con ellos, los hilos.
        self.shared.system.close();
        self.shared.session.close();
        let handles: Vec<_> = std::mem::take(&mut *self.shared.threads.lock().unwrap_or_else(|e| e.into_inner()));
        let deadline = std::time::Instant::now() + Duration::from_millis(500);
        for h in handles {
            while !h.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
    }
}

fn unlock(s: &Shared, out: &EventSink, id: DeviceId, pass: Secret) {
    match s.target(id) {
        Some(Target::Udisks(p)) => s.udisks_mount(out, id, &p, Some(pass.0.as_str())),
        _ => s.unknown(out, id, true),
    }
}

#[cfg(test)]
mod tests;
