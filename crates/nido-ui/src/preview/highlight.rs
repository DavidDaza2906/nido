//! Resaltado básico de sintaxis: palabras clave, cadenas, comentarios y números para unos
//! pocos lenguajes comunes. No es un parser: un recorrido de izquierda a derecha por línea
//! que arrastra solo lo que cruza líneas (comentarios de bloque y cadenas de varias líneas).
//!
//! Un lenguaje desconocido se pinta plano (el llamador decide con [`lang_for`]).

/// Qué es un trozo de texto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Plain,
    Keyword,
    Str,
    Comment,
    Number,
    /// Identificador que empieza en mayúscula (tipos, constantes).
    Type,
    /// Identificador seguido de `(`.
    Func,
}

/// Un trozo de una línea: bytes `start..end` de ella.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub class: Class,
}

/// Cómo se escribe un lenguaje.
#[derive(Debug)]
pub struct Lang {
    pub name: &'static str,
    keywords: &'static [&'static str],
    line_comments: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    /// Delimitadores de cadena de una línea (`"`, `'`).
    quotes: &'static [char],
    /// Cadenas que siguen en la línea siguiente: `"""`, `'''` o la comilla invertida.
    multiline: &'static [&'static str],
}

const RUST: Lang = Lang {
    name: "rust",
    keywords: &[
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn",
        "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self",
        "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while",
    ],
    line_comments: &["//"],
    block_comment: Some(("/*", "*/")),
    quotes: &['"'],
    multiline: &[],
};

const PYTHON: Lang = Lang {
    name: "python",
    keywords: &[
        "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except",
        "False", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "None", "nonlocal", "not",
        "or", "pass", "raise", "return", "True", "try", "while", "with", "yield",
    ],
    line_comments: &["#"],
    block_comment: None,
    quotes: &['"', '\''],
    multiline: &["\"\"\"", "'''"],
};

const JS: Lang = Lang {
    name: "javascript",
    keywords: &[
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "default",
        "delete",
        "do",
        "else",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "function",
        "if",
        "import",
        "in",
        "instanceof",
        "interface",
        "let",
        "new",
        "null",
        "of",
        "return",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "type",
        "typeof",
        "undefined",
        "var",
        "void",
        "while",
        "yield",
    ],
    line_comments: &["//"],
    block_comment: Some(("/*", "*/")),
    quotes: &['"', '\''],
    multiline: &["`"],
};

const C: Lang = Lang {
    name: "c",
    keywords: &[
        "auto",
        "bool",
        "break",
        "case",
        "char",
        "class",
        "const",
        "continue",
        "default",
        "do",
        "double",
        "else",
        "enum",
        "extern",
        "false",
        "float",
        "for",
        "goto",
        "if",
        "inline",
        "int",
        "long",
        "namespace",
        "new",
        "nullptr",
        "private",
        "public",
        "return",
        "short",
        "signed",
        "sizeof",
        "static",
        "struct",
        "switch",
        "template",
        "this",
        "true",
        "typedef",
        "union",
        "unsigned",
        "using",
        "virtual",
        "void",
        "volatile",
        "while",
    ],
    line_comments: &["//"],
    block_comment: Some(("/*", "*/")),
    quotes: &['"', '\''],
    multiline: &[],
};

const JAVA: Lang = Lang {
    name: "java",
    keywords: &[
        "abstract",
        "boolean",
        "break",
        "byte",
        "case",
        "catch",
        "char",
        "class",
        "continue",
        "default",
        "do",
        "double",
        "else",
        "enum",
        "extends",
        "false",
        "final",
        "finally",
        "float",
        "for",
        "if",
        "implements",
        "import",
        "instanceof",
        "int",
        "interface",
        "long",
        "new",
        "null",
        "package",
        "private",
        "protected",
        "public",
        "return",
        "short",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "throws",
        "true",
        "try",
        "void",
        "while",
    ],
    line_comments: &["//"],
    block_comment: Some(("/*", "*/")),
    quotes: &['"', '\''],
    multiline: &[],
};

const GO: Lang = Lang {
    name: "go",
    keywords: &[
        "break",
        "case",
        "chan",
        "const",
        "continue",
        "default",
        "defer",
        "else",
        "false",
        "for",
        "func",
        "go",
        "goto",
        "if",
        "import",
        "interface",
        "map",
        "nil",
        "package",
        "range",
        "return",
        "select",
        "struct",
        "switch",
        "true",
        "type",
        "var",
    ],
    line_comments: &["//"],
    block_comment: Some(("/*", "*/")),
    quotes: &['"', '\''],
    multiline: &["`"],
};

const SHELL: Lang = Lang {
    name: "shell",
    keywords: &[
        "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if", "in", "local", "return",
        "set", "then", "unset", "until", "while", "end", "begin", "switch",
    ],
    line_comments: &["#"],
    block_comment: None,
    quotes: &['"', '\''],
    multiline: &[],
};

const LUA: Lang = Lang {
    name: "lua",
    keywords: &[
        "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if", "in", "local", "nil",
        "not", "or", "repeat", "return", "then", "true", "until", "while",
    ],
    line_comments: &["--"],
    block_comment: Some(("--[[", "]]")),
    quotes: &['"', '\''],
    multiline: &[],
};

const TOML: Lang = Lang {
    name: "toml",
    keywords: &["true", "false"],
    line_comments: &["#"],
    block_comment: None,
    quotes: &['"', '\''],
    multiline: &["\"\"\"", "'''"],
};

const JSON: Lang = Lang {
    name: "json",
    keywords: &["true", "false", "null"],
    line_comments: &[],
    block_comment: None,
    quotes: &['"'],
    multiline: &[],
};

const YAML: Lang = Lang {
    name: "yaml",
    keywords: &["true", "false", "null", "yes", "no"],
    line_comments: &["#"],
    block_comment: None,
    quotes: &['"', '\''],
    multiline: &[],
};

/// El lenguaje de un nombre (`rust`) o de una extensión (`rs`). `None` = pintar plano.
pub fn lang_for(name: &str) -> Option<&'static Lang> {
    Some(match name.to_ascii_lowercase().as_str() {
        "rust" | "rs" => &RUST,
        "python" | "py" | "pyw" => &PYTHON,
        "javascript" | "js" | "mjs" | "jsx" | "typescript" | "ts" | "tsx" => &JS,
        "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "hh" | "cs" | "kt" => &C,
        "java" => &JAVA,
        "go" => &GO,
        "shell" | "sh" | "bash" | "zsh" | "fish" => &SHELL,
        "lua" => &LUA,
        "toml" | "ini" | "conf" => &TOML,
        "json" | "jsonc" => &JSON,
        "yaml" | "yml" => &YAML,
        _ => return None,
    })
}

/// El lenguaje a partir del nombre del archivo (su extensión).
pub fn lang_name_for_file(file_name: &str) -> Option<&'static str> {
    let (_, ext) = file_name.rsplit_once('.')?;
    lang_for(ext).map(|l| l.name)
}

/// Ancho de una tabulación al pintar.
pub const TAB: usize = 4;

/// Resalta `text` línea por línea. Cada línea devuelve sus trozos (contiguos y sin huecos);
/// las líneas vacías devuelven un vector vacío. Se detiene en `max_lines`.
pub fn highlight(text: &str, lang: &Lang, max_lines: usize) -> Vec<Vec<Span>> {
    let mut out = Vec::new();
    // Lo que cruza líneas: dentro de un comentario de bloque, o de una cadena multilínea.
    let mut in_block = false;
    let mut in_multi: Option<&'static str> = None;
    for line in text.lines().take(max_lines) {
        let mut spans: Vec<Span> = Vec::new();
        let mut push = |start: usize, end: usize, class: Class| {
            if start >= end {
                return;
            }
            match spans.last_mut() {
                Some(l) if l.class == class && l.end == start => l.end = end,
                _ => spans.push(Span { start, end, class }),
            }
        };
        let b = line.as_bytes();
        let mut i = 0;
        while i < line.len() {
            let rest = &line[i..];
            if in_block {
                let close = lang.block_comment.map(|c| c.1).unwrap_or("");
                match rest.find(close).filter(|_| !close.is_empty()) {
                    Some(p) => {
                        push(i, i + p + close.len(), Class::Comment);
                        i += p + close.len();
                        in_block = false;
                    }
                    None => {
                        push(i, line.len(), Class::Comment);
                        i = line.len();
                    }
                }
                continue;
            }
            if let Some(delim) = in_multi {
                match rest.find(delim) {
                    Some(p) => {
                        push(i, i + p + delim.len(), Class::Str);
                        i += p + delim.len();
                        in_multi = None;
                    }
                    None => {
                        push(i, line.len(), Class::Str);
                        i = line.len();
                    }
                }
                continue;
            }
            if let Some((open, _)) = lang.block_comment
                && rest.starts_with(open)
            {
                in_block = true;
                push(i, i + open.len(), Class::Comment);
                i += open.len();
                continue;
            }
            if lang.line_comments.iter().any(|c| rest.starts_with(c)) {
                push(i, line.len(), Class::Comment);
                break;
            }
            if let Some(m) = lang.multiline.iter().find(|m| rest.starts_with(**m)) {
                in_multi = Some(m);
                push(i, i + m.len(), Class::Str);
                i += m.len();
                continue;
            }
            let Some(c) = rest.chars().next() else { break };
            if lang.quotes.contains(&c) {
                // Hasta la comilla de cierre (con escapes `\x`); si no cierra, hasta el final.
                let mut j = i + c.len_utf8();
                let mut closed = false;
                while j < line.len() {
                    let Some(d) = line[j..].chars().next() else { break };
                    j += d.len_utf8();
                    if d == '\\' {
                        j += line[j..].chars().next().map_or(0, char::len_utf8);
                    } else if d == c {
                        closed = true;
                        break;
                    }
                }
                // Un apóstrofo suelto (lifetime de Rust, `don't`) no abre una cadena.
                if !closed && c == '\'' {
                    push(i, i + 1, Class::Plain);
                    i += 1;
                    continue;
                }
                let end = j.min(line.len());
                push(i, end, Class::Str);
                i = end;
                continue;
            }
            if c.is_ascii_digit() {
                let mut j = i;
                while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] == b'.') {
                    j += 1;
                }
                push(i, j, Class::Number);
                i = j;
                continue;
            }
            if c.is_alphabetic() || c == '_' {
                let mut j = i;
                for (o, ch) in rest.char_indices() {
                    if ch.is_alphanumeric() || ch == '_' {
                        j = i + o + ch.len_utf8();
                    } else {
                        break;
                    }
                }
                let word = &line[i..j];
                let class = if lang.keywords.contains(&word) {
                    Class::Keyword
                } else if line[j..].starts_with('(') {
                    Class::Func
                } else if c.is_uppercase() {
                    Class::Type
                } else {
                    Class::Plain
                };
                push(i, j, class);
                i = j;
                continue;
            }
            push(i, i + c.len_utf8(), Class::Plain);
            i += c.len_utf8();
        }
        out.push(spans);
    }
    out
}

/// Cómo se ve una línea del Markdown ya convertido a texto por el plugin `preview-md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MdLine {
    Normal,
    /// Un título (la línea siguiente es su subrayado `═══`/`───`).
    Heading,
    /// El subrayado de un título: se pinta como una raya fina.
    Rule,
    /// Dentro de un bloque de código (`│ …`, `┌────`, `└────`).
    Code,
    /// Un elemento de lista (`• `, `☐ `, `☑ `) o una cita (`▍ `).
    Marker,
}

/// Clasifica las líneas del texto que devuelve `preview-md` (y cualquier texto parecido).
pub fn markdown_lines(text: &str, max_lines: usize) -> Vec<MdLine> {
    let lines: Vec<&str> = text.lines().take(max_lines).collect();
    let is_rule = |l: &str| !l.is_empty() && l.chars().all(|c| c == '═' || c == '─');
    let mut out = Vec::with_capacity(lines.len());
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        let c = if is_rule(l) {
            MdLine::Rule
        } else if l.starts_with('│') || l.starts_with('┌') || l.starts_with('└') {
            MdLine::Code
        } else if !l.is_empty() && lines.get(i + 1).is_some_and(|n| is_rule(n)) {
            MdLine::Heading
        } else if t.starts_with("• ") || t.starts_with("☐ ") || t.starts_with("☑ ") || t.starts_with("▍ ") {
            MdLine::Marker
        } else {
            MdLine::Normal
        };
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classes(line: &str, lang: &str) -> Vec<(String, Class)> {
        let l = lang_for(lang).unwrap();
        highlight(line, l, 10)[0].iter().map(|s| (line[s.start..s.end].to_string(), s.class)).collect()
    }

    #[test]
    fn rust_basico() {
        let c = classes("fn main() { let x = 42; // hola", "rust");
        assert!(c.contains(&("fn".into(), Class::Keyword)));
        assert!(c.contains(&("main".into(), Class::Func)));
        assert!(c.contains(&("42".into(), Class::Number)));
        assert!(c.contains(&("// hola".into(), Class::Comment)));
    }

    #[test]
    fn cadenas_y_escapes() {
        let c = classes(r#"let s = "a\"b"; x"#, "rust");
        assert!(c.contains(&(r#""a\"b""#.into(), Class::Str)));
    }

    #[test]
    fn lifetime_no_es_cadena() {
        let c = classes("fn f<'a>(x: &'a str)", "rust");
        assert!(c.iter().all(|(_, k)| *k != Class::Str), "{c:?}");
    }

    #[test]
    fn comentario_de_bloque_cruza_lineas() {
        let l = lang_for("c").unwrap();
        let h = highlight("a /* x\ny */ b", l, 10);
        assert_eq!(h[1][0].class, Class::Comment);
        assert_eq!(h[1].last().unwrap().class, Class::Plain);
    }

    #[test]
    fn python_triple_cruza_lineas() {
        let l = lang_for("py").unwrap();
        let h = highlight("x = \"\"\"a\nb\"\"\"\ny = 1", l, 10);
        assert_eq!(h[1][0].class, Class::Str);
        assert!(h[2].iter().any(|s| s.class == Class::Number));
    }

    #[test]
    fn spans_contiguos_sin_huecos() {
        let l = lang_for("rust").unwrap();
        let src = "pub fn área(x: u32) -> u32 { x * 2 } // ñandú \"x\"";
        let h = highlight(src, l, 10);
        let mut pos = 0;
        for s in &h[0] {
            assert_eq!(s.start, pos);
            pos = s.end;
        }
        assert_eq!(pos, src.len());
    }

    #[test]
    fn extension_y_nombre() {
        assert_eq!(lang_name_for_file("main.rs"), Some("rust"));
        assert_eq!(lang_name_for_file("x.tar.gz"), None);
        assert!(lang_for("markdown").is_none());
    }

    #[test]
    fn markdown_titulo_y_codigo() {
        let t = "Título\n══════\n\n• uno\n┌────\n│ let x\n└────";
        let m = markdown_lines(t, 100);
        assert_eq!(m[0], MdLine::Heading);
        assert_eq!(m[1], MdLine::Rule);
        assert_eq!(m[3], MdLine::Marker);
        assert_eq!(m[5], MdLine::Code);
    }
}
