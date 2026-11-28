//! `dev.*`: montar, desbloquear, desmontar, expulsar y conectar a servidores.

use crate::common::*;
use crate::{act, act_if};
use nido_core::action::{ActionArgs, Ctx, Query, Registry};
use nido_core::command::{Command, Secret};
use nido_core::state::{Device, DeviceKind, Modal, State};

pub(crate) fn register(r: &mut Registry) {
    r.replace(act_if("dev.mount", "Montar", "media-mount", mount, mount_ok));
    r.replace(act_if("dev.unlock", "Desbloquear", "unlock", unlock, unlock_ok).hidden_from_palette());
    r.replace(act_if("dev.unmount", "Desmontar", "media-eject", unmount, unmount_ok));
    r.replace(act_if("dev.eject", "Expulsar", "media-eject", eject, eject_ok));
    r.replace(act("dev.connect", "Conectar a un servidor…", "network-server", connect));
}

fn device<'a>(st: &'a State, args: &ActionArgs) -> Option<&'a Device> {
    let id = args.device()?;
    st.devices.iter().find(|d| d.id == id)
}

fn mount_ok(q: &Query) -> bool {
    device(q.state, q.args).is_some_and(|d| d.mount.is_none())
}

fn unlock_ok(q: &Query) -> bool {
    device(q.state, q.args).is_some_and(|d| d.encrypted && d.locked)
}

fn unmount_ok(q: &Query) -> bool {
    device(q.state, q.args).is_some_and(|d| d.mount.is_some() && d.can_unmount)
}

fn eject_ok(q: &Query) -> bool {
    device(q.state, q.args).is_some_and(|d| d.can_eject)
}

fn dev_id(args: &ActionArgs, id: &'static str) -> Result<nido_core::DeviceId, nido_core::ActionError> {
    args.device().ok_or_else(|| bad(id, "device", "falta el dispositivo"))
}

/// Monta. Una dirección de red guardada como dispositivo se conecta por su URL. Si es un disco
/// cifrado y bloqueado, el servicio responde `MountFailed { needs_password }` y el estado abre
/// el diálogo de contraseña.
fn mount(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let id = dev_id(args, "dev.mount")?;
    let url = device(ctx.state, args).and_then(|d| (d.kind == DeviceKind::Network).then(|| d.url.clone()).flatten());
    ctx.send(match url {
        Some(url) => Command::Connect { url },
        None => Command::Mount(id),
    });
    Ok(())
}

/// Desbloquea un disco cifrado con `passphrase`. El diálogo de contraseña se queda abierto
/// hasta que llega `Mounted` (lo cierra) o `MountFailed` (muestra el error).
fn unlock(ctx: &mut Ctx, args: &ActionArgs) -> R {
    let device = dev_id(args, "dev.unlock")?;
    let pass = args.str("passphrase").ok_or_else(|| bad("dev.unlock", "passphrase", "falta la contraseña"))?;
    ctx.send(Command::Unlock { device, passphrase: Secret(pass.to_string()) });
    Ok(())
}

fn unmount(ctx: &mut Ctx, args: &ActionArgs) -> R {
    ctx.send(Command::Unmount(dev_id(args, "dev.unmount")?));
    Ok(())
}

fn eject(ctx: &mut Ctx, args: &ActionArgs) -> R {
    ctx.send(Command::Eject(dev_id(args, "dev.eject")?));
    Ok(())
}

/// Con `url` conecta; sin ella abre el diálogo "Conectar a un servidor".
fn connect(ctx: &mut Ctx, args: &ActionArgs) -> R {
    match args.str("url").map(str::trim) {
        Some(url) if !url.is_empty() => {
            if !url.contains("://") {
                return Err(bad("dev.connect", "url", "debe tener la forma esquema://servidor/ruta"));
            }
            let wid = ctx.window;
            if let Some(w) = ctx.state.window_mut(wid) {
                w.modals.retain(|m| !matches!(m, Modal::ConnectServer));
            }
            ctx.send(Command::Connect { url: url.to_string() });
        }
        Some(_) => return Err(bad("dev.connect", "url", "la dirección está vacía")),
        None => {
            let wid = ctx.window;
            if let Some(w) = ctx.state.window_mut(wid) {
                push_modal(w, Modal::ConnectServer);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use nido_core::ActionError;
    use nido_core::ids::DeviceId;

    fn dev(id: u64, kind: DeviceKind) -> Device {
        Device {
            id: DeviceId(id),
            label: format!("d{id}"),
            kind,
            mount: None,
            encrypted: false,
            locked: false,
            can_unmount: true,
            can_eject: true,
            size: None,
            free: None,
            icon: None,
            url: None,
        }
    }

    fn arg(id: u64) -> ActionArgs {
        ActionArgs::new().with("device", ActionArgs::id_value(id))
    }

    fn fx() -> Fx {
        let mut f = Fx::new("/p", &[]);
        let mut montado = dev(2, DeviceKind::Disk);
        montado.mount = Some("/run/media/d2".into());
        let mut cifrado = dev(3, DeviceKind::Usb);
        cifrado.encrypted = true;
        cifrado.locked = true;
        let mut red = dev(4, DeviceKind::Network);
        red.url = Some("smb://srv/x".into());
        f.s.devices = vec![dev(1, DeviceKind::Usb), montado, cifrado, red];
        f
    }

    #[test]
    fn mount_solo_si_no_esta_montado() {
        let mut f = fx();
        assert!(f.enabled("dev.mount", &arg(1)));
        assert!(!f.enabled("dev.mount", &arg(2)), "ya está montado");
        assert!(!f.enabled("dev.mount", &arg(99)), "no existe");
        assert!(!f.enabled("dev.mount", &none()));
        f.ok("dev.mount", arg(1));
        assert_eq!(f.take(), vec![Command::Mount(DeviceId(1))]);
        assert!(matches!(f.run("dev.mount", arg(2)), Err(ActionError::Disabled(_))));
        assert!(f.take().is_empty());
    }

    #[test]
    fn mount_de_red_conecta_por_url() {
        let mut f = fx();
        f.ok("dev.mount", arg(4));
        assert_eq!(f.take(), vec![Command::Connect { url: "smb://srv/x".into() }]);
    }

    #[test]
    fn mount_de_cifrado_manda_mount_y_el_estado_pide_contrasena() {
        let mut f = fx();
        f.ok("dev.mount", arg(3));
        assert_eq!(f.take(), vec![Command::Mount(DeviceId(3))]);
        f.s.apply(&nido_core::Event::MountFailed {
            device: Some(DeviceId(3)),
            url: None,
            err: "falta contraseña".into(),
            needs_password: true,
        });
        assert!(
            matches!(&f.s.window(f.win).unwrap().modals[..], [Modal::Password { device, .. }] if *device == DeviceId(3))
        );
    }

    #[test]
    fn unlock_manda_la_contrasena_sin_mostrarla() {
        let mut f = fx();
        assert!(f.enabled("dev.unlock", &arg(3)));
        assert!(!f.enabled("dev.unlock", &arg(1)), "no está cifrado");
        f.ok("dev.unlock", arg(3).with("passphrase", "secreta"));
        let c = f.take();
        assert_eq!(c, vec![Command::Unlock { device: DeviceId(3), passphrase: Secret("secreta".into()) }]);
        assert!(!format!("{c:?}").contains("secreta"), "Debug no imprime la contraseña");
        assert!(matches!(f.run("dev.unlock", arg(3)), Err(ActionError::BadArgs { .. })));
    }

    #[test]
    fn unmount_y_eject() {
        let mut f = fx();
        assert!(f.enabled("dev.unmount", &arg(2)));
        assert!(!f.enabled("dev.unmount", &arg(1)), "no está montado");
        f.ok("dev.unmount", arg(2));
        assert_eq!(f.take(), vec![Command::Unmount(DeviceId(2))]);
        f.s.devices[1].can_unmount = false;
        assert!(!f.enabled("dev.unmount", &arg(2)));
        assert!(f.enabled("dev.eject", &arg(1)));
        f.ok("dev.eject", arg(1));
        assert_eq!(f.take(), vec![Command::Eject(DeviceId(1))]);
        f.s.devices[0].can_eject = false;
        assert!(!f.enabled("dev.eject", &arg(1)));
    }

    #[test]
    fn connect_con_url_o_con_dialogo() {
        let mut f = fx();
        f.ok("dev.connect", none());
        assert_eq!(f.s.window(f.win).unwrap().modals, vec![Modal::ConnectServer]);
        assert!(f.take().is_empty());
        f.ok("dev.connect", none());
        assert_eq!(f.s.window(f.win).unwrap().modals.len(), 1, "no se apila dos veces");
        f.ok("dev.connect", ActionArgs::new().with("url", "  sftp://h/x "));
        assert_eq!(f.take(), vec![Command::Connect { url: "sftp://h/x".into() }]);
        assert!(f.s.window(f.win).unwrap().modals.is_empty());
        for malo in ["", "sin-esquema"] {
            assert!(matches!(
                f.run("dev.connect", ActionArgs::new().with("url", malo)),
                Err(ActionError::BadArgs { .. })
            ));
        }
    }
}
