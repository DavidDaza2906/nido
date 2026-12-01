//! Idioma de la interfaz. Los textos se escriben en inglés en el código y pasan por [`tr`];
//! con `language = "es"` (o un sistema en español y `language = ""`) se buscan en el catálogo
//! `i18n/es-*.tsv` (una línea por texto: `inglés<TAB>español`, con `\n` y `\t` escapados).
//! Un texto que no está en el catálogo se muestra en inglés.
//!
//! Los textos con valores usan marcadores con nombre y [`fill`]:
//! `fill(tr("{n} items"), &[("n", &n.to_string())])`.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Es,
}

static LANG: AtomicU8 = AtomicU8::new(0);

const CATALOGS: &[&str] =
    &[include_str!("../i18n/es-ui.tsv"), include_str!("../i18n/es-app.tsv"), include_str!("../i18n/es-svc.tsv")];

fn unescape(s: &str) -> String {
    s.replace("\\n", "\n").replace("\\t", "\t").replace("\\\\", "\\")
}

static ES: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    let mut m = HashMap::new();
    for cat in CATALOGS {
        for line in cat.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((en, es)) = line.split_once('\t') {
                m.insert(unescape(en), &*Box::leak(unescape(es).into_boxed_str()));
            }
        }
    }
    m
});

/// El idioma que pide la configuración: `"en"`, `"es"`, o vacío para el del sistema
/// (`LC_ALL`, `LC_MESSAGES`, `LANG`). Cualquier otro idioma cae en inglés.
pub fn resolve(setting: &str) -> Lang {
    let pick = |v: &str| if v.trim().to_ascii_lowercase().starts_with("es") { Lang::Es } else { Lang::En };
    if !setting.trim().is_empty() {
        return pick(setting);
    }
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(v) = std::env::var(var)
            && !v.is_empty()
        {
            return pick(&v);
        }
    }
    Lang::En
}

pub fn set_language(setting: &str) {
    LANG.store(resolve(setting) as u8, Ordering::Relaxed);
}

pub fn set_lang(l: Lang) {
    LANG.store(l as u8, Ordering::Relaxed);
}

pub fn lang() -> Lang {
    if LANG.load(Ordering::Relaxed) == Lang::Es as u8 { Lang::Es } else { Lang::En }
}

/// El texto en el idioma de la interfaz.
pub fn tr(en: &'static str) -> &'static str {
    match lang() {
        Lang::En => en,
        Lang::Es => ES.get(en).copied().unwrap_or(en),
    }
}

/// Como [`tr`], para textos que no son `'static` (etiquetas que vienen de la configuración).
pub fn tr_dyn(en: &str) -> String {
    match lang() {
        Lang::En => en.to_owned(),
        Lang::Es => ES.get(en).map(|s| (*s).to_owned()).unwrap_or_else(|| en.to_owned()),
    }
}

/// Reemplaza cada `{nombre}` del texto por su valor.
pub fn fill(template: &str, vals: &[(&str, &str)]) -> String {
    let mut out = template.to_owned();
    for (k, v) in vals {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resuelve_el_idioma() {
        assert_eq!(resolve("es"), Lang::Es);
        assert_eq!(resolve("es_CO.UTF-8"), Lang::Es);
        assert_eq!(resolve("en"), Lang::En);
        assert_eq!(resolve("fr"), Lang::En);
    }

    #[test]
    fn rellena_marcadores() {
        assert_eq!(fill("{n} items in {dir}", &[("n", "3"), ("dir", "x")]), "3 items in x");
    }

    /// Cada línea del catálogo tiene inglés y español, sin claves repetidas con otra traducción,
    /// y los marcadores `{…}` coinciden.
    #[test]
    fn catalogos_bien_formados() {
        let mut seen: HashMap<String, String> = HashMap::new();
        for cat in CATALOGS {
            for (i, line) in cat.lines().enumerate() {
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let (en, es) =
                    line.split_once('\t').unwrap_or_else(|| panic!("línea {} sin tabulador: {line:?}", i + 1));
                assert!(!en.is_empty() && !es.is_empty(), "línea vacía a medias: {line:?}");
                let marks = |s: &str| {
                    let mut v: Vec<String> =
                        s.split('{').skip(1).filter_map(|p| p.split_once('}').map(|(k, _)| k.to_owned())).collect();
                    v.sort();
                    v
                };
                assert_eq!(marks(en), marks(es), "marcadores distintos en {line:?}");
                if let Some(prev) = seen.insert(en.to_owned(), es.to_owned()) {
                    assert_eq!(prev, es, "{en:?} tiene dos traducciones");
                }
            }
        }
    }
}
