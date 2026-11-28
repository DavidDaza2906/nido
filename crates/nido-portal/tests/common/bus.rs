//! Un `dbus-daemon` privado para los tests: socket y configuración en un directorio temporal
//! propio, sin directorios de servicios (no activa nada) y sin tocar el bus de sesión real.
//! El proceso muere al soltar el `PrivateBus`.

#![allow(dead_code)]

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

pub struct PrivateBus {
    child: Child,
    dir: PathBuf,
    pub address: String,
}

impl PrivateBus {
    pub fn new() -> PrivateBus {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("nido-portal-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("crear directorio temporal");
        let conf = dir.join("bus.conf");
        std::fs::write(
            &conf,
            format!(
                r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={}/bus</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow user="*"/>
    <allow own="*"/>
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
  </policy>
</busconfig>
"#,
                dir.display()
            ),
        )
        .expect("escribir bus.conf");
        let mut child = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", conf.display()))
            .arg("--nofork")
            .arg("--print-address=1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("lanzar dbus-daemon (¿está instalado?)");
        let mut line = String::new();
        let out = child.stdout.take().expect("stdout del daemon");
        BufReader::new(out).read_line(&mut line).expect("leer la dirección del bus");
        let address = line.trim().to_string();
        assert!(address.starts_with("unix:"), "dirección rara: {address:?}");
        PrivateBus { child, dir, address }
    }

    /// `gdbus` apuntando a este bus (y solo a este).
    pub fn gdbus(&self) -> Command {
        let mut c = Command::new("gdbus");
        c.env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .env_remove("DBUS_SYSTEM_BUS_ADDRESS")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }
}

impl PrivateBus {
    /// Mata el `dbus-daemon` ya (como si el bus de sesión se cayera).
    pub fn matar(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Un proceso hijo que se mata si el test falla antes de esperarlo.
pub struct Kid(pub Option<Child>);

impl Kid {
    /// Espera la salida: `(éxito, stdout, stderr)`.
    pub fn output(mut self) -> (bool, String, String) {
        let c = self.0.take().expect("ya esperado");
        let o = c.wait_with_output().expect("esperar gdbus");
        (
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).into_owned(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )
    }
}

impl Drop for Kid {
    fn drop(&mut self) {
        if let Some(c) = &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
