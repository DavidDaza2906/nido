//! Rutas XDG que usa el crate, configurables para poder probar sin tocar el HOME real.

use std::path::{Path, PathBuf};

/// Dónde buscar y dónde escribir. `from_env()` lee el entorno XDG; los tests arman una
/// instancia a mano apuntando a directorios temporales.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenPaths {
    /// `$XDG_DATA_HOME` (`~/.local/share`): aquí se buscan `applications/` y `mime/` del usuario.
    pub data_home: PathBuf,
    /// `$XDG_DATA_DIRS`, en orden de prioridad (sin incluir `data_home`).
    pub data_dirs: Vec<PathBuf>,
    /// `$XDG_CONFIG_HOME` (`~/.config`): ahí escribe `SetDefaultApp`.
    pub config_home: PathBuf,
    /// `$XDG_CONFIG_DIRS` (sin incluir `config_home`).
    pub config_dirs: Vec<PathBuf>,
    /// Escritorios actuales (`$XDG_CURRENT_DESKTOP` en minúsculas), para `<desktop>-mimeapps.list`.
    pub desktops: Vec<String>,
    /// Idiomas preferidos para `Name[xx]`, del más específico al más general (`es_CO`, `es`).
    pub langs: Vec<String>,
}

impl OpenPaths {
    /// Lee `XDG_*`, `HOME` y `LANG` con los valores por defecto de la especificación.
    pub fn from_env() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let abs = |name: &str| {
            std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute() && !p.as_os_str().is_empty())
        };
        let list = |name: &str, default: &[&str]| -> Vec<PathBuf> {
            let v = std::env::var_os(name).filter(|v| !v.is_empty());
            match v {
                Some(v) => std::env::split_paths(&v).filter(|p| p.is_absolute()).collect(),
                None => default.iter().map(PathBuf::from).collect(),
            }
        };
        let desktops = std::env::var("XDG_CURRENT_DESKTOP")
            .map(|v| v.split(':').filter(|s| !s.is_empty()).map(str::to_lowercase).collect())
            .unwrap_or_default();
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|n| std::env::var(n).ok())
            .find(|v| !v.is_empty())
            .unwrap_or_default();
        OpenPaths {
            data_home: abs("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")),
            data_dirs: list("XDG_DATA_DIRS", &["/usr/local/share", "/usr/share"]),
            config_home: abs("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
            config_dirs: list("XDG_CONFIG_DIRS", &["/etc/xdg"]),
            desktops,
            langs: langs_from_locale(&locale),
        }
    }

    /// Todos los directorios de datos, el del usuario primero.
    pub fn all_data(&self) -> impl Iterator<Item = &Path> {
        std::iter::once(self.data_home.as_path()).chain(self.data_dirs.iter().map(|p| p.as_path()))
    }

    /// Los `mimeapps.list` en orden de prioridad (XDG mime-apps-spec): configuración del
    /// usuario, configuración del sistema y, por compatibilidad, `applications/` en los datos.
    /// Para cada directorio va primero `<escritorio>-mimeapps.list` y luego `mimeapps.list`.
    pub fn mimeapps_files(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = vec![self.config_home.clone()];
        dirs.extend(self.config_dirs.iter().cloned());
        dirs.extend(self.all_data().map(|d| d.join("applications")));
        let mut out = Vec::new();
        for d in dirs {
            for de in &self.desktops {
                out.push(d.join(format!("{de}-mimeapps.list")));
            }
            out.push(d.join("mimeapps.list"));
        }
        out
    }

    /// El `mimeapps.list` del usuario, el único que escribe `SetDefaultApp`.
    pub fn user_mimeapps(&self) -> PathBuf {
        self.config_home.join("mimeapps.list")
    }
}

/// `es_CO.UTF-8@euro` → `["es_CO", "es"]`.
fn langs_from_locale(loc: &str) -> Vec<String> {
    let base = loc.split(['.', '@']).next().unwrap_or("");
    if base.is_empty() || base == "C" || base == "POSIX" {
        return Vec::new();
    }
    let mut out = vec![base.to_string()];
    if let Some((l, _)) = base.split_once('_') {
        out.push(l.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idiomas() {
        assert_eq!(langs_from_locale("es_CO.UTF-8"), ["es_CO", "es"]);
        assert_eq!(langs_from_locale("en_US.UTF-8@x"), ["en_US", "en"]);
        assert!(langs_from_locale("C").is_empty());
        assert!(langs_from_locale("").is_empty());
    }

    #[test]
    fn orden_de_mimeapps() {
        let p = OpenPaths {
            data_home: "/h/share".into(),
            data_dirs: vec!["/usr/share".into()],
            config_home: "/h/config".into(),
            config_dirs: vec!["/etc/xdg".into()],
            desktops: vec!["hyprland".into()],
            langs: vec![],
        };
        let f: Vec<_> = p.mimeapps_files().iter().map(|p| p.to_string_lossy().into_owned()).collect();
        assert_eq!(f[0], "/h/config/hyprland-mimeapps.list");
        assert_eq!(f[1], "/h/config/mimeapps.list");
        assert_eq!(f[2], "/etc/xdg/hyprland-mimeapps.list");
        assert_eq!(f.last().unwrap(), "/usr/share/applications/mimeapps.list");
        assert_eq!(f.len(), 8);
    }
}
