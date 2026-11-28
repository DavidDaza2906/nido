//! Expansión de `Exec=` según la Desktop Entry Specification y lanzamiento sin shell.

use crate::apps::DesktopEntry;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// Separa un `Exec=` en argumentos: espacios separan, las comillas dobles agrupan y dentro de
/// ellas `\"`, `` \` ``, `\$` y `\\` escapan. Fuera de comillas, `\x` es `x`.
pub fn split_exec(exec: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut started = false;
    let mut quoted = false;
    let mut it = exec.chars();
    while let Some(c) = it.next() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            '\\' => match it.next() {
                Some(n) => {
                    if !quoted || matches!(n, '"' | '`' | '$' | '\\') {
                        cur.push(n);
                    } else {
                        cur.push('\\');
                        cur.push(n);
                    }
                    started = true;
                }
                None => cur.push('\\'),
            },
            c if c.is_whitespace() && !quoted => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(cur);
    }
    out
}

/// `/a b/ñ` → `file:///a%20b/%C3%B1`.
pub fn file_url(p: &Path) -> String {
    let mut s = String::from("file://");
    for &b in p.as_os_str().as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => s.push(b as char),
            _ => s.push_str(&format!("%{b:02X}")),
        }
    }
    s
}

/// Expande el `Exec=` de `app` para abrir `files`. Devuelve una lista de invocaciones:
/// una sola si el `Exec` usa `%F`/`%U` (o ningún código de archivo), una por archivo si usa
/// `%f`/`%u`. Sin archivos, los códigos de archivo desaparecen.
pub fn expand(app: &DesktopEntry, files: &[PathBuf]) -> Vec<Vec<OsString>> {
    let tokens = split_exec(&app.exec);
    let has = |codes: &[&str]| tokens.iter().any(|t| codes.iter().any(|c| t.contains(c)));
    let multi = has(&["%F", "%U"]);
    let single = has(&["%f", "%u"]);
    let groups: Vec<&[PathBuf]> = if files.is_empty() || !(multi || single) {
        vec![&[]]
    } else if multi {
        vec![files]
    } else {
        files.chunks(1).collect()
    };
    groups.into_iter().map(|g| expand_one(&tokens, app, g)).filter(|a: &Vec<OsString>| !a.is_empty()).collect()
}

fn expand_one(tokens: &[String], app: &DesktopEntry, files: &[PathBuf]) -> Vec<OsString> {
    let mut out: Vec<OsString> = Vec::new();
    for t in tokens {
        // Códigos que ocupan un argumento entero.
        match t.as_str() {
            "%F" => {
                out.extend(files.iter().map(|f| f.as_os_str().to_os_string()));
                continue;
            }
            "%U" => {
                out.extend(files.iter().map(|f| OsString::from(file_url(f))));
                continue;
            }
            "%i" => {
                if let Some(i) = app.icon.as_deref().filter(|i| !i.is_empty()) {
                    out.push("--icon".into());
                    out.push(i.into());
                }
                continue;
            }
            _ => {}
        }
        // Códigos incrustados en un argumento (`--file=%f`): se trabaja en bytes.
        let mut arg: Vec<u8> = Vec::new();
        let mut it = t.as_bytes().iter().copied().peekable();
        let mut dropped = false;
        while let Some(b) = it.next() {
            if b != b'%' {
                arg.push(b);
                continue;
            }
            match it.next() {
                Some(b'%') => arg.push(b'%'),
                Some(b'f') | Some(b'F') => {
                    arg.extend(files.first().map(|f| f.as_os_str().as_bytes().to_vec()).unwrap_or_default())
                }
                Some(b'u') | Some(b'U') => {
                    arg.extend(files.first().map(|f| file_url(f).into_bytes()).unwrap_or_default())
                }
                Some(b'c') => arg.extend(app.name.as_bytes()),
                Some(b'k') => arg.extend(app.path.as_os_str().as_bytes()),
                Some(b'i') => arg.extend(app.icon.as_deref().unwrap_or("").as_bytes()),
                // %d %D %n %N %v %m (obsoletos) y cualquier otro: se quitan.
                _ => dropped = true,
            }
        }
        if arg.is_empty() && dropped {
            continue;
        }
        out.push(OsString::from_vec(arg));
    }
    out
}

/// Cómo se lanza algo: sin shell, desacoplado, con el token de activación si lo hay.
pub struct Launch<'a> {
    pub argv: &'a [OsString],
    pub cwd: Option<&'a Path>,
    pub token: Option<&'a str>,
    /// Capturar stdout/stderr (para `Spawn` con respuesta). Si no, van a /dev/null.
    pub capture: bool,
}

/// Lanza el proceso en su propio grupo (no recibe las señales de la terminal de nido) y con
/// stdin cerrado. El llamador debe esperar al hijo ([`reap`]) para no dejar zombis.
pub fn launch(l: &Launch<'_>) -> std::io::Result<Child> {
    let Some((prog, args)) = l.argv.split_first() else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "comando vacío"));
    };
    let mut c = Command::new(prog);
    c.args(args).stdin(Stdio::null()).process_group(0);
    if l.capture {
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
    } else {
        c.stdout(Stdio::null()).stderr(Stdio::null());
    }
    if let Some(d) = l.cwd.filter(|d| d.is_dir()) {
        c.current_dir(d);
    }
    match l.token {
        Some(t) => {
            c.env("XDG_ACTIVATION_TOKEN", t).env("DESKTOP_STARTUP_ID", t);
        }
        // Que un token viejo heredado no se cuele en el programa lanzado.
        None => {
            c.env_remove("XDG_ACTIVATION_TOKEN").env_remove("DESKTOP_STARTUP_ID");
        }
    }
    c.spawn()
}

/// Espera al hijo en un hilo propio para que no quede zombi. Cero CPU: `waitpid` bloquea.
pub fn reap(mut child: Child) {
    let _ = std::thread::Builder::new().name("nido-open-reap".into()).spawn(move || {
        let _ = child.wait();
    });
}

/// Primer argumento legible para mensajes de error.
pub fn display_prog(argv: &[OsString]) -> String {
    argv.first().map(|a| OsStr::to_string_lossy(a).into_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(exec: &str) -> DesktopEntry {
        DesktopEntry {
            id: "x".into(),
            path: "/u/a/x.desktop".into(),
            name: "Equis".into(),
            icon: Some("equis".into()),
            exec: exec.into(),
            ..Default::default()
        }
    }
    fn s(v: Vec<Vec<OsString>>) -> Vec<Vec<String>> {
        v.into_iter().map(|a| a.into_iter().map(|x| x.to_string_lossy().into_owned()).collect()).collect()
    }

    #[test]
    fn comillas_y_escapes() {
        assert_eq!(split_exec(r#"env "A B=c" "x\"y" z\ w"#), ["env", "A B=c", "x\"y", "z w"]);
        assert_eq!(split_exec("  a   b "), ["a", "b"]);
        assert_eq!(split_exec(r#"a "" b"#), ["a", "", "b"]);
    }

    #[test]
    fn url_codificada() {
        assert_eq!(file_url(Path::new("/a b/ñ%")), "file:///a%20b/%C3%B1%25");
    }

    #[test]
    fn f_minuscula_lanza_una_vez_por_archivo() {
        let r = s(expand(&app("ed %f"), &["/a".into(), "/b c".into()]));
        assert_eq!(r, [vec!["ed", "/a"], vec!["ed", "/b c"]]);
    }

    #[test]
    fn f_mayuscula_junta_todo() {
        let r = s(expand(&app("ed %F"), &["/a".into(), "/b".into()]));
        assert_eq!(r, [vec!["ed", "/a", "/b"]]);
        let r = s(expand(&app("ed %U"), &["/a b".into()]));
        assert_eq!(r, [vec!["ed", "file:///a%20b"]]);
    }

    #[test]
    fn otros_codigos() {
        let r = s(expand(&app("ed %i --nombre=%c --ruta=%k --f=%f 100%% %n"), &["/q".into()]));
        assert_eq!(r, [vec!["ed", "--icon", "equis", "--nombre=Equis", "--ruta=/u/a/x.desktop", "--f=/q", "100%"]]);
    }

    #[test]
    fn sin_archivos_o_sin_codigo() {
        assert_eq!(s(expand(&app("ed %F"), &[])), [vec!["ed"]]);
        assert_eq!(s(expand(&app("ed"), &["/a".into(), "/b".into()])), [vec!["ed"]]);
    }
}
