//! El último orden elegido (Ordenar por, ascendente o descendente, carpetas primero), en
//! `orden.toml` junto a la configuración: así se mantiene al cerrar nido sin tocar
//! `config.toml`, que es de la persona.

use nido_core::sort::Sort;
use std::path::{Path, PathBuf};

const ARCHIVO: &str = "orden.toml";

#[derive(serde::Serialize, serde::Deserialize)]
struct Orden {
    sort: Sort,
}

/// El orden guardado, si hay uno válido.
pub fn leer(dir: &Path) -> Option<Sort> {
    let t = std::fs::read_to_string(dir.join(ARCHIVO)).ok()?;
    toml::from_str::<Orden>(&t).ok().map(|o| o.sort)
}

/// Lo guarda en un hilo (escritura atómica). Un error solo se anota en el registro.
pub fn guardar(dir: PathBuf, sort: Sort) {
    let r = std::thread::Builder::new().name("nido-orden".into()).spawn(move || {
        let Ok(t) = toml::to_string(&Orden { sort }) else { return };
        let texto =
            format!("{}\n{t}", nido_core::i18n::tr("# Written by nido when the order changes; safe to delete."));
        let (dst, tmp) = (dir.join(ARCHIVO), dir.join("orden.toml.nido-tmp"));
        let r = std::fs::create_dir_all(&dir)
            .and_then(|()| crate::places::write_synced(&tmp, texto.as_bytes()))
            .and_then(|()| std::fs::rename(&tmp, &dst));
        if let Err(e) = r {
            let _ = std::fs::remove_file(&tmp);
            log::warn!("no se guardó el orden en {}: {e}", dst.display());
        }
    });
    if let Err(e) = r {
        log::warn!("no se guardó el orden: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nido_core::sort::SortKey;

    #[test]
    fn se_guarda_y_se_lee() {
        let d = std::env::temp_dir().join(format!("nido-orden-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert!(leer(&d).is_none());
        let s = Sort { key: SortKey::Mtime, desc: true, folders_first: false };
        guardar(d.clone(), s.clone());
        let t0 = std::time::Instant::now();
        while leer(&d).is_none() && t0.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(leer(&d), Some(s));
        let _ = std::fs::remove_dir_all(&d);
    }
}
