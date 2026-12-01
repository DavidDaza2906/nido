//! Si un dispositivo (`st_dev`) es un disco de red, según `/proc/self/mountinfo`. Se mira una
//! vez por dispositivo y se recuerda.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

static VISTOS: LazyLock<Mutex<HashMap<u64, bool>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Sistemas de archivos de red (o que leen por la red, como sshfs y los montajes de gvfs).
fn tipo_remoto(t: &str) -> bool {
    matches!(t, "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "9p" | "afs" | "ceph" | "davfs" | "glusterfs")
        || t.starts_with("fuse.")
            && matches!(&t[5..], "sshfs" | "gvfsd-fuse" | "rclone" | "s3fs" | "curlftpfs" | "davfs2" | "jmtpfs")
}

/// El tipo del montaje del dispositivo `major:minor` en el texto de `mountinfo`.
fn tipo_de(mountinfo: &str, major: u32, minor: u32) -> Option<&str> {
    let want = format!("{major}:{minor}");
    mountinfo.lines().find_map(|l| {
        let mut f = l.split(' ');
        (f.nth(2)? == want).then_some(())?;
        l.split(" - ").nth(1)?.split(' ').next()
    })
}

pub(crate) fn es_remoto(dev: u64) -> bool {
    if let Some(&r) = VISTOS.lock().unwrap_or_else(|e| e.into_inner()).get(&dev) {
        return r;
    }
    let info = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let r = tipo_de(&info, libc::major(dev), libc::minor(dev)).is_some_and(tipo_remoto);
    VISTOS.lock().unwrap_or_else(|e| e.into_inner()).insert(dev, r);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconoce_los_de_red() {
        let info = "36 1 259:2 / / rw - ext4 /dev/nvme0n1p2 rw\n\
                    90 36 0:55 / /mnt/nas rw - nfs4 nas:/fotos rw\n\
                    91 36 0:60 / /run/user/1000/gvfs rw - fuse.gvfsd-fuse gvfsd-fuse rw\n\
                    92 36 0:61 / /run/user/1000/nido-bovedas/x rw - fuse.gocryptfs /c rw\n";
        assert_eq!(tipo_de(info, 0, 55), Some("nfs4"));
        assert!(tipo_remoto("nfs4") && tipo_remoto("fuse.gvfsd-fuse") && tipo_remoto("cifs"));
        assert!(!tipo_remoto("ext4") && !tipo_remoto("fuse.gocryptfs") && !tipo_remoto("fuseblk"));
        assert_eq!(tipo_de(info, 9, 9), None);
    }
}
