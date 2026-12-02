//! El color propio de cada carpeta (`ops.folder_color`), en `colores.toml` junto a la
//! configuración: la clave es la ruta absoluta y el valor `"#rrggbb"`. Como `orden.toml`, es
//! estado de nido y no toca `config.toml`.
//!
//! Cuando nido renombra o mueve una carpeta, el color la sigue ([`Seguimiento`]). Si la carpeta
//! se borra (o se movió con otro programa), la clave se descarta al leer el archivo.

use nido_core::command::JobSpec;
use nido_core::event::JobResult;
use nido_core::ids::JobId;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

const ARCHIVO: &str = "colores.toml";

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Colores {
    #[serde(default)]
    folders: BTreeMap<String, String>,
}

fn color_valido(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|x| x.is_ascii_hexdigit())
}

/// Los colores guardados, sin los de carpetas que ya no existen ni los mal escritos.
pub fn leer(dir: &Path) -> BTreeMap<String, String> {
    let Ok(t) = std::fs::read_to_string(dir.join(ARCHIVO)) else { return BTreeMap::new() };
    let Ok(c) = toml::from_str::<Colores>(&t) else {
        log::warn!("{} no se pudo leer: se ignora", dir.join(ARCHIVO).display());
        return BTreeMap::new();
    };
    c.folders.into_iter().filter(|(k, v)| color_valido(v) && Path::new(k).is_dir()).collect()
}

/// Los guarda en un hilo (escritura atómica). Un error solo se anota en el registro.
pub fn guardar(dir: PathBuf, folders: BTreeMap<String, String>) {
    let r = std::thread::Builder::new().name("nido-colores".into()).spawn(move || {
        let Ok(t) = toml::to_string(&Colores { folders }) else { return };
        let texto = format!(
            "{}\n{t}",
            nido_core::i18n::tr("# Folder colors, written by nido when one changes; safe to delete.")
        );
        let (dst, tmp) = (dir.join(ARCHIVO), dir.join("colores.toml.nido-tmp"));
        let r = std::fs::create_dir_all(&dir)
            .and_then(|()| crate::places::write_synced(&tmp, texto.as_bytes()))
            .and_then(|()| std::fs::rename(&tmp, &dst));
        if let Err(e) = r {
            let _ = std::fs::remove_file(&tmp);
            log::warn!("no se guardaron los colores en {}: {e}", dst.display());
        }
    });
    if let Err(e) = r {
        log::warn!("no se guardaron los colores: {e}");
    }
}

/// Los renombrados y movidos en curso que pueden llevarse un color: al terminar bien, el color
/// pasa a la ruta nueva.
#[derive(Default)]
pub struct Seguimiento {
    pendientes: HashMap<JobId, Vec<(PathBuf, PathBuf)>>,
}

impl Seguimiento {
    /// Anota el trabajo `id` si mueve alguna carpeta con color (o que tiene adentro una).
    pub fn job(&mut self, id: JobId, spec: &JobSpec, colores: &BTreeMap<String, String>) {
        if colores.is_empty() {
            return;
        }
        let pares: Vec<(PathBuf, PathBuf)> = match spec {
            JobSpec::Rename { from, to } => vec![(from.clone(), to.clone())],
            JobSpec::RenameMany { pairs } => pairs.clone(),
            JobSpec::Move { sources, dest } => {
                sources.iter().filter_map(|s| Some((s.clone(), dest.join(s.file_name()?)))).collect()
            }
            _ => return,
        };
        let toca = |p: &Path| colores.keys().any(|k| Path::new(k).starts_with(p));
        let pares: Vec<_> = pares.into_iter().filter(|(f, _)| toca(f)).collect();
        if !pares.is_empty() {
            self.pendientes.insert(id, pares);
        }
    }

    /// Terminó `job`: pasa los colores a las rutas nuevas. Devuelve si cambió algo.
    pub fn done(&mut self, job: JobId, result: &JobResult, st: &mut nido_core::State) -> bool {
        let Some(pares) = self.pendientes.remove(&job) else { return false };
        let fallados: Vec<&PathBuf> = match result {
            JobResult::Done { .. } => vec![],
            JobResult::Partial { failed, .. } => failed.iter().map(|(p, _)| p).collect(),
            _ => return false,
        };
        let mut cambio = false;
        for (f, t) in pares {
            if fallados.iter().any(|x| x.starts_with(&f) || f.starts_with(x)) {
                continue;
            }
            cambio |= st.folder_colors_moved(&f, &t);
        }
        cambio
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nido_core::location::Location;

    fn espera<F: Fn() -> bool>(f: F) {
        let t0 = std::time::Instant::now();
        while !f() && t0.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn se_guarda_y_se_lee_sin_las_carpetas_borradas() {
        let d = std::env::temp_dir().join(format!("nido-colores-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let fotos = d.join("Fotos");
        std::fs::create_dir_all(&fotos).unwrap();
        assert!(leer(&d).is_empty());
        let mut m = BTreeMap::new();
        m.insert(fotos.to_str().unwrap().to_string(), "#e5484d".to_string());
        m.insert(d.join("borrada").to_str().unwrap().to_string(), "#30a46c".to_string());
        guardar(d.clone(), m);
        espera(|| d.join(ARCHIVO).exists());
        let l = leer(&d);
        assert_eq!(l.len(), 1, "la que no existe se limpia: {l:?}");
        assert_eq!(l.get(fotos.to_str().unwrap()).map(String::as_str), Some("#e5484d"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn el_color_sigue_al_renombrar_y_al_mover() {
        let mut st = nido_core::State::new(Location::local("/"), Default::default(), Default::default());
        st.folder_colors.insert("/home/usuario/Fotos".into(), "#e5484d".into());
        st.folder_colors.insert("/home/usuario/Fotos/2026".into(), "#0091ff".into());
        st.folder_colors.insert("/home/usuario/Fotos viejas".into(), "#30a46c".into());
        let mut s = Seguimiento::default();
        let ren = JobSpec::Rename { from: "/home/usuario/Fotos".into(), to: "/home/usuario/Imágenes".into() };
        s.job(JobId(1), &ren, &st.folder_colors);
        // Un renombrado de otra cosa no se sigue.
        let otro = JobSpec::Rename { from: "/home/usuario/a.txt".into(), to: "/home/usuario/b.txt".into() };
        s.job(JobId(2), &otro, &st.folder_colors);
        assert!(!s.done(JobId(2), &JobResult::Done { created: vec![] }, &mut st));
        assert!(s.done(JobId(1), &JobResult::Done { created: vec![] }, &mut st));
        let c = |st: &nido_core::State, p: &str| st.folder_color_of(Path::new(p)).map(str::to_string);
        assert_eq!(c(&st, "/home/usuario/Imágenes").as_deref(), Some("#e5484d"));
        assert_eq!(c(&st, "/home/usuario/Imágenes/2026").as_deref(), Some("#0091ff"), "las de adentro también");
        assert_eq!(c(&st, "/home/usuario/Fotos"), None);
        assert_eq!(
            c(&st, "/home/usuario/Fotos viejas").as_deref(),
            Some("#30a46c"),
            "un prefijo de texto no es una carpeta de adentro"
        );
        // Mover a otra carpeta; cancelado no cambia nada.
        let mv = JobSpec::Move { sources: vec!["/home/usuario/Imágenes".into()], dest: "/srv".into() };
        s.job(JobId(3), &mv, &st.folder_colors);
        assert!(!s.done(JobId(3), &JobResult::Cancelled, &mut st));
        s.job(JobId(4), &mv, &st.folder_colors);
        assert!(s.done(JobId(4), &JobResult::Done { created: vec![] }, &mut st));
        assert_eq!(c(&st, "/srv/Imágenes").as_deref(), Some("#e5484d"));
    }
}
