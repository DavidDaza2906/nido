//! # nido-devices
//!
//! Discos, particiones, cifrados, teléfonos, cámaras y red: udisks2 y gvfs por D-Bus.
//!
//! Implementa [`Service`] para el [`Router`](nido_core::Router). `handle` nunca bloquea: el
//! trabajo va a hilos propios y responde con eventos.
//!
//! - udisks2 con `zbus` (sin tokio): montar, desmontar, expulsar, LUKS con contraseña.
//! - gvfs para MTP/PTP/AFC y red (`smb`, `sftp`, `ftp`, `dav`, `nfs`): se monta bajo
//!   `/run/user/$UID/gvfs` y se navega como `Location::Local`.
//! - `DevicesChanged` al enchufar o desenchufar, sin que nadie lo pida.
//! - Si falta `gvfs-mtp` (hoy no está instalado), lo avisa una vez con `Event::Notice`.
//!
//! **Ola 0:** solo el esqueleto. W2-6 lo implementa sin tocar `nido-core`.

use nido_core::event::{Event, NoticeLevel};
use nido_core::{Command, EventSink, Service};

#[derive(Default)]
pub struct DevicesService {
    _private: (),
}

impl DevicesService {
    pub fn new() -> Self {
        Self::default()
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
        )
    }

    fn handle(&mut self, cmd: Command, out: &EventSink) {
        // Esqueleto: avisa en vez de entrar en pánico, para que el binario se pueda probar
        // entero mientras las olas avanzan.
        out.send(Event::Notice {
            level: NoticeLevel::Warning,
            text: format!("devices: todavía no implementado (W2-6): {cmd:?}"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esqueleto_no_entra_en_panico() {
        let mut s = DevicesService::new();
        let (sink, got) = EventSink::collecting();
        s.handle(Command::RefreshDevices, &sink);
        assert_eq!(got.lock().unwrap().len(), 1);
    }
}
