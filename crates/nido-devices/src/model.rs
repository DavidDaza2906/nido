//! Del árbol de objetos de udisks2 a [`Device`]. Código puro: no habla con el bus, así que se
//! prueba con datos construidos a mano.
//!
//! udisks2 expone cada bloque (`/org/freedesktop/UDisks2/block_devices/sda1`) con varias
//! interfaces (`Block`, `Filesystem`, `Encrypted`, `Partition`…) y cada unidad física
//! (`/drives/…`) con la suya (`Drive`). Un disco LUKS son **dos** bloques: el contenedor
//! (`Encrypted`) y, una vez desbloqueado, el bloque en claro (con `Filesystem`) cuya propiedad
//! `CryptoBackingDevice` apunta al contenedor. Para el usuario es un solo dispositivo.

use nido_core::DeviceId;
use nido_core::i18n::{fill, tr};
use nido_core::state::{Device, DeviceKind};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use zbus::wire::{OwnedObjectPath, OwnedVariant, Variant};

pub(crate) const BLOCK: &str = "org.freedesktop.UDisks2.Block";
pub(crate) const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
pub(crate) const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
pub(crate) const PARTITION: &str = "org.freedesktop.UDisks2.Partition";
pub(crate) const DRIVE: &str = "org.freedesktop.UDisks2.Drive";

pub(crate) type Props = HashMap<String, OwnedVariant>;
/// Respuesta de `GetManagedObjects`: objeto → interfaz → propiedades.
pub(crate) type Managed = HashMap<OwnedObjectPath, HashMap<String, Props>>;

/// Lo que se necesita para operar sobre un dispositivo después.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// Bloque de udisks2 (el contenedor, si es LUKS).
    Udisks(String),
    /// Montaje de gvfs, por su dirección.
    Gvfs(String),
}

#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub device: Device,
    pub target: Target,
}

// ---------------------------------------------------------------------------------------
// Lectura de propiedades
// ---------------------------------------------------------------------------------------

/// Quita las capas `v` que a veces quedan anidadas.
fn plain<'a, 'b>(mut v: &'a Variant<'b>) -> &'a Variant<'b> {
    while let Variant::Variant(inner) = v {
        v = inner;
    }
    v
}

pub(crate) fn get_str(p: &Props, k: &str) -> Option<String> {
    match plain(p.get(k)?) {
        Variant::Str(s) => Some(s.as_str().to_owned()),
        Variant::ObjectPath(o) => Some(o.as_str().to_owned()),
        _ => None,
    }
}

pub(crate) fn get_bool(p: &Props, k: &str) -> bool {
    matches!(p.get(k).map(|v| plain(v)), Some(Variant::Bool(true)))
}

pub(crate) fn get_u64(p: &Props, k: &str) -> Option<u64> {
    match plain(p.get(k)?) {
        Variant::U64(n) => Some(*n),
        _ => None,
    }
}

/// `ay` → bytes.
pub(crate) fn bytes_of(v: &Variant<'_>) -> Option<Vec<u8>> {
    match plain(v) {
        Variant::Array(a) => a
            .inner()
            .iter()
            .map(|e| match e {
                Variant::U8(b) => Some(*b),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

/// Texto de bytes con NUL final (así llegan `Device`, `MountPoints`…) como ruta.
pub(crate) fn path_from_bytes(b: &[u8]) -> Option<PathBuf> {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    (end > 0).then(|| PathBuf::from(OsStr::from_bytes(&b[..end])))
}

/// `aay` → rutas de montaje.
fn mount_points(p: &Props) -> Vec<PathBuf> {
    let Some(Variant::Array(a)) = p.get("MountPoints").map(|v| plain(v)) else {
        return Vec::new();
    };
    a.inner().iter().filter_map(bytes_of).filter_map(|b| path_from_bytes(&b)).collect()
}

fn iface<'a>(m: &'a Managed, path: &str, name: &str) -> Option<&'a Props> {
    m.iter().find(|(p, _)| p.as_str() == path)?.1.get(name)
}

fn empty_path(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.is_empty() && s != "/")
}

// ---------------------------------------------------------------------------------------
// Consultas sobre el árbol (las usan las operaciones)
// ---------------------------------------------------------------------------------------

/// Bloque en claro de un contenedor LUKS desbloqueado.
pub(crate) fn cleartext_of(m: &Managed, container: &str) -> Option<String> {
    m.iter()
        .filter_map(|(p, ifs)| {
            let b = ifs.get(BLOCK)?;
            (empty_path(get_str(b, "CryptoBackingDevice")).as_deref() == Some(container)).then(|| p.as_str().to_owned())
        })
        .min()
}

pub(crate) fn is_encrypted(m: &Managed, path: &str) -> bool {
    m.iter().any(|(p, i)| p.as_str() == path && i.contains_key(ENCRYPTED))
}

/// El bloque que lleva el sistema de archivos: el mismo, o el bloque en claro si es LUKS.
/// `None` si es un LUKS bloqueado o si no tiene sistema de archivos.
pub(crate) fn fs_block(m: &Managed, path: &str) -> Option<String> {
    if is_encrypted(m, path) {
        return cleartext_of(m, path);
    }
    m.iter().any(|(p, i)| p.as_str() == path && i.contains_key(FILESYSTEM)).then(|| path.to_owned())
}

/// La unidad física de un bloque (para el bloque en claro, la de su contenedor).
pub(crate) fn drive_of(m: &Managed, path: &str) -> Option<String> {
    let b = iface(m, path, BLOCK)?;
    if let Some(back) = empty_path(get_str(b, "CryptoBackingDevice")) {
        return drive_of(m, &back);
    }
    empty_path(get_str(b, "Drive"))
}

/// Todos los bloques de una unidad, incluidos los bloques en claro de sus contenedores.
pub(crate) fn blocks_of_drive(m: &Managed, drive: &str) -> Vec<String> {
    let mut v: Vec<String> = m
        .iter()
        .filter(|(_, i)| i.contains_key(BLOCK))
        .map(|(p, _)| p.as_str().to_owned())
        .filter(|p| drive_of(m, p).as_deref() == Some(drive))
        .collect();
    v.sort();
    v
}

pub(crate) fn mount_of(m: &Managed, fs_path: &str) -> Option<PathBuf> {
    mount_points(iface(m, fs_path, FILESYSTEM)?).into_iter().next()
}

// ---------------------------------------------------------------------------------------
// Construcción de la lista
// ---------------------------------------------------------------------------------------

/// Montajes que mantienen vivo el sistema: no se ofrece desmontarlos.
pub(crate) fn is_critical_mount(p: &Path) -> bool {
    p == Path::new("/") || ["/boot", "/efi", "/usr", "/var", "/etc", "/home", "/nix"].iter().any(|c| p.starts_with(c))
}

/// Espacio libre del sistema de archivos montado en `p`.
pub(crate) fn free_space(p: &Path) -> Option<u64> {
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut st = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `c` es una cadena C válida y `st` es memoria propia del tamaño correcto.
    let rc = unsafe { libc::statvfs(c.as_ptr(), st.as_mut_ptr()) };
    if rc != 0 {
        return None;
    }
    // SAFETY: statvfs devolvió 0, así que inicializó la estructura.
    let st = unsafe { st.assume_init() };
    // Los campos son u32 en algunas plataformas.
    #[allow(clippy::unnecessary_cast)]
    let free = (st.f_bavail as u64).saturating_mul(st.f_frsize as u64);
    Some(free)
}

/// Una unidad extraíble que se puede expulsar o apagar.
pub(crate) fn drive_can_eject(d: &Props) -> bool {
    let removable = get_bool(d, "Removable") || get_bool(d, "Ejectable") || get_bool(d, "MediaRemovable");
    removable && (get_bool(d, "Ejectable") || get_bool(d, "CanPowerOff"))
}

fn human_size(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1000.0 && i < U.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 { format!("{n} B") } else { format!("{v:.1} {}", U[i]).replace('.', ",") }
}

fn kind_of(drive: Option<&Props>, dev_name: &str) -> DeviceKind {
    let Some(d) = drive else {
        return if dev_name.starts_with("mmcblk") { DeviceKind::Card } else { DeviceKind::Disk };
    };
    let media = get_str(d, "Media").unwrap_or_default();
    let bus = get_str(d, "ConnectionBus").unwrap_or_default();
    if get_bool(d, "Optical") || media.starts_with("optical") {
        DeviceKind::Optical
    } else if media.starts_with("flash_sd")
        || media.starts_with("flash_mmc")
        || media.starts_with("flash_ms")
        || media.starts_with("flash_sm")
        || dev_name.starts_with("mmcblk")
    {
        DeviceKind::Card
    } else if bus == "usb" {
        DeviceKind::Usb
    } else {
        DeviceKind::Disk
    }
}

fn icon_for(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Usb => "drive-removable-media-usb",
        DeviceKind::Card => "media-flash-sd-mmc",
        DeviceKind::Optical => "drive-optical",
        DeviceKind::Phone => "phone",
        DeviceKind::Camera => "camera-photo",
        DeviceKind::Network => "folder-remote",
        DeviceKind::Disk => "drive-harddisk",
    }
}

/// Construye la lista de dispositivos. `id_for` entrega un `DeviceId` estable por clave.
/// Con `with_free` también mide el espacio libre (hace `statvfs` de cada montaje).
pub(crate) fn build(m: &Managed, id_for: &mut dyn FnMut(&str) -> DeviceId, with_free: bool) -> Vec<Item> {
    let mut paths: Vec<&OwnedObjectPath> = m.iter().filter(|(_, i)| i.contains_key(BLOCK)).map(|(p, _)| p).collect();
    paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));

    let mut out = Vec::new();
    for p in paths {
        let path = p.as_str();
        let ifs = &m[p];
        let Some(block) = ifs.get(BLOCK) else { continue };
        // Los bloques en claro se muestran dentro de su contenedor.
        if empty_path(get_str(block, "CryptoBackingDevice")).is_some() {
            continue;
        }
        if get_bool(block, "HintIgnore") {
            continue;
        }
        let encrypted = ifs.contains_key(ENCRYPTED);
        if !encrypted && !ifs.contains_key(FILESYSTEM) {
            continue;
        }

        let fs_path = fs_block(m, path);
        let fs_block_props = fs_path.as_deref().and_then(|f| iface(m, f, BLOCK));
        let mount = fs_path.as_deref().and_then(|f| mount_of(m, f));
        let drive_path = drive_of(m, path);
        let drive = drive_path.as_deref().and_then(|d| iface(m, d, DRIVE));
        let dev_bytes = block.get("Device").and_then(|v| bytes_of(v));
        let dev_name = dev_bytes
            .as_deref()
            .and_then(path_from_bytes)
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| path.rsplit('/').next().unwrap_or("?").to_owned());
        let kind = kind_of(drive, &dev_name);
        let size = get_u64(block, "Size").filter(|&s| s > 0);

        let non_empty = |s: Option<String>| s.filter(|s| !s.trim().is_empty());
        let label = non_empty(fs_block_props.and_then(|b| get_str(b, "IdLabel")))
            .or_else(|| non_empty(get_str(block, "IdLabel")))
            .or_else(|| non_empty(get_str(block, "HintName")))
            .or_else(|| {
                // Una partición (o un contenedor cifrado) llamada por el modelo del disco se
                // confundiría con las demás particiones de la misma unidad.
                let d = drive.filter(|_| !encrypted && !ifs.contains_key(PARTITION))?;
                non_empty(Some(
                    format!(
                        "{} {}",
                        get_str(d, "Vendor").unwrap_or_default().trim(),
                        get_str(d, "Model").unwrap_or_default().trim()
                    )
                    .trim()
                    .to_owned(),
                ))
            })
            .unwrap_or_else(|| {
                let base =
                    if encrypted { fill(tr("{dev} (encrypted)"), &[("dev", &dev_name)]) } else { dev_name.clone() };
                match size {
                    Some(s) => format!("{base} ({})", human_size(s)),
                    None => base,
                }
            });

        let can_eject = drive.is_some_and(drive_can_eject);
        let critical = mount.as_deref().is_some_and(is_critical_mount);
        let icon = non_empty(get_str(block, "HintIconName")).or_else(|| Some(icon_for(kind).into()));

        out.push(Item {
            device: Device {
                id: id_for(&format!("udisks:{path}")),
                label,
                kind,
                free: if with_free { mount.as_deref().and_then(free_space) } else { None },
                can_unmount: mount.is_some() && !critical,
                mount,
                encrypted,
                locked: encrypted && fs_path.is_none(),
                can_eject,
                size,
                icon,
                url: None,
            },
            target: Target::Udisks(path.to_owned()),
        });
    }
    out
}

#[cfg(test)]
pub(crate) mod fixtures {
    //! Constructores de datos de udisks2 para los tests.
    use super::*;
    use zbus::wire::Str;

    pub fn s(v: &str) -> OwnedVariant {
        OwnedVariant::try_from(Variant::Str(Str::from(v.to_owned()))).unwrap()
    }
    pub fn b(v: bool) -> OwnedVariant {
        OwnedVariant::try_from(Variant::Bool(v)).unwrap()
    }
    pub fn t(v: u64) -> OwnedVariant {
        OwnedVariant::try_from(Variant::U64(v)).unwrap()
    }
    pub fn o(v: &str) -> OwnedVariant {
        OwnedVariant::try_from(Variant::from(zbus::wire::ObjectPath::try_from(v.to_owned()).unwrap())).unwrap()
    }
    pub fn ay(v: &str) -> OwnedVariant {
        let mut bytes = v.as_bytes().to_vec();
        bytes.push(0);
        OwnedVariant::try_from(Variant::from(bytes)).unwrap()
    }
    pub fn aay(v: &[&str]) -> OwnedVariant {
        let all: Vec<Vec<u8>> = v
            .iter()
            .map(|s| {
                let mut b = s.as_bytes().to_vec();
                b.push(0);
                b
            })
            .collect();
        OwnedVariant::try_from(Variant::from(all)).unwrap()
    }
    pub fn props(kv: Vec<(&str, OwnedVariant)>) -> Props {
        kv.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
    }
    pub fn obj(m: &mut Managed, path: &str, ifs: Vec<(&str, Props)>) {
        m.insert(
            OwnedObjectPath::try_from(path.to_owned()).unwrap(),
            ifs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    const DR: &str = "/org/freedesktop/UDisks2/drives/USB1";
    const BD: &str = "/org/freedesktop/UDisks2/block_devices/";

    fn ids() -> impl FnMut(&str) -> DeviceId {
        let mut map: HashMap<String, DeviceId> = HashMap::new();
        move |k| *map.entry(k.to_owned()).or_insert_with(DeviceId::fresh)
    }

    fn escenario() -> Managed {
        let mut m = Managed::new();
        obj(
            &mut m,
            DR,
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
        // Partición USB con FAT montada.
        obj(
            &mut m,
            &format!("{BD}sdb1"),
            vec![
                (
                    BLOCK,
                    props(vec![
                        ("Device", ay("/dev/sdb1")),
                        ("Drive", o(DR)),
                        ("IdLabel", s("FOTOS")),
                        ("Size", t(8_000_000_000)),
                        ("CryptoBackingDevice", o("/")),
                        ("HintIgnore", b(false)),
                    ]),
                ),
                (FILESYSTEM, props(vec![("MountPoints", aay(&["/run/media/usuario/FOTOS"]))])),
            ],
        );
        // Contenedor LUKS bloqueado.
        obj(
            &mut m,
            &format!("{BD}sdb2"),
            vec![
                (
                    BLOCK,
                    props(vec![
                        ("Device", ay("/dev/sdb2")),
                        ("Drive", o(DR)),
                        ("IdLabel", s("")),
                        ("Size", t(4_000_000_000)),
                        ("CryptoBackingDevice", o("/")),
                    ]),
                ),
                (ENCRYPTED, props(vec![])),
            ],
        );
        // Partición del sistema, montada en /.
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
                        ("Size", t(1_000_000_000_000)),
                        ("CryptoBackingDevice", o("/")),
                    ]),
                ),
                (FILESYSTEM, props(vec![("MountPoints", aay(&["/"]))])),
            ],
        );
        // Tabla de particiones (sin sistema de archivos): no aparece.
        obj(&mut m, &format!("{BD}sdb"), vec![(BLOCK, props(vec![("Device", ay("/dev/sdb")), ("Drive", o(DR))]))]);
        m
    }

    #[test]
    fn lista_usb_luks_y_sistema() {
        let m = escenario();
        let items = build(&m, &mut ids(), false);
        let names: Vec<_> = items.iter().map(|i| i.device.label.as_str()).collect();
        assert_eq!(items.len(), 3, "{names:?}");
        let usb = items.iter().find(|i| i.device.label == "FOTOS").unwrap();
        assert_eq!(usb.device.kind, DeviceKind::Usb);
        assert_eq!(usb.device.mount.as_deref(), Some(Path::new("/run/media/usuario/FOTOS")));
        assert!(usb.device.can_unmount && usb.device.can_eject && !usb.device.encrypted);
        assert_eq!(usb.device.size, Some(8_000_000_000));

        let luks = items.iter().find(|i| i.device.encrypted).unwrap();
        assert!(luks.device.locked && luks.device.mount.is_none());
        assert!(luks.device.label.contains("sdb2"), "{}", luks.device.label);

        let root = items.iter().find(|i| i.device.label == "root").unwrap();
        assert!(!root.device.can_unmount, "no se ofrece desmontar /");
        assert!(!root.device.can_eject);
        assert_eq!(root.device.kind, DeviceKind::Disk);
    }

    #[test]
    fn luks_desbloqueado_se_funde_con_su_bloque_en_claro() {
        let mut m = escenario();
        obj(
            &mut m,
            &format!("{BD}dm_0"),
            vec![
                (
                    BLOCK,
                    props(vec![
                        ("Device", ay("/dev/dm_0")),
                        ("CryptoBackingDevice", o(&format!("{BD}sdb2"))),
                        ("IdLabel", s("SECRETO")),
                        ("Drive", o("/")),
                    ]),
                ),
                (FILESYSTEM, props(vec![("MountPoints", aay(&["/run/media/usuario/SECRETO"]))])),
            ],
        );
        let items = build(&m, &mut ids(), false);
        assert_eq!(items.len(), 3, "el bloque en claro no es un dispositivo aparte");
        let luks = items.iter().find(|i| i.device.encrypted).unwrap();
        assert!(!luks.device.locked);
        assert_eq!(luks.device.label, "SECRETO");
        assert_eq!(luks.device.mount.as_deref(), Some(Path::new("/run/media/usuario/SECRETO")));
        assert_eq!(fs_block(&m, &format!("{BD}sdb2")).as_deref(), Some(&*format!("{BD}dm_0")));
        // La unidad del bloque en claro es la de su contenedor.
        assert_eq!(drive_of(&m, &format!("{BD}dm_0")).as_deref(), Some(DR));
        assert_eq!(blocks_of_drive(&m, DR).len(), 4);
    }

    #[test]
    fn ids_estables_entre_lecturas() {
        let m = escenario();
        let mut f = ids();
        let a = build(&m, &mut f, false);
        let b = build(&m, &mut f, false);
        let ia: Vec<_> = a.iter().map(|i| i.device.id).collect();
        let ib: Vec<_> = b.iter().map(|i| i.device.id).collect();
        assert_eq!(ia, ib);
    }

    #[test]
    fn hint_ignore_oculta() {
        let mut m = escenario();
        let p = m.iter_mut().find(|(p, _)| p.as_str().ends_with("sdb1")).unwrap().1;
        p.get_mut(BLOCK).unwrap().insert("HintIgnore".into(), b(true));
        assert_eq!(build(&m, &mut ids(), false).len(), 2);
    }

    #[test]
    fn tamano_legible() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(14_900_000_000), "14,9 GB");
    }
}
