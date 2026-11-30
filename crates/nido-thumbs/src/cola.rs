//! La cola de trabajos con prioridad a lo visible. Estructura pura (sin hilos): el servicio la
//! guarda detrás de un `Mutex` y la prueba se hace sin esperar a nadie.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trabajo {
    pub ruta: PathBuf,
    pub size: u32,
    pub mtime: Option<SystemTime>,
    /// La de la vista previa: primero, y no se descarta por no estar en lo visible.
    pub urgente: bool,
}

#[derive(Default)]
pub struct Cola {
    trabajos: Vec<Trabajo>,
    /// Lo visible ahora y su posición en la lista (0 = el primero). `None` = la UI todavía no
    /// ha dicho qué ve: no se descarta nada.
    visibles: Option<HashMap<PathBuf, usize>>,
    /// Índice de `trabajos` para que `encolar` (que corre en `handle`) sea O(1).
    en_cola: HashSet<(PathBuf, u32)>,
    en_curso: HashSet<(PathBuf, u32)>,
    /// La ruta urgente vigente (la última pedida así).
    urgente: Option<PathBuf>,
    pub cerrada: bool,
}

impl Cola {
    /// Agrega un trabajo. `false` si ya estaba en la cola o en proceso.
    ///
    /// Pedir una miniatura cuenta como "la quiero ahora": si la UI ya había informado de lo
    /// visible y esta ruta no estaba, se agrega al final de lo visible (hasta el próximo
    /// `ThumbsVisible`, que reemplaza todo).
    pub fn encolar(&mut self, mut t: Trabajo) -> bool {
        if t.urgente {
            // Solo una urgente a la vez: la anterior pasa a ser normal.
            self.urgente = Some(t.ruta.clone());
            let r = t.ruta.clone();
            for x in &mut self.trabajos {
                x.urgente = x.ruta == r;
                if x.urgente && x.size == t.size {
                    return false;
                }
            }
        } else if self.urgente.as_ref() == Some(&t.ruta) {
            t.urgente = true;
        }
        let clave = (t.ruta.clone(), t.size);
        if self.en_curso.contains(&clave) || !self.en_cola.insert(clave) {
            return false;
        }
        if let Some(v) = &mut self.visibles {
            v.entry(t.ruta.clone()).or_insert(usize::MAX);
        }
        self.trabajos.push(t);
        true
    }

    /// Reemplaza lo visible y descarta de la cola lo que ya no lo está. Devuelve cuántos
    /// trabajos se descartaron.
    pub fn fijar_visibles(&mut self, rutas: Vec<PathBuf>) -> usize {
        let mut mapa = HashMap::with_capacity(rutas.len());
        for (i, r) in rutas.into_iter().enumerate() {
            mapa.entry(r).or_insert(i);
        }
        let antes = self.trabajos.len();
        let en_cola = &mut self.en_cola;
        self.trabajos.retain(|t| {
            let queda = t.urgente || mapa.contains_key(&t.ruta);
            if !queda {
                en_cola.remove(&(t.ruta.clone(), t.size));
            }
            queda
        });
        self.visibles = Some(mapa);
        antes - self.trabajos.len()
    }

    /// Saca el más urgente: el que ocupa un lugar más arriba en lo visible; a igual lugar, el
    /// más antiguo. Lo marca en curso.
    pub fn siguiente(&mut self) -> Option<Trabajo> {
        let rank = |t: &Trabajo| {
            if t.urgente {
                return 0;
            }
            self.visibles.as_ref().and_then(|v| v.get(&t.ruta).copied()).map_or(usize::MAX, |i| i.saturating_add(1))
        };
        let mut mejor: Option<(usize, usize)> = None;
        for (i, t) in self.trabajos.iter().enumerate() {
            let r = rank(t);
            if mejor.is_none_or(|(_, mr)| r < mr) {
                mejor = Some((i, r));
            }
        }
        let (i, _) = mejor?;
        let t = self.trabajos.remove(i);
        let clave = (t.ruta.clone(), t.size);
        self.en_cola.remove(&clave);
        self.en_curso.insert(clave);
        Some(t)
    }

    /// Como [`Cola::siguiente`], pero solo si la más urgente es de la vista previa.
    pub fn siguiente_urgente(&mut self) -> Option<Trabajo> {
        if self.trabajos.iter().any(|t| t.urgente) { self.siguiente() } else { None }
    }

    pub fn terminado(&mut self, t: &Trabajo) {
        self.en_curso.remove(&(t.ruta.clone(), t.size));
    }

    /// Si la UI todavía quiere esta ruta (o aún no ha dicho qué ve).
    pub fn quiere(&self, ruta: &std::path::Path) -> bool {
        self.urgente.as_deref() == Some(ruta) || self.visibles.as_ref().is_none_or(|v| v.contains_key(ruta))
    }

    pub fn pendientes(&self) -> Vec<PathBuf> {
        self.trabajos.iter().map(|t| t.ruta.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(n: &str) -> Trabajo {
        Trabajo { ruta: PathBuf::from(n), size: 128, mtime: None, urgente: false }
    }

    #[test]
    fn la_urgente_va_primero_y_no_se_descarta() {
        let mut c = Cola::default();
        c.fijar_visibles(vec!["a".into(), "b".into()]);
        assert!(c.encolar(t("a")));
        assert!(c.encolar(t("b")));
        assert!(c.encolar(Trabajo { urgente: true, size: 512, ..t("vista") }));
        // Cambia lo visible (se movió la cuadrícula): la urgente sigue.
        c.fijar_visibles(vec!["b".into()]);
        assert!(c.quiere(std::path::Path::new("vista")));
        assert_eq!(c.siguiente().unwrap().ruta, PathBuf::from("vista"));
        assert_eq!(c.siguiente().unwrap().ruta, PathBuf::from("b"));
        // Otra urgente reemplaza a la anterior, que ya no se protege.
        assert!(c.encolar(Trabajo { urgente: true, size: 512, ..t("otra") }));
        assert!(!c.quiere(std::path::Path::new("vista")));
    }

    #[test]
    fn visibles_reordenan_y_descartan() {
        let mut c = Cola::default();
        for n in ["a", "b", "c", "d", "e"] {
            assert!(c.encolar(t(n)));
        }
        assert!(!c.encolar(t("a")), "duplicado");
        let descartados = c.fijar_visibles(vec!["d".into(), "b".into(), "zzz".into()]);
        assert_eq!(descartados, 3);
        assert_eq!(c.pendientes(), vec![PathBuf::from("b"), PathBuf::from("d")]);
        assert_eq!(c.siguiente().unwrap().ruta, PathBuf::from("d"));
        assert_eq!(c.siguiente().unwrap().ruta, PathBuf::from("b"));
        assert!(c.siguiente().is_none());
    }

    #[test]
    fn en_curso_no_se_duplica_y_cancelado_se_nota() {
        let mut c = Cola::default();
        c.encolar(t("a"));
        let x = c.siguiente().unwrap();
        assert!(!c.encolar(t("a")), "ya está en proceso");
        assert!(c.quiere(&x.ruta));
        c.fijar_visibles(vec!["b".into()]);
        assert!(!c.quiere(&x.ruta), "salió de la vista mientras se procesaba");
        c.terminado(&x);
        assert!(c.encolar(t("a")), "ya terminó: se puede volver a pedir");
    }

    #[test]
    fn pedir_tras_visibles_cuenta_como_visible() {
        let mut c = Cola::default();
        c.fijar_visibles(vec!["a".into()]);
        c.encolar(t("n"));
        assert!(c.quiere(std::path::Path::new("n")));
        c.fijar_visibles(vec!["a".into()]);
        assert!(c.pendientes().is_empty());
    }
}
