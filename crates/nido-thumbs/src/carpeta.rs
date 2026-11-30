//! Las imágenes más recientes de una carpeta (las fotos apiladas en su icono).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Cuántas se apilan.
pub const FOTOS: usize = 3;

/// Entradas que se miran como máximo (una carpeta enorme no frena el pool).
const MAX_ENTRADAS: usize = 4096;

/// Si por la extensión es una imagen que se sabe decodificar.
fn es_imagen(nombre: &str) -> bool {
    let Some((_, ext)) = nombre.rsplit_once('.') else { return false };
    ["png", "jpg", "jpeg", "webp", "gif"].iter().any(|e| ext.eq_ignore_ascii_case(e))
}

/// Hasta `n` imágenes de `dir` (sin entrar a subcarpetas ni mirar las ocultas), la más
/// reciente primero.
pub fn imagenes_recientes(dir: &Path, n: usize) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut mejores: Vec<(SystemTime, PathBuf)> = Vec::with_capacity(n + 1);
    for d in rd.flatten().take(MAX_ENTRADAS) {
        let nombre = d.file_name();
        let Some(nombre) = nombre.to_str() else { continue };
        if nombre.starts_with('.') || !es_imagen(nombre) {
            continue;
        }
        let Ok(m) = d.metadata() else { continue };
        if !m.is_file() || m.len() == 0 {
            continue;
        }
        let t = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if mejores.len() == n && mejores.last().is_some_and(|(u, _)| t <= *u) {
            continue;
        }
        let i = mejores.partition_point(|(u, _)| *u >= t);
        mejores.insert(i, (t, d.path()));
        mejores.truncate(n);
    }
    mejores.into_iter().map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn las_mas_recientes_y_solo_imagenes() {
        let d = std::env::temp_dir().join(format!("nido-carpeta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub.png")).unwrap();
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for (i, n) in ["a.png", "b.JPG", "c.webp", "d.gif", "nota.txt", ".oculta.png"].iter().enumerate() {
            let f = std::fs::File::create(d.join(n)).unwrap();
            use std::io::Write;
            (&f).write_all(b"x").unwrap();
            f.set_modified(base + Duration::from_secs(i as u64 * 10)).unwrap();
        }
        let v = imagenes_recientes(&d, FOTOS);
        let nombres: Vec<_> = v.iter().map(|p| p.file_name().unwrap().to_str().unwrap().to_owned()).collect();
        assert_eq!(nombres, ["d.gif", "c.webp", "b.JPG"]);
        assert!(imagenes_recientes(&d.join("no-existe"), FOTOS).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
