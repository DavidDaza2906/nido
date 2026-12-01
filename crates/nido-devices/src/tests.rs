//! Tests del servicio completo.
//!
//! - Contra un **bus privado** (`dbus-daemon` propio, sin activación de servicios) con un
//!   udisks2 y un gvfs falsos y mínimos, para cubrir listar, montar, LUKS, expulsar, enchufar,
//!   conectar y los avisos sin tocar el sistema.
//! - De **solo lectura** contra el udisks2 real (la lista de discos actuales).
//! - Con `--ignored`, el ciclo completo con un loop real (`udisksctl loop-setup`), que solo
//!   sigue si polkit lo autoriza sin preguntar.

use super::*;
use crate::model::fixtures::*;
use crate::model::{BLOCK, DRIVE, ENCRYPTED, FILESYSTEM, Managed};
use nido_core::Router;
use nido_core::state::DeviceKind;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, channel};
use zbus::connection::Builder;
use zbus::wire::{OwnedObjectPath, OwnedVariant, Variant};
use zbus::{Connection, DBusError, interface};

const T: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------------------
// Bus privado
// ---------------------------------------------------------------------------------------

struct PrivateBus {
    child: Child,
    addr: String,
    dir: PathBuf,
}

impl PrivateBus {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nido-dev-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conf = dir.join("bus.conf");
        // Sin `<servicedir>`: el bus no puede activar (lanzar) ningún servicio real.
        std::fs::write(
            &conf,
            format!(
                "<busconfig><type>session</type><listen>unix:path={}/bus</listen>\
                 <auth>EXTERNAL</auth><policy context=\"default\">\
                 <allow send_destination=\"*\" eavesdrop=\"true\"/>\
                 <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
                dir.display()
            ),
        )
        .unwrap();
        let mut child = std::process::Command::new("dbus-daemon")
            .arg(format!("--config-file={}", conf.display()))
            .arg("--nofork")
            .arg("--print-address=1")
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        assert!(line.starts_with("unix:"), "dbus-daemon no dio dirección: {line:?}");
        PrivateBus { child, addr: line.trim().to_owned(), dir }
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

// ---------------------------------------------------------------------------------------
// udisks2 falso
// ---------------------------------------------------------------------------------------

const BD: &str = "/org/freedesktop/UDisks2/block_devices/";
const DR1: &str = "/org/freedesktop/UDisks2/drives/USB1";
const DR2: &str = "/org/freedesktop/UDisks2/drives/USB2";
const ROOT: &str = "/org/freedesktop/UDisks2";

#[derive(Default)]
struct FakeState {
    usb_mount: Option<String>,
    luks_open: bool,
    luks_mount: Option<String>,
    usb_gone: bool,
    plugged: bool,
    calls: Vec<String>,
}

type Shared2 = Arc<Mutex<FakeState>>;

#[derive(DBusError, Debug)]
#[zbus(prefix = "org.freedesktop.UDisks2.Error")]
enum UErr {
    #[zbus(error)]
    ZBus(zbus::Error),
    Failed(String),
    NotMounted(String),
}

fn managed_of(st: &FakeState) -> Managed {
    let mut m = Managed::new();
    if !st.usb_gone {
        obj(
            &mut m,
            DR1,
            vec![(
                DRIVE,
                props(vec![
                    ("Vendor", s("Acme")),
                    ("Model", s("Stick")),
                    ("ConnectionBus", s("usb")),
                    ("Removable", b(true)),
                    ("CanPowerOff", b(true)),
                    ("Ejectable", b(false)),
                    ("Optical", b(false)),
                    ("Media", s("")),
                ]),
            )],
        );
        let mounts: Vec<&str> = st.usb_mount.iter().map(String::as_str).collect();
        obj(
            &mut m,
            &format!("{BD}sdb1"),
            vec![
                (
                    BLOCK,
                    props(vec![
                        ("Device", ay("/dev/sdb1")),
                        ("Drive", o(DR1)),
                        ("IdLabel", s("FOTOS")),
                        ("Size", t(8_000_000_000)),
                        ("CryptoBackingDevice", o("/")),
                    ]),
                ),
                (FILESYSTEM, props(vec![("MountPoints", aay(&mounts))])),
            ],
        );
        obj(
            &mut m,
            &format!("{BD}sdb2"),
            vec![
                (
                    BLOCK,
                    props(vec![
                        ("Device", ay("/dev/sdb2")),
                        ("Drive", o(DR1)),
                        ("IdLabel", s("")),
                        ("Size", t(4_000_000_000)),
                        ("CryptoBackingDevice", o("/")),
                    ]),
                ),
                (ENCRYPTED, props(vec![])),
            ],
        );
        if st.luks_open {
            let mounts: Vec<&str> = st.luks_mount.iter().map(String::as_str).collect();
            obj(
                &mut m,
                &format!("{BD}dm_0"),
                vec![
                    (
                        BLOCK,
                        props(vec![
                            ("Device", ay("/dev/dm-0")),
                            ("Drive", o("/")),
                            ("IdLabel", s("SECRETO")),
                            ("CryptoBackingDevice", o(&format!("{BD}sdb2"))),
                        ]),
                    ),
                    (FILESYSTEM, props(vec![("MountPoints", aay(&mounts))])),
                ],
            );
        }
    }
    if st.plugged {
        obj(
            &mut m,
            DR2,
            vec![(
                DRIVE,
                props(vec![
                    ("ConnectionBus", s("usb")),
                    ("Removable", b(true)),
                    ("CanPowerOff", b(true)),
                    ("Media", s("")),
                ]),
            )],
        );
        obj(
            &mut m,
            &format!("{BD}sdc1"),
            vec![
                (
                    BLOCK,
                    props(vec![
                        ("Device", ay("/dev/sdc1")),
                        ("Drive", o(DR2)),
                        ("IdLabel", s("ENCHUFADO")),
                        ("CryptoBackingDevice", o("/")),
                    ]),
                ),
                (FILESYSTEM, props(vec![("MountPoints", aay(&[]))])),
            ],
        );
    }
    obj(
        &mut m,
        &format!("{BD}nvme0n1p2"),
        vec![
            (
                BLOCK,
                props(vec![
                    ("Device", ay("/dev/nvme0n1p2")),
                    ("Drive", o("/")),
                    ("IdLabel", s("root")),
                    ("CryptoBackingDevice", o("/")),
                ]),
            ),
            (FILESYSTEM, props(vec![("MountPoints", aay(&["/"]))])),
        ],
    );
    m
}

struct FakeManager(Shared2);

#[interface(name = "org.freedesktop.DBus.ObjectManager")]
impl FakeManager {
    fn get_managed_objects(&self) -> Managed {
        managed_of(&self.0.lock().unwrap())
    }
}

async fn props_changed(conn: &Connection, path: &str, iface: &str) {
    let body = (iface, HashMap::<String, Variant<'_>>::new(), Vec::<String>::new());
    let _ = conn.emit_signal(None::<&str>, path, "org.freedesktop.DBus.Properties", "PropertiesChanged", &body).await;
}

struct FakeFs {
    st: Shared2,
    name: &'static str,
}

#[interface(name = "org.freedesktop.UDisks2.Filesystem")]
impl FakeFs {
    async fn mount(
        &self,
        _opts: HashMap<String, OwnedVariant>,
        #[zbus(connection)] conn: &Connection,
    ) -> Result<String, UErr> {
        let at = {
            let mut s = self.st.lock().unwrap();
            s.calls.push(format!("Mount {}", self.name));
            let at = format!("/run/media/fake/{}", self.name);
            match self.name {
                "sdb1" => s.usb_mount = Some(at.clone()),
                "dm_0" => s.luks_mount = Some(at.clone()),
                _ => {}
            }
            at
        };
        props_changed(conn, &format!("{BD}{}", self.name), FILESYSTEM).await;
        Ok(at)
    }

    async fn unmount(
        &self,
        _opts: HashMap<String, OwnedVariant>,
        #[zbus(connection)] conn: &Connection,
    ) -> Result<(), UErr> {
        {
            let mut s = self.st.lock().unwrap();
            s.calls.push(format!("Unmount {}", self.name));
            let slot = match self.name {
                "sdb1" => &mut s.usb_mount,
                _ => &mut s.luks_mount,
            };
            if slot.take().is_none() {
                return Err(UErr::NotMounted("no montado".into()));
            }
        }
        props_changed(conn, &format!("{BD}{}", self.name), FILESYSTEM).await;
        Ok(())
    }
}

struct FakeEnc(Shared2);

#[interface(name = "org.freedesktop.UDisks2.Encrypted")]
impl FakeEnc {
    async fn unlock(
        &self,
        pass: String,
        _opts: HashMap<String, OwnedVariant>,
        #[zbus(connection)] conn: &Connection,
    ) -> Result<OwnedObjectPath, UErr> {
        {
            let mut s = self.0.lock().unwrap();
            s.calls.push("Unlock sdb2".into());
            if pass != "xK9-buena" {
                return Err(UErr::Failed(
                    "Error unlocking /dev/sdb2: Failed to activate device: Operation not permitted".into(),
                ));
            }
            s.luks_open = true;
        }
        let _ = conn
            .emit_signal(
                None::<&str>,
                ROOT,
                "org.freedesktop.DBus.ObjectManager",
                "InterfacesAdded",
                &(
                    OwnedObjectPath::try_from(format!("{BD}dm_0")).unwrap(),
                    HashMap::<String, HashMap<String, Variant<'_>>>::new(),
                ),
            )
            .await;
        Ok(OwnedObjectPath::try_from(format!("{BD}dm_0")).unwrap())
    }

    async fn lock(
        &self,
        _opts: HashMap<String, OwnedVariant>,
        #[zbus(connection)] conn: &Connection,
    ) -> Result<(), UErr> {
        {
            let mut s = self.0.lock().unwrap();
            s.calls.push("Lock sdb2".into());
            s.luks_open = false;
            s.luks_mount = None;
        }
        let _ = conn
            .emit_signal(
                None::<&str>,
                ROOT,
                "org.freedesktop.DBus.ObjectManager",
                "InterfacesRemoved",
                &(OwnedObjectPath::try_from(format!("{BD}dm_0")).unwrap(), vec![FILESYSTEM.to_owned()]),
            )
            .await;
        Ok(())
    }
}

struct FakeDrive(Shared2);

#[interface(name = "org.freedesktop.UDisks2.Drive")]
impl FakeDrive {
    async fn power_off(
        &self,
        _opts: HashMap<String, OwnedVariant>,
        #[zbus(connection)] conn: &Connection,
    ) -> Result<(), UErr> {
        {
            let mut s = self.0.lock().unwrap();
            s.calls.push("PowerOff".into());
            s.usb_gone = true;
        }
        let _ = conn
            .emit_signal(
                None::<&str>,
                ROOT,
                "org.freedesktop.DBus.ObjectManager",
                "InterfacesRemoved",
                &(OwnedObjectPath::try_from(DR1.to_owned()).unwrap(), vec![DRIVE.to_owned()]),
            )
            .await;
        Ok(())
    }
}

struct FakeUdisks {
    st: Shared2,
    conn: Connection,
}

impl FakeUdisks {
    fn start(addr: &str) -> Self {
        let st: Shared2 = Arc::default();
        let conn = zbus::block_on(
            Builder::address(addr)
                .serve_at(ROOT, FakeManager(st.clone()))
                .serve_at(format!("{BD}sdb1"), FakeFs { st: st.clone(), name: "sdb1" })
                .serve_at(format!("{BD}dm_0"), FakeFs { st: st.clone(), name: "dm_0" })
                .serve_at(format!("{BD}sdb2"), FakeEnc(st.clone()))
                .serve_at(DR1, FakeDrive(st.clone()))
                .name("org.freedesktop.UDisks2")
                .build(),
        )
        .expect("udisks falso");
        FakeUdisks { st, conn }
    }

    fn calls(&self) -> Vec<String> {
        self.st.lock().unwrap().calls.clone()
    }

    /// Enchufa o desenchufa un segundo USB y lo anuncia por señal, como haría udisks2.
    fn plug(&self, on: bool) {
        self.st.lock().unwrap().plugged = on;
        let member = if on { "InterfacesAdded" } else { "InterfacesRemoved" };
        let path = OwnedObjectPath::try_from(format!("{BD}sdc1")).unwrap();
        zbus::block_on(async {
            if on {
                self.conn
                    .emit_signal(
                        None::<&str>,
                        ROOT,
                        "org.freedesktop.DBus.ObjectManager",
                        member,
                        &(path, HashMap::<String, HashMap<String, Variant<'_>>>::new()),
                    )
                    .await
                    .unwrap();
            } else {
                self.conn
                    .emit_signal(
                        None::<&str>,
                        ROOT,
                        "org.freedesktop.DBus.ObjectManager",
                        member,
                        &(path, vec![FILESYSTEM.to_owned()]),
                    )
                    .await
                    .unwrap();
            }
        });
    }
}

// ---------------------------------------------------------------------------------------
// gvfs falso
// ---------------------------------------------------------------------------------------

type MountList = Arc<Mutex<Vec<(String, String, Vec<(&'static str, String)>)>>>;

struct FakeGvfs {
    mounts: MountList,
    conn: Connection,
}

struct FakeTracker(MountList);

fn raw_of(name: &str, fuse: &str, kv: &[(&'static str, String)]) -> RawMount {
    let items: HashMap<String, OwnedVariant> = kv
        .iter()
        .map(|(k, v)| {
            let mut bytes = v.as_bytes().to_vec();
            bytes.push(0);
            ((*k).to_owned(), OwnedVariant::try_from(Variant::from(bytes)).unwrap())
        })
        .collect();
    (
        ":1.1".into(),
        OwnedObjectPath::try_from("/org/gtk/vfs/mount/1".to_owned()).unwrap(),
        name.into(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        "UTF-8".into(),
        true,
        [fuse.as_bytes(), &[0]].concat(),
        (vec![0], items),
        vec![0],
    )
}

#[interface(name = "org.gtk.vfs.MountTracker")]
impl FakeTracker {
    fn list_mounts(&self) -> Vec<RawMount> {
        self.0.lock().unwrap().iter().map(|(n, f, kv)| raw_of(n, f, kv)).collect()
    }
}

impl FakeGvfs {
    fn start(addr: &str) -> Self {
        let mounts = Arc::default();
        let conn = zbus::block_on(
            Builder::address(addr)
                .serve_at("/org/gtk/vfs/mounttracker", FakeTracker(Arc::clone(&mounts)))
                .name("org.gtk.vfs.Daemon")
                .build(),
        )
        .expect("gvfs falso");
        FakeGvfs { mounts, conn }
    }

    fn add(&self, name: &str, fuse: &str, kv: &[(&'static str, &str)]) {
        let kv: Vec<_> = kv.iter().map(|(k, v)| (*k, (*v).to_owned())).collect();
        self.mounts.lock().unwrap().push((name.into(), fuse.into(), kv.clone()));
        let raw = raw_of(name, fuse, &kv);
        zbus::block_on(self.conn.emit_signal(
            None::<&str>,
            "/org/gtk/vfs/mounttracker",
            "org.gtk.vfs.MountTracker",
            "Mounted",
            &raw,
        ))
        .unwrap();
    }
}

/// Un `gio` de mentira: según la dirección responde bien, pide contraseña o se cuelga.
fn fake_gio(dir: &Path) -> PathBuf {
    let p = dir.join("gio");
    let mut f = std::fs::File::create(&p).unwrap();
    f.write_all(
        b"#!/bin/sh\n\
          echo \"$@\" >> \"$0.log\"\n\
          case \"$*\" in\n\
            *needpass*) echo 'Error mounting location: Password required' >&2; exit 2;;\n\
            *hang*) sleep 30;;\n\
            *busy*) echo 'gio: target is busy' >&2; exit 1;;\n\
          esac\n\
          exit 0\n",
    )
    .unwrap();
    drop(f);
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

// ---------------------------------------------------------------------------------------
// Arnés
// ---------------------------------------------------------------------------------------

struct Rig {
    svc: DevicesService,
    sink: EventSink,
    rx: Receiver<Event>,
    /// Todo lo recibido, para comprobar que algo no se filtró.
    seen: Vec<Event>,
    /// Lo recibido desde el último comando y todavía sin consumir por un `wait`.
    pending: std::collections::VecDeque<Event>,
    /// La última lista de dispositivos.
    latest: Vec<Device>,
}

impl Rig {
    fn new(cfg: DevicesConfig) -> Self {
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let sink = EventSink::new(move |e| {
            let _ = tx.lock().unwrap().send(e);
        });
        Rig {
            svc: DevicesService::with_config(cfg),
            sink,
            rx,
            seen: Vec::new(),
            pending: Default::default(),
            latest: Vec::new(),
        }
    }

    fn send(&mut self, c: Command) {
        self.drain();
        self.pending.clear();
        let t = std::time::Instant::now();
        let sink = self.sink.clone();
        self.svc.handle(c, &sink);
        assert!(t.elapsed() < Duration::from_millis(50), "handle no debe bloquear");
    }

    fn note(&mut self, e: &Event) {
        if let Event::DevicesChanged(d) = e {
            self.latest = d.clone();
        }
        self.seen.push(e.clone());
    }

    /// Recoge lo que ya llegó, sin esperar.
    fn drain(&mut self) {
        while let Ok(e) = self.rx.try_recv() {
            self.note(&e);
            self.pending.push_back(e);
        }
    }

    /// Espera el primer evento que cumpla `f`, empezando por los que llegaron antes y nadie
    /// había pedido (el orden entre el aviso y la señal de udisks2 no está definido).
    fn wait(&mut self, what: &str, f: impl Fn(&Event) -> bool) -> Event {
        let end = std::time::Instant::now() + T;
        loop {
            if let Some(i) = self.pending.iter().position(&f) {
                return self.pending.remove(i).unwrap();
            }
            let left = end.saturating_duration_since(std::time::Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(e) => {
                    self.note(&e);
                    self.pending.push_back(e);
                }
                Err(_) => panic!("no llegó {what}; vistos: {:#?}", self.seen),
            }
        }
    }

    fn devices_where(&mut self, what: &str, f: impl Fn(&[Device]) -> bool) -> Vec<Device> {
        match self.wait(what, |e| matches!(e, Event::DevicesChanged(d) if f(d))) {
            Event::DevicesChanged(d) => d,
            _ => unreachable!(),
        }
    }

    /// Descarta lo pendiente y espera a que se calme (para comprobar que algo NO llega).
    fn quiet(&mut self) -> Vec<Event> {
        let mut v = Vec::new();
        while let Ok(e) = self.rx.recv_timeout(Duration::from_millis(300)) {
            self.note(&e);
            v.push(e);
        }
        self.pending.clear();
        v
    }
}

fn cfg_for(bus: &PrivateBus, dirs: Vec<PathBuf>) -> DevicesConfig {
    DevicesConfig {
        system_bus: BusSpec::Address(bus.addr.clone()),
        session_bus: BusSpec::Address(bus.addr.clone()),
        gvfs_dirs: dirs,
        gio: PathBuf::from("/nonexistent/gio"),
        gio_timeout: Duration::from_secs(5),
        warn_missing_mtp: false,
    }
}

fn by_label<'a>(d: &'a [Device], l: &str) -> &'a Device {
    d.iter().find(|x| x.label == l).unwrap_or_else(|| panic!("no hay {l:?} en {d:#?}"))
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nido-dev-d-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

// ---------------------------------------------------------------------------------------
// Tests con bus privado
// ---------------------------------------------------------------------------------------

#[test]
fn lista_monta_y_desmonta() {
    let bus = PrivateBus::new("lista");
    let fake = FakeUdisks::start(&bus.addr);
    let mut r = Rig::new(cfg_for(&bus, vec![]));
    r.send(Command::RefreshDevices);

    let d = r.devices_where("la lista inicial", |d| d.iter().any(|x| x.label == "FOTOS"));
    assert_eq!(d.len(), 3, "{d:#?}");
    let usb = by_label(&d, "FOTOS").clone();
    assert_eq!(usb.kind, DeviceKind::Usb);
    assert!(usb.mount.is_none() && !usb.can_unmount && usb.can_eject);
    assert!(by_label(&d, "root").mount.is_some() && !by_label(&d, "root").can_unmount);

    // Aunque llegue el comando, / no se desmonta ni su disco se expulsa.
    let root = by_label(&d, "root").id;
    r.send(Command::Unmount(root));
    let n = r.wait("rechazo de desmontar /", |e| matches!(e, Event::Notice { level: NoticeLevel::Error, .. }));
    assert!(matches!(n, Event::Notice { text, .. } if text.contains("system")));
    r.send(Command::Eject(root));
    r.wait("rechazo de expulsar /", |e| matches!(e, Event::Notice { level: NoticeLevel::Error, .. }));
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());

    r.send(Command::Mount(usb.id));
    let ev = r.wait("Mounted", |e| matches!(e, Event::Mounted { .. }));
    assert_eq!(ev, Event::Mounted { device: Some(usb.id), url: None, at: PathBuf::from("/run/media/fake/sdb1") });
    let d = r.devices_where("montado en la lista", |d| d.iter().any(|x| x.label == "FOTOS" && x.mount.is_some()));
    assert!(by_label(&d, "FOTOS").can_unmount);

    r.send(Command::Unmount(usb.id));
    let d = r.devices_where("desmontado en la lista", |d| d.iter().any(|x| x.label == "FOTOS" && x.mount.is_none()));
    assert!(!by_label(&d, "FOTOS").can_unmount);
    assert_eq!(fake.calls(), ["Mount sdb1", "Unmount sdb1"]);
    r.svc.shutdown();
}

#[test]
fn luks_pide_contrasena_y_la_valida() {
    let bus = PrivateBus::new("luks");
    let fake = FakeUdisks::start(&bus.addr);
    let mut r = Rig::new(cfg_for(&bus, vec![]));
    r.send(Command::RefreshDevices);
    let d = r.devices_where("lista", |d| d.iter().any(|x| x.encrypted));
    let luks = d.iter().find(|x| x.encrypted).unwrap().clone();
    assert!(luks.locked);

    // Montar sin contraseña: pide la contraseña, sin llamar siquiera a udisks2.
    r.send(Command::Mount(luks.id));
    let ev = r.wait("MountFailed", |e| matches!(e, Event::MountFailed { .. }));
    assert!(matches!(ev, Event::MountFailed { needs_password: true, device: Some(id), .. } if id == luks.id));
    assert!(fake.calls().is_empty());

    // Contraseña incorrecta.
    r.send(Command::Unlock { device: luks.id, passphrase: Secret("xK9-mala".into()) });
    let ev = r.wait("MountFailed", |e| matches!(e, Event::MountFailed { .. }));
    assert!(matches!(ev, Event::MountFailed { needs_password: true, .. }), "{ev:?}");

    // Contraseña correcta: desbloquea y monta.
    r.send(Command::Unlock { device: luks.id, passphrase: Secret("xK9-buena".into()) });
    let ev = r.wait("Mounted", |e| matches!(e, Event::Mounted { .. }));
    assert!(matches!(&ev, Event::Mounted { at, .. } if at == Path::new("/run/media/fake/dm_0")));
    let d = r.devices_where("abierto", |d| d.iter().any(|x| x.encrypted && !x.locked && x.mount.is_some()));
    assert_eq!(d.iter().filter(|x| x.encrypted).count(), 1, "el bloque en claro no es otro disco");
    assert_eq!(by_label(&d, "SECRETO").id, luks.id, "el id del disco no cambia al abrirlo");

    // Desmontar cierra también el contenedor.
    r.send(Command::Unmount(luks.id));
    r.devices_where("cerrado", |d| d.iter().any(|x| x.encrypted && x.locked));
    assert_eq!(fake.calls(), ["Unlock sdb2", "Unlock sdb2", "Mount dm_0", "Unmount dm_0", "Lock sdb2"]);

    // La contraseña no aparece en ningún evento ni en el Debug del comando.
    let all = format!("{:?}", r.seen);
    assert!(!all.contains("xK9-mala") && !all.contains("xK9-buena"));
    let cmd = format!("{:?}", Command::Unlock { device: luks.id, passphrase: Secret("xK9-buena".into()) });
    assert!(!cmd.contains("xK9-buena"), "{cmd}");
    r.svc.shutdown();
}

#[test]
fn expulsar_desmonta_y_apaga() {
    let bus = PrivateBus::new("eject");
    let fake = FakeUdisks::start(&bus.addr);
    let mut r = Rig::new(cfg_for(&bus, vec![]));
    r.send(Command::RefreshDevices);
    let d = r.devices_where("lista", |d| d.iter().any(|x| x.label == "FOTOS"));
    let usb = by_label(&d, "FOTOS").clone();
    r.send(Command::Mount(usb.id));
    r.wait("Mounted", |e| matches!(e, Event::Mounted { .. }));

    r.send(Command::Eject(usb.id));
    let n = r.wait("aviso de retirar", |e| matches!(e, Event::Notice { level: NoticeLevel::Info, .. }));
    assert!(matches!(n, Event::Notice { text, .. } if text.contains("FOTOS") && text.contains("removed")));
    let d = r.devices_where("sin el USB", |d| !d.iter().any(|x| x.label == "FOTOS"));
    assert_eq!(d.len(), 1, "solo queda root: {d:#?}");
    assert_eq!(fake.calls(), ["Mount sdb1", "Unmount sdb1", "PowerOff"]);
    r.svc.shutdown();
}

#[test]
fn enchufar_y_desenchufar_llegan_solos() {
    let bus = PrivateBus::new("plug");
    let fake = FakeUdisks::start(&bus.addr);
    let mut r = Rig::new(cfg_for(&bus, vec![]));
    r.send(Command::RefreshDevices);
    r.devices_where("lista", |d| d.iter().any(|x| x.label == "FOTOS"));
    r.quiet();

    // Nadie pidió nada: la señal basta.
    fake.plug(true);
    let d = r.devices_where("el USB nuevo", |d| d.iter().any(|x| x.label == "ENCHUFADO"));
    assert_eq!(d.len(), 4);
    fake.plug(false);
    r.devices_where("sin el USB", |d| !d.iter().any(|x| x.label == "ENCHUFADO"));

    // En reposo no llega nada (no hay polling).
    assert!(r.quiet().is_empty(), "eventos espontáneos en reposo");
    r.svc.shutdown();
}

#[test]
fn gvfs_lista_conecta_y_desmonta() {
    let bus = PrivateBus::new("gvfs");
    let _u = FakeUdisks::start(&bus.addr);
    let g = FakeGvfs::start(&bus.addr);
    g.add("Pixel 8", "/run/user/1000/gvfs/mtp:host=x", &[("type", "mtp"), ("host", "[usb:001,004]")]);
    let dir = tmp("gvfs");
    for b in ["gvfsd-smb", "gvfsd-smb-browse", "gvfsd-mtp", "gvfs-mtp-volume-monitor"] {
        std::fs::write(dir.join(b), "").unwrap();
    }
    let gio = fake_gio(&dir);
    let mut cfg = cfg_for(&bus, vec![dir.clone()]);
    cfg.gio = gio.clone();
    cfg.gio_timeout = Duration::from_millis(800);
    let mut r = Rig::new(cfg);
    r.send(Command::RefreshDevices);

    let d = r.devices_where("el teléfono", |d| d.iter().any(|x| x.label == "Pixel 8"));
    let phone = by_label(&d, "Pixel 8").clone();
    assert_eq!(phone.kind, DeviceKind::Phone);
    assert_eq!(phone.mount.as_deref(), Some(Path::new("/run/user/1000/gvfs/mtp:host=x")));
    assert!(phone.can_eject);

    // Conectar a un servidor: gio sale bien y el montaje aparece en el tracker.
    g.add("pi", "/run/user/1000/gvfs/sftp:host=pi", &[("type", "sftp"), ("host", "pi"), ("user", "usuario")]);
    r.send(Command::Connect { url: "sftp://usuario@pi/".into() });
    let ev = r.wait("Mounted", |e| matches!(e, Event::Mounted { .. }));
    assert!(matches!(&ev, Event::Mounted { at, url: Some(u), .. }
        if at == Path::new("/run/user/1000/gvfs/sftp:host=pi") && u == "sftp://usuario@pi/"));

    // Fallo de autenticación: needs_password, y la contraseña no sale en el evento.
    r.send(Command::Connect { url: "smb://ana:secreta@needpass/x".into() });
    let ev = r.wait("MountFailed", |e| matches!(e, Event::MountFailed { .. }));
    match &ev {
        Event::MountFailed { needs_password, url, err, .. } => {
            assert!(needs_password);
            assert_eq!(url.as_deref(), Some("smb://ana@needpass/x"));
            assert!(err.contains("Password required"), "{err}");
        }
        _ => unreachable!(),
    }
    assert!(!format!("{:?}", r.seen).contains("secreta"));

    // Se cuelga: se mata a los 800 ms y se dice por qué.
    let t = std::time::Instant::now();
    r.send(Command::Connect { url: "sftp://hang/".into() });
    let ev = r.wait("MountFailed", |e| matches!(e, Event::MountFailed { url: Some(u), .. } if u.contains("hang")));
    assert!(t.elapsed() < Duration::from_secs(8));
    assert!(matches!(&ev, Event::MountFailed { err, .. } if err.contains("timed out")), "{ev:?}");

    // Direcciones peligrosas o mal formadas: ni se ejecuta gio.
    for bad in ["admin:///etc", "file:///etc/passwd", "--help", "smb://a b/c", "nas"] {
        r.send(Command::Connect { url: bad.into() });
        r.wait("MountFailed", |e| matches!(e, Event::MountFailed { .. }));
    }
    let log = std::fs::read_to_string(dir.join("gio.log")).unwrap_or_default();
    assert!(!log.contains("admin") && !log.contains("passwd") && !log.contains("--help"), "{log}");

    // Desmontar y expulsar pasan por gio.
    r.drain();
    let net = r.latest.iter().find(|x| x.kind == DeviceKind::Network).expect("el servidor").clone();
    r.send(Command::Unmount(net.id));
    r.send(Command::Eject(phone.id));
    r.wait("aviso de retirar", |e| matches!(e, Event::Notice { text, .. } if text.contains("Pixel 8")));
    let log = std::fs::read_to_string(dir.join("gio.log")).unwrap();
    assert!(log.contains("mount -u sftp://usuario@pi/"), "{log}");
    assert!(log.contains("mount -e mtp://[usb:001,004]/"), "{log}");
    r.svc.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn avisa_si_falta_gvfs_mtp_una_sola_vez() {
    let bus = PrivateBus::new("mtp");
    let dir = tmp("vacio");
    let mut cfg = cfg_for(&bus, vec![dir.clone()]);
    cfg.warn_missing_mtp = true;
    cfg.system_bus = BusSpec::Disabled;
    cfg.session_bus = BusSpec::Disabled;
    let mut r = Rig::new(cfg);
    r.send(Command::RefreshDevices);
    let n = r.wait("el aviso", |e| matches!(e, Event::Notice { .. }));
    match n {
        Event::Notice { level, text } => {
            assert_eq!(level, NoticeLevel::Warning);
            assert!(text.contains("gvfs-mtp") && text.contains("pacman"), "{text}");
        }
        _ => unreachable!(),
    }
    r.send(Command::RefreshDevices);
    let rest = r.quiet();
    assert!(!rest.iter().any(|e| matches!(e, Event::Notice { .. })), "no se repite: {rest:?}");

    // Conectar a un teléfono sin backend dice qué instalar y no ejecuta nada.
    r.send(Command::Connect { url: "mtp://[usb:001,002]/".into() });
    let ev = r.wait("MountFailed", |e| matches!(e, Event::MountFailed { .. }));
    assert!(matches!(&ev, Event::MountFailed { err, .. } if err.contains("gvfs-mtp")));
    r.svc.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sin_udisks_avisa_y_no_se_cae() {
    let bus = PrivateBus::new("sinudisks");
    let mut r = Rig::new(cfg_for(&bus, vec![]));
    r.send(Command::RefreshDevices);
    let n = r.wait("aviso", |e| matches!(e, Event::Notice { .. }));
    assert!(matches!(n, Event::Notice { text, .. } if text.contains("udisks2")));
    r.devices_where("lista vacía", |d| d.is_empty());
    // Mount de algo que no existe: error, no pánico.
    r.send(Command::Mount(DeviceId(7)));
    let ev = r.wait("MountFailed", |e| matches!(e, Event::MountFailed { .. }));
    assert!(matches!(ev, Event::MountFailed { needs_password: false, .. }));
    r.svc.shutdown();
}

#[test]
fn shutdown_termina_los_hilos_rapido() {
    let bus = PrivateBus::new("shutdown");
    let _u = FakeUdisks::start(&bus.addr);
    let _g = FakeGvfs::start(&bus.addr);
    let mut r = Rig::new(cfg_for(&bus, vec![]));
    r.send(Command::RefreshDevices);
    r.devices_where("lista", |d| !d.is_empty());
    let t = std::time::Instant::now();
    r.svc.shutdown();
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    assert!(r.svc.shared.threads.lock().unwrap().is_empty(), "quedaron hilos vivos");
}

#[test]
fn el_router_lo_reparte() {
    let bus = PrivateBus::new("router");
    let _u = FakeUdisks::start(&bus.addr);
    let (sink, got) = EventSink::collecting();
    let mut router = Router::new();
    router.add(DevicesService::with_config(cfg_for(&bus, vec![])));
    assert!(router.route(Command::RefreshDevices, &sink).is_none());
    assert!(router.route(Command::Connect { url: "x".into() }, &sink).is_none());
    let end = std::time::Instant::now() + T;
    while !got.lock().unwrap().iter().any(|e| matches!(e, Event::DevicesChanged(d) if !d.is_empty())) {
        assert!(std::time::Instant::now() < end, "sin DevicesChanged");
        std::thread::sleep(Duration::from_millis(10));
    }
    router.shutdown();
}

// ---------------------------------------------------------------------------------------
// Sistema real
// ---------------------------------------------------------------------------------------

/// SOLO LECTURA: lista los discos reales. No monta, no desmonta, no escribe nada. Se omite
/// si esta máquina no tiene udisks2 en el bus del sistema.
#[test]
fn lista_real_de_solo_lectura() {
    let cfg = DevicesConfig { session_bus: BusSpec::Disabled, warn_missing_mtp: false, ..DevicesConfig::default() };
    let mut r = Rig::new(cfg);
    r.send(Command::RefreshDevices);
    let end = std::time::Instant::now() + T;
    let list = loop {
        let left = end.saturating_duration_since(std::time::Instant::now());
        match r.rx.recv_timeout(left) {
            Ok(Event::DevicesChanged(d)) if !d.is_empty() => break d,
            Ok(Event::Notice { text, .. }) if text.contains("udisks2") => {
                eprintln!("omitido: {text}");
                r.svc.shutdown();
                return;
            }
            Ok(_) => {}
            Err(_) => panic!("udisks2 real no respondió"),
        }
    };
    for d in &list {
        eprintln!(
            "  {:?} {:<28} montaje={:?} libre={:?} cifrado={} extraíble={}",
            d.kind, d.label, d.mount, d.free, d.encrypted, d.can_eject
        );
    }
    // Todo montado tiene su espacio libre medido; nada montado en / se ofrece desmontar.
    for d in &list {
        if let Some(m) = &d.mount {
            assert!(d.free.is_some(), "{m:?} sin espacio libre");
            if m == Path::new("/") {
                assert!(!d.can_unmount);
            }
        }
    }
    // Las listas siguientes son idénticas y los ids no cambian (nada se movió).
    r.send(Command::RefreshDevices);
    let again = r.devices_where("segunda lectura", |_| true);
    assert_eq!(again.len(), list.len());
    r.svc.shutdown();
}

/// Ciclo completo con un loop real. Toca el udisks2 del sistema: `--ignored`.
///
/// Si polkit pide autorización (no hay quien la dé) se omite sin insistir.
#[test]
#[ignore = "toca el udisks2 real: crea, monta y borra un loop"]
fn loop_real_monta_desmonta_y_borra() {
    use std::process::Command as P;
    let dir = tmp("loop");
    let img = dir.join("t.img");
    let ok = |c: &mut P| {
        c.output()
            .map(|o| {
                (
                    o.status.success(),
                    String::from_utf8_lossy(&o.stdout).into_owned(),
                    String::from_utf8_lossy(&o.stderr).into_owned(),
                )
            })
            .unwrap()
    };
    assert!(ok(P::new("truncate").args(["-s", "16M"]).arg(&img)).0);
    assert!(ok(P::new("mkfs.ext4").args(["-q", "-F"]).arg(&img)).0);
    let (done, out, err) = ok(P::new("udisksctl").args(["loop-setup", "--no-user-interaction", "-f"]).arg(&img));
    if !done {
        eprintln!("omitido: udisksctl pide autorización: {err}");
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    // «Mapped file … as /dev/loop3.»
    let dev = out.trim().rsplit(' ').next().unwrap().trim_end_matches('.').to_owned();
    let cleanup = |dev: &str| {
        let _ = P::new("udisksctl").args(["unmount", "--no-user-interaction", "-b", dev]).output();
        let _ = P::new("udisksctl").args(["loop-delete", "--no-user-interaction", "-b", dev]).output();
        let _ = std::fs::remove_dir_all(&dir);
    };
    let mut r =
        Rig::new(DevicesConfig { session_bus: BusSpec::Disabled, warn_missing_mtp: false, ..Default::default() });
    r.send(Command::RefreshDevices);
    let name = dev.rsplit('/').next().unwrap().to_owned();
    let d = r.devices_where("el loop", |d| d.iter().any(|x| x.label.contains(&name) || x.label.is_empty()));
    let me = d.iter().find(|x| x.label.contains(&name)).cloned();
    let Some(me) = me else {
        cleanup(&dev);
        panic!("no apareció {name} en {d:#?}");
    };
    r.send(Command::Mount(me.id));
    let ev = r.wait("Mounted o fallo", |e| matches!(e, Event::Mounted { .. } | Event::MountFailed { .. }));
    eprintln!("{ev:?}");
    r.send(Command::Unmount(me.id));
    r.devices_where("desmontado", |d| d.iter().any(|x| x.id == me.id && x.mount.is_none()));
    cleanup(&dev);
    r.svc.shutdown();
}

/// Cero CPU en reposo: con el servicio arrancado y sin cambios, el proceso no gasta ni un
/// tick de reloj en 3 s. Se corre solo (`-- --ignored reposo`), porque mide el proceso entero y
/// los demás tests le meten ruido.
#[test]
#[ignore = "mide el proceso entero: correr solo"]
fn reposo_sin_cpu() {
    fn ticks() -> u64 {
        let s = std::fs::read_to_string("/proc/self/stat").unwrap();
        let after = &s[s.rfind(')').unwrap() + 2..];
        let f: Vec<&str> = after.split(' ').collect();
        // utime y stime son los campos 14 y 15 (índices 11 y 12 tras quitar pid y comm).
        f[11].parse::<u64>().unwrap() + f[12].parse::<u64>().unwrap()
    }
    let bus = PrivateBus::new("reposo");
    let _u = FakeUdisks::start(&bus.addr);
    let _g = FakeGvfs::start(&bus.addr);
    let mut r = Rig::new(cfg_for(&bus, vec![]));
    r.send(Command::RefreshDevices);
    r.devices_where("lista", |d| !d.is_empty());
    std::thread::sleep(Duration::from_millis(500));
    let t0 = ticks();
    std::thread::sleep(Duration::from_secs(3));
    let used = ticks() - t0;
    eprintln!("CPU en 3 s de reposo: {used} ticks (1 tick = 10 ms)");
    assert!(used <= 1, "{used} ticks en reposo");
    r.svc.shutdown();
}
