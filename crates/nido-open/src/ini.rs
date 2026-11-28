//! Lectura mínima de archivos tipo INI de freedesktop (`.desktop`, `mimeapps.list`) y edición
//! que conserva lo que no se toca (comentarios, orden, grupos ajenos).

/// Un grupo `[Nombre]` con sus pares clave/valor en orden. Las líneas de comentario y vacías
/// se descartan al leer (solo la edición las conserva).
#[derive(Debug, Default, Clone)]
pub struct Group {
    pub name: String,
    pub entries: Vec<(String, String)>,
}

impl Group {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

pub fn parse(text: &str) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let name = rest.trim_end().trim_end_matches(']').to_string();
            out.push(Group { name, entries: Vec::new() });
        } else if let (Some((k, v)), Some(g)) = (line.split_once('='), out.last_mut()) {
            g.entries.push((k.trim().to_string(), v.trim_start().to_string()));
        }
    }
    out
}

/// Lista separada por `;` con `\;` como escape. Descarta vacíos.
pub fn split_list(v: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut it = v.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some(';') => cur.push(';'),
                Some(o) => {
                    cur.push('\\');
                    cur.push(o);
                }
                None => cur.push('\\'),
            },
            ';' => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out.retain(|s| !s.is_empty());
    out
}

/// Deshace los escapes de una cadena de valor (`\s \n \t \r \\`).
pub fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Documento editable por líneas: cambia o agrega `clave=valor` en un grupo sin tocar el resto.
#[derive(Debug, Default)]
pub struct Editable {
    lines: Vec<String>,
}

impl Editable {
    pub fn from_text(text: &str) -> Self {
        Editable { lines: text.lines().map(str::to_string).collect() }
    }

    pub fn to_text(&self) -> String {
        let mut s = self.lines.join("\n");
        if !s.is_empty() {
            s.push('\n');
        }
        s
    }

    /// (inicio, fin) de las líneas del contenido de un grupo; `fin` es exclusivo y no incluye
    /// las líneas en blanco finales.
    fn group_range(&self, group: &str) -> Option<(usize, usize)> {
        let hdr = format!("[{group}]");
        let start = self.lines.iter().position(|l| l.trim() == hdr)? + 1;
        let mut end = self.lines[start..]
            .iter()
            .position(|l| l.trim_start().starts_with('['))
            .map_or(self.lines.len(), |i| start + i);
        while end > start && self.lines[end - 1].trim().is_empty() {
            end -= 1;
        }
        Some((start, end))
    }

    pub fn get(&self, group: &str, key: &str) -> Option<String> {
        let (s, e) = self.group_range(group)?;
        self.lines[s..e].iter().find_map(|l| {
            let (k, v) = l.split_once('=')?;
            (k.trim() == key && !l.trim_start().starts_with('#')).then(|| v.trim_start().to_string())
        })
    }

    /// Fija o crea `key=value`. Con `value = None` borra la clave.
    pub fn set(&mut self, group: &str, key: &str, value: Option<&str>) {
        let Some((s, e)) = self.group_range(group) else {
            if let Some(v) = value {
                if self.lines.last().is_some_and(|l| !l.trim().is_empty()) {
                    self.lines.push(String::new());
                }
                self.lines.push(format!("[{group}]"));
                self.lines.push(format!("{key}={v}"));
            }
            return;
        };
        let idx = (s..e).find(|&i| {
            let l = &self.lines[i];
            !l.trim_start().starts_with('#') && l.split_once('=').is_some_and(|(k, _)| k.trim() == key)
        });
        match (idx, value) {
            (Some(i), Some(v)) => self.lines[i] = format!("{key}={v}"),
            (Some(i), None) => {
                self.lines.remove(i);
            }
            (None, Some(v)) => self.lines.insert(e, format!("{key}={v}")),
            (None, None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lectura_y_listas() {
        let g = parse("# c\n[Desktop Entry]\nName=Foo\nMimeType=a/b;c/d\\;e;\n\n[Otro]\nX=1\n");
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].get("Name"), Some("Foo"));
        assert_eq!(split_list(g[0].get("MimeType").unwrap()), ["a/b", "c/d;e"]);
        assert_eq!(unescape("a\\sb\\\\c"), "a b\\c");
    }

    #[test]
    fn edicion_conserva_el_resto() {
        let mut e = Editable::from_text(
            "# hola\n[Default Applications]\na/b=x.desktop\n\n[Added Associations]\na/b=y.desktop;\n",
        );
        e.set("Default Applications", "a/b", Some("z.desktop"));
        e.set("Default Applications", "c/d", Some("w.desktop"));
        e.set("Removed Associations", "q/r", Some("n.desktop;"));
        e.set("Added Associations", "a/b", None);
        assert_eq!(
            e.to_text(),
            "# hola\n[Default Applications]\na/b=z.desktop\nc/d=w.desktop\n\n[Added Associations]\n\n[Removed Associations]\nq/r=n.desktop;\n"
        );
        assert_eq!(e.get("Default Applications", "c/d").as_deref(), Some("w.desktop"));
    }
}
