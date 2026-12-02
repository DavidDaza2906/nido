//! Expansión de `Exec=` según la Desktop Entry Specification y lanzamiento sin shell.

use crate::apps::DesktopEntry;
use nido_core::i18n::tr;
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

/// Los códigos de campo (`%x`) de un argumento de `Exec=`, sin contar `%%`.
fn codes(t: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut it = t.bytes();
    while let Some(b) = it.next() {
        if b == b'%'
            && let Some(c) = it.next()
            && c != b'%'
        {
            out.push(c);
        }
    }
    out
}

/// Los shells que reciben un programa como texto con `-c`.
const SHELLS: &[&str] = &["sh", "bash", "dash", "zsh", "ksh", "mksh", "ash", "fish", "busybox"];

/// Programas que ejecutan como orden de shell lo que va tras el destino (`ssh host orden`).
const REMOTOS: &[&str] = &["ssh", "mosh"];

/// Si el argumento `i` es texto que alguien va a interpretar como código de shell:
/// - el que sigue a un `-c` (o `-ec`, `-lc`…) de un shell que aparece antes en la línea, aunque
///   vaya detrás de un lanzador (`env FOO=1 sh -c %f`, `nice bash -c …`, `busybox sh -c …`);
/// - el que sigue a un `-c`/`--command` de cualquier programa (`su -c %f`, `runuser -c`,
///   `sudo -u x sh -c`…), o un `--command=…` entero: esos programas lo pasan a un shell;
/// - lo que va tras el destino de `ssh`/`mosh`, que el lado remoto corre con su shell.
///
/// Ahí un nombre como `$(rm -rf ~).txt` se ejecutaría: todos los códigos de campo (archivo,
/// URL, `%c`, `%k`, `%i`) se ponen entre comillas de shell. A cualquier otro programa el valor
/// le llega crudo como un argumento propio, tenga o no espacios.
fn shell_text(tokens: &[String], i: usize) -> bool {
    if i == 0 {
        return false;
    }
    let base = |t: &String| Path::new(t).file_name().and_then(OsStr::to_str).map(str::to_owned).unwrap_or_default();
    let es_shell = |t: &String| SHELLS.contains(&base(t).as_str());
    let es_c =
        |t: &String| t == "--command" || t.strip_prefix('-').is_some_and(|f| !f.starts_with('-') && f.contains('c'));
    if tokens[i].starts_with("--command=") || es_c(&tokens[i - 1]) && !tokens[i - 1].contains('=') {
        // `prog -c TEXTO`: el texto de un `-c` siempre es código (su, runuser, shells).
        // Salvo que el `-c` sea de un shell y ya hubo otro antes (entonces es `$0`, `$1`…).
        if let Some(sh) = tokens[..i].iter().position(es_shell)
            && let Some(k) = tokens[sh + 1..i].iter().position(es_c)
        {
            return sh + 1 + k + 1 == i;
        }
        return true;
    }
    if let Some(r) = tokens[..i].iter().position(|t| REMOTOS.contains(&base(t).as_str())) {
        // El primer argumento que no es opción es el destino; todo lo de después es la orden.
        return tokens[r + 1..i].iter().any(|t| !t.starts_with('-'));
    }
    let Some(sh) = tokens[..i].iter().position(es_shell) else {
        return false;
    };
    tokens[sh + 1..i].iter().position(es_c).is_some_and(|k| sh + 1 + k + 1 == i)
}

/// `x` entre comillas simples de shell: `it's` → `'it'\''s'`.
fn shell_quote(x: &[u8]) -> Vec<u8> {
    let mut out = vec![b'\''];
    for &b in x {
        if b == b'\'' {
            out.extend_from_slice(b"'\\''");
        } else {
            out.push(b);
        }
    }
    out.push(b'\'');
    out
}

/// Una ruta como argumento: siempre absoluta, así un archivo llamado `-rf` o `--help` nunca se
/// toma como una opción del programa (`./-rf` sería relativa a la carpeta de trabajo de nido).
fn file_arg(f: &Path) -> PathBuf {
    if f.is_absolute() {
        return f.to_path_buf();
    }
    std::path::absolute(f).unwrap_or_else(|_| Path::new("/").join(f))
}

/// Expande el `Exec=` de `app` para abrir `files`. Devuelve una lista de invocaciones:
/// una sola si el `Exec` usa `%F`/`%U` (o ningún código de archivo), una por archivo si usa
/// `%f`/`%u`. Sin archivos, los códigos de archivo desaparecen.
///
/// Sin shell: cada archivo es un argumento entero (con `;`, `$()`, comillas o espacios en el
/// nombre no pasa nada). Solo si el `Exec` mete el archivo dentro del texto de un shell
/// ([`shell_text`]) se le ponen comillas de shell.
pub fn expand(app: &DesktopEntry, files: &[PathBuf]) -> Vec<Vec<OsString>> {
    let tokens = split_exec(&app.exec);
    let files: Vec<PathBuf> = files.iter().map(|f| file_arg(f)).collect();
    let all: Vec<u8> = tokens.iter().flat_map(|t| codes(t)).collect();
    let multi = all.iter().any(|c| matches!(c, b'F' | b'U'));
    let single = all.iter().any(|c| matches!(c, b'f' | b'u'));
    let groups: Vec<&[PathBuf]> = if files.is_empty() || !(multi || single) {
        vec![&[]]
    } else if multi {
        vec![&files]
    } else {
        files.chunks(1).collect()
    };
    groups.into_iter().map(|g| expand_one(&tokens, app, g)).filter(|a: &Vec<OsString>| !a.is_empty()).collect()
}

fn expand_one(tokens: &[String], app: &DesktopEntry, files: &[PathBuf]) -> Vec<OsString> {
    let mut out: Vec<OsString> = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        let quote = i > 0 && shell_text(tokens, i);
        let val = |v: Vec<u8>| if quote { shell_quote(&v) } else { v };
        // Códigos que ocupan un argumento entero.
        match t.as_str() {
            "%F" => {
                out.extend(files.iter().map(|f| OsString::from_vec(val(f.as_os_str().as_bytes().to_vec()))));
                continue;
            }
            "%U" => {
                out.extend(files.iter().map(|f| OsString::from_vec(val(file_url(f).into_bytes()))));
                continue;
            }
            "%i" => {
                if let Some(i) = app.icon.as_deref().filter(|i| !i.is_empty()) {
                    out.push("--icon".into());
                    out.push(OsString::from_vec(val(i.as_bytes().to_vec())));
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
                    arg.extend(files.first().map(|f| val(f.as_os_str().as_bytes().to_vec())).unwrap_or_default())
                }
                Some(b'u') | Some(b'U') => {
                    arg.extend(files.first().map(|f| val(file_url(f).into_bytes())).unwrap_or_default())
                }
                // `%c`, `%k` y `%i` también vienen de fuera (el nombre de la carpeta de la app,
                // su `Name=`): en texto de shell van entre comillas como un archivo.
                Some(b'c') => arg.extend(val(app.name.as_bytes().to_vec())),
                Some(b'k') => arg.extend(val(app.path.as_os_str().as_bytes().to_vec())),
                Some(b'i') => arg.extend(val(app.icon.as_deref().unwrap_or("").as_bytes().to_vec())),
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
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, tr("empty command")));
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

    /// Nombres de archivo hechos para romper un shell o pasar por opciones.
    const HOSTILES: &[&str] =
        &["/t/a;rm -rf ~", "/t/$(touch pwned)", "/t/`id`", "/t/it's \"x\"", "/t/a b  c", "/t/a\nb", "/t/%f %u %%"];

    #[test]
    fn nombres_hostiles_van_enteros_sin_shell() {
        let files: Vec<PathBuf> = HOSTILES.iter().map(PathBuf::from).collect();
        let r = s(expand(&app("ed %F"), &files));
        assert_eq!(r.len(), 1);
        assert_eq!(r[0][1..], HOSTILES.iter().map(|h| h.to_string()).collect::<Vec<_>>()[..]);
        let r = s(expand(&app("ed --file=%f"), &files));
        assert_eq!(r.len(), HOSTILES.len());
        for (a, h) in r.iter().zip(HOSTILES) {
            assert_eq!(a, &vec!["ed".to_string(), format!("--file={h}")]);
        }
        // %U: la URL lleva todo escapado.
        let r = s(expand(&app("ed %U"), &files));
        for a in &r[0][1..] {
            assert!(a.starts_with("file:///t/"), "{a}");
            assert!(!a.contains([';', '$', '`', '\'', '"', ' ', '\n']), "{a}");
        }
    }

    #[test]
    fn archivo_que_parece_opcion_no_es_opcion() {
        for name in ["-rf", "--help", "-", "--"] {
            let r = s(expand(&app("ed %f"), &[PathBuf::from(name)]));
            let arg = &r[0][1];
            assert!(arg.starts_with('/'), "{name} → {arg}");
            assert!(arg.ends_with(&format!("/{name}")), "{name} → {arg}");
            let r = s(expand(&app("ed %U"), &[PathBuf::from(name)]));
            assert!(r[0][1].starts_with("file:///"), "{:?}", r[0]);
        }
    }

    #[test]
    fn dentro_del_texto_de_un_shell_va_entre_comillas() {
        // Lo que vería `sh -c`: hay que poder correrlo y que el nombre llegue tal cual.
        let tmp = std::env::temp_dir().join(format!("nido-open-w44-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let canario = tmp.join("pwned");
        for h in ["a;touch pwned", "$(touch pwned)", "`touch pwned`", "it's \"q\" $HOME", "x' ; touch pwned ; '", "-rf"]
        {
            let f = tmp.join(h);
            for exec in [r#"sh -c "printf %%s %f""#, r#"bash -c "printf %%s %f""#, "sh -c %f", "sh -ec %f"] {
                let argv = &expand(&app(exec), std::slice::from_ref(&f))[0];
                if exec.ends_with("%f\"") {
                    let o = Command::new(&argv[0]).args(&argv[1..]).current_dir(&tmp).output().unwrap();
                    assert_eq!(o.stdout, f.as_os_str().as_bytes(), "{exec} {h}: {:?}", argv);
                } else {
                    // `sh -c %f`: el nombre es el programa; entre comillas es un solo comando
                    // (que no existe), nunca código.
                    let _ = Command::new(&argv[0]).args(&argv[1..]).current_dir(&tmp).output().unwrap();
                }
                assert!(!canario.exists(), "{exec} {h}: se ejecutó código del nombre: {argv:?}");
            }
        }
        // Un shell detrás de un lanzador (`env`, `nice`) también recibe el nombre entre comillas.
        for exec in ["env FOO=1 sh -c %f", "nice -n 5 bash -c \"printf %%s %f\"", "busybox sh -c %f"] {
            let f = tmp.join("$(touch pwned)");
            let argv = &expand(&app(exec), std::slice::from_ref(&f))[0];
            let _ = Command::new(&argv[0]).args(&argv[1..]).current_dir(&tmp).output();
            assert!(!canario.exists(), "{exec}: se ejecutó código del nombre: {argv:?}");
        }
        // Un programa que no es un shell recibe el nombre crudo aunque el argumento tenga
        // espacios (antes le llegaban comillas literales y una ruta que no existe).
        let r = s(expand(&app("visor \"--open=%f now\""), &[tmp.join("a b")]));
        assert_eq!(r[0][1], format!("--open={} now", tmp.join("a b").display()));
        // Después del texto de programa vienen `$0`, `$1`…: argumentos, no código, van crudos.
        let r = s(expand(&app("sh -c \"cat \\\"$1\\\"\" sh %f"), &[tmp.join("it's")]));
        assert_eq!(r[0].last().unwrap(), &tmp.join("it's").display().to_string());
        // Fuera de un shell, no se toca: un `--file=%f` sin espacios va crudo.
        let r = s(expand(&app("ed --file=%f"), &[tmp.join("it's")]));
        assert_eq!(r[0][1], format!("--file={}", tmp.join("it's").display()));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn c_k_i_y_su_ssh_van_entre_comillas() {
        // Una app instalada en una carpeta con `$(…)` en el nombre, o un `Name=` hostil: con
        // `%k`/`%c`/`%i` dentro de `sh -c` antes se ejecutaba.
        let tmp = std::env::temp_dir().join(format!("nido-open-ck-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let canario = tmp.join("pwned");
        let mut a = app("");
        a.path = tmp.join("$(touch pwned)/x.desktop");
        a.name = "`touch pwned`".into();
        a.icon = Some("$(touch pwned)".into());
        for exec in [r#"sh -c "echo %k %c %i""#, r#"sh -c "echo %f""#] {
            a.exec = exec.into();
            let argv = &expand(&a, &[tmp.join("a;touch pwned")])[0];
            let o = Command::new(&argv[0]).args(&argv[1..]).current_dir(&tmp).output().unwrap();
            assert!(o.status.success(), "{argv:?}");
            assert!(!canario.exists(), "{exec}: se ejecutó código: {argv:?}");
        }
        // `su -c %f`, `--command=%f` y `ssh host %f`: el nombre va entre comillas de shell.
        let f = PathBuf::from("/t/$(id)");
        for (exec, idx) in [("su -c %f", 2), ("su root -c %f", 3), ("x --command=%f", 1), ("ssh -p 2 h %f", 4)] {
            let r = s(expand(&app(exec), std::slice::from_ref(&f)));
            assert!(r[0][idx].ends_with("'/t/$(id)'"), "{exec}: {:?}", r[0]);
        }
        // Sin `-c` ni shell, nada cambia: `su usuario %f` no es código.
        assert_eq!(s(expand(&app("ed %f"), std::slice::from_ref(&f)))[0][1], "/t/$(id)");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn porcentaje_doble_no_es_codigo() {
        // `%%F` es el texto `%F`, no un código: se lanza una vez por archivo (`%f`).
        let r = s(expand(&app("ed %%F %f"), &["/a".into(), "/b".into()]));
        assert_eq!(r, [vec!["ed", "%F", "/a"], vec!["ed", "%F", "/b"]]);
    }
}
