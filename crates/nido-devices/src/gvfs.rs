//! gvfs: montajes de red y de teléfonos/cámaras (MTP, PTP, AFC).
//!
//! - **Leer** los montajes: `org.gtk.vfs.MountTracker.ListMounts2` en el bus de sesión, más sus
//!   señales `Mounted`/`Unmounted`. Cada montaje trae su ruta FUSE (`/run/user/$UID/gvfs/…`),
//!   que se navega como un directorio local.
//! - **Montar y desmontar**: se delega en `gio mount`, que ya sabe hablar con cada backend. Desde
//!   D-Bus habría que implementar el objeto `MountOperation` (contraseñas, certificados), que
//!   no aporta nada aquí.
//! - **Avisar** cuando falta un backend (`gvfs-mtp`, `gvfs-smb`…): sin él los dispositivos
//!   simplemente no aparecen y el usuario no sabe por qué.

use crate::model::{Item, Target, bytes_of, path_from_bytes};
use nido_core::DeviceId;
use nido_core::i18n::{fill, tr};
use nido_core::state::{Device, DeviceKind};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use zbus::wire::{OwnedObjectPath, OwnedVariant};

pub(crate) const DAEMON: &str = "org.gtk.vfs.Daemon";
pub(crate) const TRACKER_PATH: &str = "/org/gtk/vfs/mounttracker";
pub(crate) const TRACKER_IFACE: &str = "org.gtk.vfs.MountTracker";

/// Un backend de gvfs que puede faltar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backend {
    /// Nombre corto: `mtp`, `smb`…
    pub name: &'static str,
    /// Paquete de Arch que lo trae.
    pub package: &'static str,
    /// Ejecutables que deben existir (en `/usr/lib` o `/usr/libexec`).
    pub binaries: &'static [&'static str],
    /// Para qué sirve, en una frase.
    pub purpose: &'static str,
}

pub const MTP: Backend = Backend {
    name: "mtp",
    package: "gvfs-mtp",
    binaries: &["gvfsd-mtp", "gvfs-mtp-volume-monitor"],
    purpose: "Android phones and MTP players",
};
pub const SMB: Backend = Backend {
    name: "smb",
    package: "gvfs-smb",
    binaries: &["gvfsd-smb", "gvfsd-smb-browse"],
    purpose: "Windows/Samba shared folders (smb://)",
};
pub const NFS: Backend =
    Backend { name: "nfs", package: "gvfs-nfs", binaries: &["gvfsd-nfs"], purpose: "NFS shares (nfs://)" };
pub const AFC: Backend = Backend {
    name: "afc",
    package: "gvfs-afc",
    binaries: &["gvfsd-afc", "gvfs-afc-volume-monitor"],
    purpose: "iPhones and iPads",
};
pub const GPHOTO2: Backend = Backend {
    name: "gphoto2",
    package: "gvfs-gphoto2",
    binaries: &["gvfsd-gphoto2", "gvfs-gphoto2-volume-monitor"],
    purpose: "cameras (PTP)",
};

/// El backend que atiende un esquema de URL, si hace falta uno aparte del núcleo de gvfs.
pub fn backend_for_scheme(scheme: &str) -> Option<Backend> {
    match scheme {
        "mtp" => Some(MTP),
        "smb" => Some(SMB),
        "nfs" => Some(NFS),
        "afc" => Some(AFC),
        "gphoto2" => Some(GPHOTO2),
        _ => None,
    }
}

/// Directorios donde Arch instala los demonios de gvfs.
pub fn default_gvfs_dirs() -> Vec<PathBuf> {
    vec![PathBuf::from("/usr/lib"), PathBuf::from("/usr/libexec"), PathBuf::from("/usr/lib/gvfs")]
}

/// Si `b` está instalado en alguno de `dirs`.
pub fn backend_installed(b: &Backend, dirs: &[PathBuf]) -> bool {
    b.binaries.iter().all(|bin| dirs.iter().any(|d| d.join(bin).exists()))
}

/// El texto del aviso de que falta un backend.
pub fn missing_backend_notice(b: &Backend) -> String {
    fill(
        tr(
            "{pkg} is missing: without it {what} are not shown. Install it with “sudo pacman -S {pkg}” and connect again.",
        ),
        &[("pkg", b.package), ("what", tr(b.purpose))],
    )
}

/// Esquemas que `Connect` acepta. Todo lo demás (`file`, `admin`, `x-…`) se rechaza: `admin://`
/// pediría privilegios y `file://` no es un servidor.
const SCHEMES: &[&str] =
    &["smb", "sftp", "ssh", "ftp", "ftps", "dav", "davs", "webdav", "webdavs", "nfs", "mtp", "gphoto2", "afc", "afp"];

/// Separa y valida el esquema de una URL de servidor.
pub(crate) fn scheme_of(url: &str) -> Result<&str, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err(tr("the address is empty").into());
    }
    if url.starts_with('-') || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(tr("the address has invalid characters").into());
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(tr("the protocol is missing, for example smb://server/share").into());
    };
    let scheme = scheme.trim();
    if rest.is_empty() {
        return Err(tr("the server is missing").into());
    }
    if !SCHEMES.iter().any(|s| s.eq_ignore_ascii_case(scheme)) {
        return Err(fill(tr("unsupported protocol: {scheme}://"), &[("scheme", scheme)]));
    }
    Ok(scheme)
}

/// Quita la contraseña de `esquema://usuario:contraseña@host/…` para poder mostrar y registrar
/// la dirección sin filtrarla.
pub(crate) fn redact(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_owned() };
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (auth, tail) = rest.split_at(auth_end);
    let Some(at) = auth.rfind('@') else { return url.to_owned() };
    let (userinfo, host) = auth.split_at(at);
    let user = userinfo.split(':').next().unwrap_or("");
    format!("{scheme}://{user}{host}{tail}")
}

/// `(protocolo normalizado, servidor sin usuario, primer tramo de la ruta)` de una dirección,
/// para reconocer el montaje que gvfs creó aunque lo escriba distinto (`ssh://` → `sftp://`,
/// `webdav://` → `dav://`, mayúsculas en el servidor, subcarpetas).
pub(crate) fn mount_key(url: &str) -> Option<(String, String, Option<String>)> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = match scheme.to_ascii_lowercase().as_str() {
        "ssh" => "sftp".to_owned(),
        "webdav" => "dav".to_owned(),
        "webdavs" => "davs".to_owned(),
        s => s.to_owned(),
    };
    let (auth, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = auth.rsplit('@').next()?.to_ascii_lowercase();
    let first = path.split('/').find(|s| !s.is_empty()).map(str::to_owned);
    Some((scheme, host, first))
}

/// Se parece a un fallo de autenticación (`gio` con `LC_ALL=C`).
pub(crate) fn looks_like_auth_failure(stderr: &str) -> bool {
    let l = stderr.to_lowercase();
    ["password", "authentication", "access denied", "permission denied", "logon failure", "login"]
        .iter()
        .any(|k| l.contains(k))
}

// ---------------------------------------------------------------------------------------
// Lista de montajes
// ---------------------------------------------------------------------------------------

/// `(dbus_name, objeto, nombre, nombre_estable, content_types, icono, icono_simbólico,
///  codificación, visible, ruta_fuse, (prefijo, items), ubicación_por_defecto)`
pub(crate) type RawMount = (
    String,
    OwnedObjectPath,
    String,
    String,
    String,
    String,
    String,
    String,
    bool,
    Vec<u8>,
    (Vec<u8>, HashMap<String, OwnedVariant>),
    Vec<u8>,
);

/// Tipos de montaje internos de gvfs que no son dispositivos del usuario.
const VIRTUAL: &[&str] = &[
    "archive",
    "burn",
    "computer",
    "network",
    "recent",
    "trash",
    "localtest",
    "admin",
    "cdda",
    "file",
    "dns-sd",
    "http",
    "https",
    "metadata",
    "starred",
];

fn spec_str(items: &HashMap<String, OwnedVariant>, k: &str) -> Option<String> {
    let b = bytes_of(items.get(k)?)?;
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    let s = String::from_utf8_lossy(&b[..end]).into_owned();
    (!s.is_empty()).then_some(s)
}

/// Reconstruye la dirección de un montaje a partir de su especificación.
pub(crate) fn url_of(ty: &str, items: &HashMap<String, OwnedVariant>) -> Option<String> {
    let host = spec_str(items, "host");
    let user = spec_str(items, "user");
    let port = spec_str(items, "port");
    let share = spec_str(items, "share");
    let ssl = spec_str(items, "ssl").is_some_and(|v| v == "true");
    let auth = |h: &str| {
        let mut s = String::new();
        if let Some(u) = &user {
            s.push_str(u);
            s.push('@');
        }
        s.push_str(h);
        if let Some(p) = &port {
            s.push(':');
            s.push_str(p);
        }
        s
    };
    let (scheme, tail) = match ty {
        "smb-share" => ("smb", format!("/{}", share?)),
        "sftp" | "ssh" => ("sftp", "/".to_owned()),
        "ftp" => ("ftp", "/".to_owned()),
        "dav" => (if ssl { "davs" } else { "dav" }, "/".to_owned()),
        "nfs" => ("nfs", share.map(|s| format!("/{s}")).unwrap_or_else(|| "/".to_owned())),
        other => (other, "/".to_owned()),
    };
    let host = host?;
    Some(format!("{scheme}://{}{tail}", auth(&host)))
}

fn kind_of_type(ty: &str) -> DeviceKind {
    match ty {
        "mtp" | "afc" => DeviceKind::Phone,
        "gphoto2" => DeviceKind::Camera,
        _ => DeviceKind::Network,
    }
}

/// De la respuesta de `ListMounts2` a dispositivos.
pub(crate) fn build(raw: &[RawMount], id_for: &mut dyn FnMut(&str) -> DeviceId) -> Vec<Item> {
    let mut out = Vec::new();
    for m in raw {
        let (_, _, display, _, _, _, _, _, visible, fuse, (_, items), _) = m;
        if !visible {
            continue;
        }
        let Some(ty) = spec_str(items, "type") else { continue };
        if VIRTUAL.contains(&ty.as_str()) {
            continue;
        }
        let Some(url) = url_of(&ty, items) else { continue };
        let kind = kind_of_type(&ty);
        let phone_like = matches!(kind, DeviceKind::Phone | DeviceKind::Camera);
        let mount = path_from_bytes(fuse);
        out.push(Item {
            device: Device {
                id: id_for(&format!("gvfs:{url}")),
                label: if display.is_empty() { url.clone() } else { display.clone() },
                kind,
                mount,
                encrypted: false,
                locked: false,
                can_unmount: true,
                can_eject: phone_like,
                size: None,
                free: None,
                icon: Some(
                    match kind {
                        DeviceKind::Phone => "phone",
                        DeviceKind::Camera => "camera-photo",
                        _ => "folder-remote",
                    }
                    .to_owned(),
                ),
                url: Some(url.clone()),
            },
            target: Target::Gvfs(url),
        });
    }
    out.sort_by(|a, b| a.device.label.cmp(&b.device.label));
    out
}

// ---------------------------------------------------------------------------------------
// gio
// ---------------------------------------------------------------------------------------

/// Resultado de un `gio`.
#[derive(Debug)]
pub(crate) struct GioOutput {
    pub ok: bool,
    pub stderr: String,
}

/// Ejecuta `gio <args>` sin terminal, con el idioma fijo (los mensajes se analizan) y un límite
/// de tiempo. Si se pasa, mata el proceso.
pub(crate) fn run_gio(program: &Path, args: &[&str], limit: Duration) -> Result<GioOutput, String> {
    run_gio_with(program, args, limit, None)
}

/// Usuario y contraseña para contestar las preguntas de `gio mount` por su entrada estándar,
/// para que la contraseña nunca vaya en la línea de comandos (la ve cualquiera con `ps`).
pub(crate) struct Credentials {
    pub user: String,
    pub password: String,
}

/// Separa la contraseña de una dirección `proto://usuario:clave@servidor/…`: devuelve la
/// dirección sin la clave y las credenciales, o `None` si no trae contraseña.
pub(crate) fn split_password(url: &str) -> Option<(String, Credentials)> {
    let (_, rest) = url.split_once("://")?;
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let at = rest[..auth_end].rfind('@')?;
    let (user, password) = rest[..at].split_once(':')?;
    let user = percent_decode(user);
    let password = percent_decode(password);
    Some((redact(url), Credentials { user, password }))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Contesta una pregunta de `gio mount` (`User: `, `Domain [X]: `, `Password: `). `None` si
/// no es una pregunta conocida.
fn answer_for<'a>(prompt: &str, c: &'a Credentials) -> Option<&'a str> {
    let p = prompt.trim_end().to_ascii_lowercase();
    if p.ends_with("password:") {
        Some(&c.password)
    } else if p.starts_with("domain") {
        Some("")
    } else if p.starts_with("user") {
        Some(&c.user)
    } else {
        None
    }
}

/// Contesta las preguntas de `gio mount`. Llegan por la salida estándar sin salto de línea:
/// se lee de a poco y se contesta cada una. Una segunda pregunta de contraseña (la primera
/// estaba mal) se contesta cerrando la entrada, para que `gio` falle en vez de reintentar.
fn answer_prompts(out: &mut impl Read, mut stdin: std::process::ChildStdin, c: &Credentials) {
    use std::io::Write;
    let mut line = String::new();
    let mut passwords = 0;
    let mut buf = [0u8; 256];
    for _ in 0..64 {
        let n = match out.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        line.push_str(&String::from_utf8_lossy(&buf[..n]));
        if let Some(i) = line.rfind('\n') {
            line.drain(..=i);
        }
        if !line.trim_end().ends_with(':') {
            continue;
        }
        let Some(ans) = answer_for(&line, c) else { return };
        if line.to_ascii_lowercase().contains("password") {
            passwords += 1;
            if passwords > 1 {
                return;
            }
        }
        if writeln!(stdin, "{ans}").is_err() {
            return;
        }
        line.clear();
    }
}

pub(crate) fn run_gio_with(
    program: &Path,
    args: &[&str],
    limit: Duration,
    creds: Option<Credentials>,
) -> Result<GioOutput, String> {
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .stdin(if creds.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            fill(tr("could not run {prog}: {e}"), &[("prog", &program.display().to_string()), ("e", &e.to_string())])
        })?;
    let pid = child.id();
    let mut so = child.stdout.take();
    let stdin = child.stdin.take();
    let mut se = child.stderr.take();
    let read = |r: Option<&mut dyn Read>| {
        let mut s = String::new();
        if let Some(r) = r {
            let _ = r.take(1 << 20).read_to_string(&mut s);
        }
        s
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("nido-devices-gio".into())
        .spawn(move || {
            if let (Some(c), Some(stdin), Some(out)) = (creds, stdin, so.as_mut()) {
                answer_prompts(out, stdin, &c);
            }
            let out = read(so.as_mut().map(|r| r as &mut dyn Read));
            let err = read(se.as_mut().map(|r| r as &mut dyn Read));
            let status = child.wait();
            let _ = tx.send((status, out, err));
        })
        .map_err(|e| fill(tr("could not create the thread: {e}"), &[("e", &e.to_string())]))?;
    match rx.recv_timeout(limit) {
        Ok((status, _stdout, stderr)) => Ok(GioOutput { ok: status.map(|s| s.success()).unwrap_or(false), stderr }),
        Err(_) => {
            // SAFETY: matar un pid propio que acabamos de lanzar; el peor caso es que ya haya
            // terminado.
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            let _ = rx.recv_timeout(Duration::from_secs(5));
            Err(fill(tr("timed out ({s} s)"), &[("s", &limit.as_secs().to_string())]))
        }
    }
}

/// La primera línea útil de la salida de error de `gio`.
pub(crate) fn first_error_line(stderr: &str) -> String {
    stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.trim_start_matches("gio: ").to_owned())
        .unwrap_or_else(|| tr("unknown error").to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::wire::Variant;

    fn items(kv: &[(&str, &str)]) -> HashMap<String, OwnedVariant> {
        kv.iter()
            .map(|(k, v)| {
                let mut b = v.as_bytes().to_vec();
                b.push(0);
                ((*k).to_owned(), OwnedVariant::try_from(Variant::from(b)).unwrap())
            })
            .collect()
    }

    fn raw(name: &str, fuse: &str, kv: &[(&str, &str)]) -> RawMount {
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
            (vec![0], items(kv)),
            vec![0],
        )
    }

    #[test]
    fn urls_reconstruidas() {
        assert_eq!(
            url_of("smb-share", &items(&[("host", "nas"), ("share", "fotos"), ("user", "ana")])),
            Some("smb://ana@nas/fotos".into())
        );
        assert_eq!(
            url_of("sftp", &items(&[("host", "pi"), ("port", "2222"), ("user", "usuario")])),
            Some("sftp://usuario@pi:2222/".into())
        );
        assert_eq!(url_of("dav", &items(&[("host", "x.org"), ("ssl", "true")])), Some("davs://x.org/".into()));
        assert_eq!(url_of("mtp", &items(&[("host", "[usb:001,004]")])), Some("mtp://[usb:001,004]/".into()));
        assert_eq!(url_of("smb-share", &items(&[("host", "nas")])), None, "sin recurso");
    }

    #[test]
    fn lista_filtra_lo_virtual_y_clasifica() {
        let r = vec![
            raw(
                "fotos en nas",
                "/run/user/1000/gvfs/smb-share:server=nas,share=fotos",
                &[("type", "smb-share"), ("host", "nas"), ("share", "fotos")],
            ),
            raw("Pixel 8", "/run/user/1000/gvfs/mtp:host=x", &[("type", "mtp"), ("host", "[usb:1,2]")]),
            raw("Papelera", "", &[("type", "trash")]),
            raw("Red", "", &[("type", "network")]),
        ];
        let mut n = 0;
        let v = build(&r, &mut |_| {
            n += 1;
            DeviceId(n)
        });
        assert_eq!(v.len(), 2);
        let phone = v.iter().find(|i| i.device.label == "Pixel 8").unwrap();
        assert_eq!(phone.device.kind, DeviceKind::Phone);
        assert!(phone.device.can_eject);
        assert!(phone.device.mount.is_some());
        let smb = v.iter().find(|i| i.device.kind == DeviceKind::Network).unwrap();
        assert_eq!(smb.device.url.as_deref(), Some("smb://nas/fotos"));
        assert!(!smb.device.can_eject);
    }

    #[test]
    fn contrasena_fuera_de_las_direcciones() {
        assert_eq!(redact("smb://ana:secreta@nas/fotos"), "smb://ana@nas/fotos");
        assert_eq!(redact("sftp://pi/dir"), "sftp://pi/dir");
        assert_eq!(redact("ftp://anon@host"), "ftp://anon@host");
        assert!(!redact("smb://u:p%40ss@h/s").contains("p%40ss"));
    }

    #[test]
    fn esquemas_validados() {
        assert!(scheme_of("smb://nas/x").is_ok());
        assert!(scheme_of("SFTP://pi").is_ok());
        assert!(scheme_of("admin:///etc").is_err());
        assert!(scheme_of("file:///etc").is_err());
        assert!(scheme_of("--help").is_err());
        assert!(scheme_of("smb://nas/x y").is_err());
        assert!(scheme_of("smb://nas\n/x").is_err());
        assert!(scheme_of("nas").is_err());
        assert!(scheme_of("").is_err());
    }

    #[test]
    fn deteccion_de_backends() {
        let d = std::env::temp_dir().join(format!("nido-dev-u-backends-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let dirs = vec![d.clone()];
        assert!(!backend_installed(&MTP, &dirs));
        std::fs::write(d.join("gvfsd-mtp"), "").unwrap();
        assert!(!backend_installed(&MTP, &dirs), "falta el monitor de volúmenes");
        std::fs::write(d.join("gvfs-mtp-volume-monitor"), "").unwrap();
        assert!(backend_installed(&MTP, &dirs));
        std::fs::remove_dir_all(&d).unwrap();
        assert!(missing_backend_notice(&MTP).contains("gvfs-mtp"));
        assert_eq!(backend_for_scheme("mtp"), Some(MTP));
        assert_eq!(backend_for_scheme("sftp"), None);
    }

    #[test]
    fn claves_de_montaje() {
        let k = mount_key("ssh://usuario@PI/home").unwrap();
        assert_eq!((k.0.as_str(), k.1.as_str()), ("sftp", "pi"));
        assert_eq!(mount_key("webdavs://x.org/a").map(|k| k.0), Some("davs".into()));
        let a = mount_key("smb://nas/fotos/2024").unwrap();
        assert_eq!(a.2.as_deref(), Some("fotos"));
        assert_ne!(mount_key("smb://nas/fotos"), mount_key("smb://nas/musica"));
    }

    #[test]
    fn errores_de_autenticacion() {
        assert!(looks_like_auth_failure("Error mounting: Password required"));
        assert!(!looks_like_auth_failure("Error mounting: Host unreachable"));
        assert_eq!(first_error_line("\ngio: algo salió mal\nmás"), "algo salió mal");
    }
}

#[cfg(test)]
mod credenciales {
    use super::*;

    #[test]
    fn la_clave_sale_de_la_direccion() {
        let (bare, c) = split_password("smb://ana:se%40creta@nas/fotos").unwrap();
        assert_eq!(bare, "smb://ana@nas/fotos");
        assert_eq!((c.user.as_str(), c.password.as_str()), ("ana", "se@creta"));
        assert!(split_password("smb://ana@nas/fotos").is_none());
        assert!(split_password("sftp://nas/home").is_none());
    }

    #[test]
    fn contesta_las_preguntas_de_gio() {
        let c = Credentials { user: "ana".into(), password: "x".into() };
        assert_eq!(answer_for("Password: ", &c), Some("x"));
        assert_eq!(answer_for("Domain [WORKGROUP]: ", &c), Some(""));
        assert_eq!(answer_for("User: ", &c), Some("ana"));
        assert_eq!(answer_for("Something else: ", &c), None);
    }

    /// Un `gio` de mentira que pregunta como el de verdad y anota lo que recibió.
    #[test]
    fn la_clave_va_por_stdin_y_no_en_argv() {
        let dir = std::env::temp_dir().join(format!("nido-gio-falso-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let gio = dir.join("gio");
        let log = dir.join("log");
        std::fs::write(
            &gio,
            format!(
                "#!/bin/sh\nprintf 'Domain [WG]: '; read d\nprintf 'Password: '; read p\necho \"$* d=$d p=$p\" > '{}'\n",
                log.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&gio, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (bare, c) = split_password("smb://ana:clave@nas/x").unwrap();
        let o = run_gio_with(&gio, &["mount", &bare], Duration::from_secs(5), Some(c)).unwrap();
        assert!(o.ok);
        assert_eq!(std::fs::read_to_string(&log).unwrap().trim(), "mount smb://ana@nas/x d= p=clave");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
