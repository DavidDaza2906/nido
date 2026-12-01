//! udisks2: listar, montar, desbloquear, desmontar, expulsar y vigilar los cambios.
//!
//! Todo corre en hilos propios (`handle` solo los lanza). Los cambios llegan como señales
//! D-Bus (`InterfacesAdded`/`InterfacesRemoved`/`PropertiesChanged`): el hilo vigilante duerme
//! en el socket y no hace nada hasta que udisks2 dice algo.

use crate::Shared;
use crate::bus::{call, describe, next, signal_rule, signals};
use crate::model::{
    self, ENCRYPTED, FILESYSTEM, Managed, blocks_of_drive, cleartext_of, drive_can_eject, drive_of, fs_block, get_bool,
    is_critical_mount, is_encrypted, mount_of,
};
use nido_core::DeviceId;
use nido_core::event::{Event, EventSink, NoticeLevel};
use nido_core::i18n::{fill, tr};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use zbus::wire::{OwnedObjectPath, Variant};

pub(crate) const SERVICE: &str = "org.freedesktop.UDisks2";
pub(crate) const ROOT: &str = "/org/freedesktop/UDisks2";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

type Opts = HashMap<String, Variant<'static>>;

/// Errores de udisks2 que NO significan "contraseña incorrecta".
fn is_authorization_or_busy(code: &str) -> bool {
    matches!(
        code,
        "NotAuthorized"
            | "NotAuthorizedCanObtain"
            | "NotAuthorizedDismissed"
            | "Cancelled"
            | "DeviceBusy"
            | "NotSupported"
            | "ServiceUnknown"
            | "NoReply"
            | "fdo"
            | "zbus"
    )
}

/// Un texto para el usuario a partir del error de udisks2.
fn friendly(code: &str, text: &str) -> String {
    match code {
        "NotAuthorized" | "NotAuthorizedCanObtain" | "NotAuthorizedDismissed" => {
            tr("you are not authorized (polkit) for this operation").to_owned()
        }
        "DeviceBusy" => tr("the device is busy; close whatever is using it and try again").to_owned(),
        "Cancelled" => tr("operation cancelled").to_owned(),
        _ => text.to_owned(),
    }
}

impl Shared {
    // -----------------------------------------------------------------------------------
    // Lectura
    // -----------------------------------------------------------------------------------

    pub(crate) fn fetch_managed(&self) -> Result<Managed, String> {
        let conn = self.system.get()?;
        zbus::block_on(async {
            let m = call(&conn, SERVICE, ROOT, OBJECT_MANAGER, "GetManagedObjects", &()).await?;
            m.body().deserialize::<Managed>()
        })
        .map_err(|e| {
            let (c, t) = describe(&e);
            friendly(&c, &t)
        })
    }

    /// Vuelve a leer udisks2 y publica la lista si cambió (o siempre, con `force`).
    pub(crate) fn refresh_udisks(&self, out: &EventSink, force: bool) -> Result<(), String> {
        let _g = self.refresh_lock.lock().unwrap_or_else(|e| e.into_inner());
        let managed = self.fetch_managed()?;
        let items = model::build(&managed, &mut |k| self.id_for(k), true);
        self.st().udisks = items;
        self.publish(out, force);
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // Montar / desbloquear
    // -----------------------------------------------------------------------------------

    fn mount_failed(&self, out: &EventSink, id: DeviceId, err: String, needs_password: bool) {
        out.send(Event::MountFailed { device: Some(id), url: None, err, needs_password });
    }

    /// Monta (y si hace falta y hay contraseña, desbloquea primero).
    pub(crate) fn udisks_mount(&self, out: &EventSink, id: DeviceId, path: &str, passphrase: Option<&str>) {
        let managed = match self.fetch_managed() {
            Ok(m) => m,
            Err(e) => return self.mount_failed(out, id, e, false),
        };
        let conn = match self.system.get() {
            Ok(c) => c,
            Err(e) => return self.mount_failed(out, id, e, false),
        };

        let mut fs = fs_block(&managed, path);
        if is_encrypted(&managed, path) && fs.is_none() {
            let Some(pass) = passphrase else {
                return self.mount_failed(out, id, tr("the drive is encrypted: a password is needed").into(), true);
            };
            let res = zbus::block_on(async {
                let m = call(&conn, SERVICE, path, ENCRYPTED, "Unlock", &(pass, Opts::new())).await?;
                m.body().deserialize::<OwnedObjectPath>()
            });
            match res {
                Ok(clear) => fs = Some(clear.as_str().to_owned()),
                Err(e) => {
                    let (code, text) = describe(&e);
                    // Cualquier otro fallo al desbloquear es, en la práctica, contraseña
                    // incorrecta (udisks2 responde `Failed: …Operation not permitted`).
                    let wrong = !is_authorization_or_busy(&code);
                    let err = if wrong { tr("wrong password").to_owned() } else { friendly(&code, &text) };
                    return self.mount_failed(out, id, err, wrong);
                }
            }
        }
        let Some(fs) = fs else {
            return self.mount_failed(out, id, tr("it has no file system").into(), false);
        };

        let res = zbus::block_on(async {
            let m = call(&conn, SERVICE, &fs, FILESYSTEM, "Mount", &(Opts::new(),)).await?;
            m.body().deserialize::<String>()
        });
        let at = match res {
            Ok(p) => PathBuf::from(p),
            Err(e) => {
                let (code, text) = describe(&e);
                if code == "AlreadyMounted" {
                    // Alguien lo montó antes: se informa del punto de montaje que ya tiene.
                    match self.fetch_managed().ok().and_then(|m| mount_of(&m, &fs)) {
                        Some(p) => p,
                        None => return self.mount_failed(out, id, friendly(&code, &text), false),
                    }
                } else {
                    return self.mount_failed(out, id, friendly(&code, &text), false);
                }
            }
        };
        out.send(Event::Mounted { device: Some(id), url: None, at });
        let _ = self.refresh_udisks(out, false);
    }

    // -----------------------------------------------------------------------------------
    // Desmontar / expulsar
    // -----------------------------------------------------------------------------------

    /// Desmonta el bloque `fs` si está montado.
    fn unmount_fs(&self, conn: &zbus::Connection, fs: &str) -> Result<(), String> {
        let res =
            zbus::block_on(async { call(conn, SERVICE, fs, FILESYSTEM, "Unmount", &(Opts::new(),)).await.map(|_| ()) });
        match res {
            Ok(()) => Ok(()),
            Err(e) => {
                let (code, text) = describe(&e);
                if code == "NotMounted" { Ok(()) } else { Err(friendly(&code, &text)) }
            }
        }
    }

    fn lock_container(&self, conn: &zbus::Connection, container: &str) -> Result<(), String> {
        let res = zbus::block_on(async {
            call(conn, SERVICE, container, ENCRYPTED, "Lock", &(Opts::new(),)).await.map(|_| ())
        });
        res.map_err(|e| {
            let (c, t) = describe(&e);
            friendly(&c, &t)
        })
    }

    fn label_of(&self, id: DeviceId) -> String {
        let st = self.st();
        st.udisks
            .iter()
            .chain(st.gvfs.iter())
            .find(|i| i.device.id == id)
            .map(|i| i.device.label.clone())
            .unwrap_or_else(|| "dispositivo".to_owned())
    }

    pub(crate) fn udisks_unmount(&self, out: &EventSink, id: DeviceId, path: &str) {
        let label = self.label_of(id);
        let fail = |e: String| {
            out.send(Event::Notice {
                level: NoticeLevel::Error,
                text: fill(tr("Could not unmount “{label}”: {e}"), &[("label", &label), ("e", &e.to_string())]),
            })
        };
        let (managed, conn) = match (self.fetch_managed(), self.system.get()) {
            (Ok(m), Ok(c)) => (m, c),
            (Err(e), _) | (_, Err(e)) => return fail(e),
        };
        // Lo mismo que `can_unmount`, pero con datos frescos: nunca se desmonta un montaje del
        // sistema (/, /boot, /home…) aunque llegue el comando.
        if let Some(fs) = fs_block(&managed, path)
            && mount_of(&managed, &fs).is_some_and(|m| is_critical_mount(&m))
        {
            return fail(tr("it is a system mount").into());
        }
        if let Some(fs) = fs_block(&managed, path)
            && mount_of(&managed, &fs).is_some()
            && let Err(e) = self.unmount_fs(&conn, &fs)
        {
            return fail(e);
        }
        if is_encrypted(&managed, path)
            && cleartext_of(&managed, path).is_some()
            && let Err(e) = self.lock_container(&conn, path)
        {
            return fail(e);
        }
        let _ = self.refresh_udisks(out, false);
    }

    pub(crate) fn udisks_eject(&self, out: &EventSink, id: DeviceId, path: &str) {
        let label = self.label_of(id);
        let fail = |e: String| {
            out.send(Event::Notice {
                level: NoticeLevel::Error,
                text: fill(tr("Could not eject “{label}”: {e}"), &[("label", &label), ("e", &e.to_string())]),
            })
        };
        let (managed, conn) = match (self.fetch_managed(), self.system.get()) {
            (Ok(m), Ok(c)) => (m, c),
            (Err(e), _) | (_, Err(e)) => return fail(e),
        };
        let Some(drive) = drive_of(&managed, path) else {
            return fail(tr("this drive cannot be ejected").into());
        };
        // Lo mismo que `can_eject`, con datos frescos: un disco interno no se expulsa (y no se
        // desmontan sus particiones del sistema).
        let props = managed.iter().find(|(p, _)| p.as_str() == drive).and_then(|(_, i)| i.get(model::DRIVE));
        if !props.is_some_and(drive_can_eject) {
            return fail(tr("the drive is not removable").into());
        }
        let blocks = blocks_of_drive(&managed, &drive);
        if blocks.iter().any(|b| mount_of(&managed, b).is_some_and(|m| is_critical_mount(&m))) {
            return fail(tr("the drive has system mounts").into());
        }
        // 1. Desmontar todo lo montado de esa unidad (los bloques en claro primero).
        for b in &blocks {
            if mount_of(&managed, b).is_some()
                && let Err(e) = self.unmount_fs(&conn, b)
            {
                return fail(e);
            }
        }
        // 2. Volver a cerrar los contenedores LUKS.
        for b in &blocks {
            if is_encrypted(&managed, b)
                && cleartext_of(&managed, b).is_some()
                && let Err(e) = self.lock_container(&conn, b)
            {
                return fail(e);
            }
        }
        // 3. Expulsar o apagar la unidad.
        let ejectable = props.is_some_and(|p| get_bool(p, "Ejectable"));
        let can_power_off = props.is_some_and(|p| get_bool(p, "CanPowerOff"));
        let member = if ejectable {
            "Eject"
        } else if can_power_off {
            "PowerOff"
        } else {
            return fail(tr("the drive does not support ejecting").into());
        };
        let res = zbus::block_on(async {
            call(&conn, SERVICE, &drive, model::DRIVE, member, &(Opts::new(),)).await.map(|_| ())
        });
        match res {
            Ok(()) => out.send(Event::Notice {
                level: NoticeLevel::Info,
                text: fill(tr("“{label}” can now be safely removed"), &[("label", &label)]),
            }),
            Err(e) => {
                let (c, t) = describe(&e);
                fail(friendly(&c, &t));
            }
        }
        let _ = self.refresh_udisks(out, false);
    }
}

/// ¿Esta señal puede cambiar la lista?
fn relevant(msg: &zbus::Message) -> bool {
    let h = msg.header();
    let (Some(iface), Some(member), Some(path)) = (h.interface(), h.member(), h.path()) else {
        return false;
    };
    if path.as_str().starts_with("/org/freedesktop/UDisks2/jobs/") {
        return false;
    }
    match (iface.as_str(), member.as_str()) {
        (OBJECT_MANAGER, "InterfacesAdded" | "InterfacesRemoved") => {
            // Los trabajos de udisks2 también se anuncian aquí; la ruta va en el cuerpo.
            let body = msg.body();
            let path = if member.as_str() == "InterfacesAdded" {
                body.deserialize::<(OwnedObjectPath, HashMap<String, HashMap<String, Variant<'_>>>)>().map(|(p, _)| p)
            } else {
                body.deserialize::<(OwnedObjectPath, Vec<String>)>().map(|(p, _)| p)
            };
            match path {
                Ok(p) => !p.as_str().starts_with("/org/freedesktop/UDisks2/jobs/"),
                Err(_) => true,
            }
        }
        (PROPERTIES, "PropertiesChanged") => {
            // `Drive.Ata` (SMART) cambia a menudo y no afecta a la lista.
            let body = msg.body();
            match body.deserialize::<(String, HashMap<String, Variant<'_>>, Vec<String>)>() {
                Ok((i, _, _)) => matches!(
                    i.as_str(),
                    "org.freedesktop.UDisks2.Filesystem"
                        | "org.freedesktop.UDisks2.Block"
                        | "org.freedesktop.UDisks2.Encrypted"
                        | "org.freedesktop.UDisks2.Drive"
                        | "org.freedesktop.UDisks2.Partition"
                        | "org.freedesktop.UDisks2.Loop"
                ),
                Err(_) => true,
            }
        }
        _ => false,
    }
}

/// Hilo vigilante: lee la lista una vez y después duerme hasta que udisks2 emita una señal.
pub(crate) fn watch(shared: Arc<Shared>, out: EventSink) {
    let conn = match shared.system.get() {
        Ok(c) => c,
        Err(e) => {
            shared.unavailable(&out, "udisks", &fill(tr("udisks2 is not available: {e}"), &[("e", &e.to_string())]));
            shared.publish(&out, true);
            return;
        }
    };
    // Primero la suscripción y después la lectura, para no perder lo que pase entre medias.
    let rule = match signal_rule().sender(SERVICE).path_namespace(ROOT).build() {
        Ok(r) => r,
        Err(e) => {
            log::warn!("regla de señales de udisks2 inválida: {e}");
            return;
        }
    };
    let mut stream = match zbus::block_on(signals(&conn, rule)) {
        Ok(s) => s,
        Err(e) => {
            shared.unavailable(&out, "udisks", &fill(tr("could not watch udisks2: {e}"), &[("e", &e.to_string())]));
            return;
        }
    };
    if let Err(e) = shared.refresh_udisks(&out, true) {
        shared.unavailable(&out, "udisks", &fill(tr("udisks2 is not available: {e}"), &[("e", &e.to_string())]));
        shared.publish(&out, true);
    }
    // Un `block_on` por mensaje: las relecturas hacen su propio `block_on` y no se pueden anidar.
    while let Some(msg) = zbus::block_on(next(&mut stream)) {
        if shared.stopped() {
            break;
        }
        let Ok(msg) = msg else { continue };
        if relevant(&msg)
            && let Err(e) = shared.refresh_udisks(&out, false)
        {
            log::debug!("devices: no se pudo releer udisks2: {e}");
        }
    }
    log::debug!("devices: fin del vigilante de udisks2");
}
