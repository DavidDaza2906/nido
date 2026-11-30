//! Pruebas del servicio completo con un árbol XDG falso en un directorio temporal: apps,
//! mimeapps.list, SetDefaultApp, abrir, terminal y spawn. Nada toca el HOME real.

mod common;

use common::Tmp;
use nido_core::event::{Event, NoticeLevel};
use nido_core::ids::{AppId, ReplyId};
use nido_core::{Command, EventSink, Service};
use nido_open::{OpenPaths, OpenService};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Env {
    t: Tmp,
    paths: OpenPaths,
}

impl Env {
    fn new(tag: &str) -> Env {
        let t = Tmp::new(tag);
        let paths = OpenPaths {
            data_home: t.join("home/share"),
            data_dirs: vec![t.join("sys/share")],
            config_home: t.join("home/config"),
            config_dirs: vec![t.join("sys/etc")],
            desktops: vec!["nidotest".into()],
            langs: vec!["es_CO".into(), "es".into()],
        };
        // Una base MIME mínima propia: globs, alias y subclases.
        t.write(
            "sys/share/mime/globs2",
            "# prueba\n50:text/plain:*.txt\n50:text/x-python:*.py\n50:text/markdown:*.md\n50:image/png:*.png\n50:application/pdf:*.pdf\n",
        );
        t.write("sys/share/mime/subclasses", "text/x-python text/plain\ntext/markdown text/plain\n");
        t.write("sys/share/mime/aliases", "image/x-png image/png\n");
        t.write("sys/share/mime/magic", b"MIME-Magic\0\n[50:image/png]\n>0=\x00\x04\x89PNG\n");
        Env { t, paths }
    }

    fn desktop(&self, dir: &str, id: &str, body: &str) -> PathBuf {
        self.t
            .write(&format!("{dir}/applications/{id}.desktop"), format!("[Desktop Entry]\nType=Application\n{body}\n"))
    }

    fn service(&self) -> OpenService {
        OpenService::with_paths(self.paths.clone())
    }
}

type Got = Arc<Mutex<Vec<Event>>>;

fn wait_for<T>(got: &Got, what: &str, f: impl Fn(&Event) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(r) = got.lock().unwrap().iter().find_map(&f) {
            return r;
        }
        assert!(Instant::now() < end, "tiempo agotado esperando {what}; eventos: {:?}", got.lock().unwrap());
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn query(svc: &mut OpenService, sink: &EventSink, got: &Got, mime: &str) -> (Vec<String>, Option<String>) {
    let reply = ReplyId::fresh();
    svc.handle(Command::QueryApps { reply, mime: mime.into() }, sink);
    wait_for(got, "Apps", |e| match e {
        Event::Apps { reply: r, apps, default } if *r == reply => {
            Some((apps.iter().map(|a| a.id.0.clone()).collect(), default.as_ref().map(|d| d.0.clone())))
        }
        _ => None,
    })
}

fn wait_file(p: &Path) -> String {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(s) = std::fs::read_to_string(p)
            && s.ends_with(
                "FIN
",
            )
        {
            return s;
        }
        assert!(Instant::now() < end, "tiempo agotado esperando {}", p.display());
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Un script que vuelca su pid, argumentos, cwd y las variables de activación.
fn recorder(env: &Env, out: &Path) -> String {
    let script = env.t.write(
        "rec.sh",
        format!(
            "echo \"pid=$$\" > {o}.tmp\nfor a in \"$@\"; do echo \"arg=$a\" >> {o}.tmp; done\n\
             echo \"cwd=$PWD\" >> {o}.tmp\necho \"xat=${{XDG_ACTIVATION_TOKEN-NONE}}\" >> {o}.tmp\n\
             echo \"dsi=${{DESKTOP_STARTUP_ID-NONE}}\" >> {o}.tmp\necho FIN >> {o}.tmp\nmv {o}.tmp {o}\n",
            o = out.display()
        ),
    );
    script.display().to_string()
}

#[test]
fn query_apps_con_mimeapps_en_orden_xdg() {
    let env = Env::new("query");
    env.desktop("sys/share", "editor", "Name=Editor\nName[es]=Editor ES\nExec=editor %F\nMimeType=text/plain;");
    env.desktop("sys/share", "pyide", "Name=PyIDE\nExec=pyide %f\nMimeType=text/x-python;");
    env.desktop("sys/share", "visor", "Name=Visor\nExec=visor %f\nMimeType=image/*;");
    env.desktop("sys/share", "oculta", "Name=Oculta\nExec=oculta\nNoDisplay=true\nMimeType=text/plain;");
    env.desktop("sys/share", "borrada", "Name=Borrada\nExec=borrada\nMimeType=text/plain;");
    env.desktop("home/share", "borrada", "Hidden=true");
    env.desktop("sys/share", "otroescritorio", "Name=Otro\nExec=otro\nOnlyShowIn=KDE;\nMimeType=text/plain;");
    env.desktop("sys/share", "sinprograma", "Name=Sin\nExec=x\nTryExec=/no/existe/jamas\nMimeType=text/plain;");
    env.desktop("sys/share", "extra", "Name=Extra\nExec=extra %f\n");
    // El usuario agrega `extra` a text/plain y quita `visor`.
    env.t.write(
        "home/config/mimeapps.list",
        "[Added Associations]\ntext/plain=extra.desktop;\n[Removed Associations]\nimage/png=visor.desktop;\n",
    );
    // El sistema pone a pyide como predeterminada de python (escritorio concreto).
    env.t.write("sys/etc/nidotest-mimeapps.list", "[Default Applications]\ntext/x-python=pyide.desktop;\n");

    let mut svc = env.service();
    let (sink, got) = EventSink::collecting();

    let (apps, def) = query(&mut svc, &sink, &got, "text/plain");
    assert_eq!(apps, ["extra", "editor", "oculta"], "Added primero; Hidden, TryExec y OnlyShowIn fuera");
    assert_eq!(def, None);

    let (apps, def) = query(&mut svc, &sink, &got, "text/x-python");
    assert_eq!(apps, ["pyide", "extra", "editor", "oculta"], "los de su tipo y luego los de text/plain");
    assert_eq!(def.as_deref(), Some("pyide"));

    let (apps, _) = query(&mut svc, &sink, &got, "image/png");
    assert!(apps.is_empty(), "visor fue quitado por el usuario: {apps:?}");
    let (apps, _) = query(&mut svc, &sink, &got, "image/jpeg");
    assert_eq!(apps, ["visor"], "comodín image/*");
    let (apps, _) = query(&mut svc, &sink, &got, "image/x-png");
    assert!(apps.is_empty(), "el alias se resuelve al tipo canónico");

    // "*": todas las visibles, por nombre; sin NoDisplay ni ocultas.
    let (apps, _) = query(&mut svc, &sink, &got, "*");
    assert_eq!(apps, ["editor", "extra", "pyide", "visor"]);
    // Nombre localizado.
    let names: Vec<String> = got
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::Apps { apps, .. } => Some(apps.iter().map(|a| a.name.clone()).collect::<Vec<_>>()),
            _ => None,
        })
        .next_back()
        .unwrap();
    assert_eq!(names, ["Editor ES", "Extra", "PyIDE", "Visor"]);
    svc.shutdown();
}

#[test]
fn set_default_escribe_solo_el_mimeapps_del_usuario_y_conserva_el_resto() {
    let env = Env::new("setdef");
    env.desktop("sys/share", "uno", "Name=Uno\nExec=uno %f\nMimeType=text/plain;");
    env.desktop("sys/share", "dos", "Name=Dos\nExec=dos %f\nMimeType=text/plain;");
    env.desktop("sys/share", "tres", "Name=Tres\nExec=tres %f\n");
    let original = "# mis cosas\n[Default Applications]\nx-scheme-handler/foo=foo.desktop\n\n[Removed Associations]\ntext/plain=tres.desktop;dos.desktop;\n";
    env.t.write("home/config/mimeapps.list", original);

    let mut svc = env.service();
    let (sink, got) = EventSink::collecting();
    assert_eq!(query(&mut svc, &sink, &got, "text/plain").1, None);

    svc.handle(Command::SetDefaultApp { mime: "text/plain".into(), app: AppId("dos".into()) }, &sink);
    wait_for(&got, "aviso de éxito", |e| matches!(e, Event::Notice { level: NoticeLevel::Info, .. }).then_some(()));
    let text = std::fs::read_to_string(env.paths.user_mimeapps()).unwrap();
    assert!(text.starts_with("# mis cosas\n"), "{text}");
    assert!(text.contains("x-scheme-handler/foo=foo.desktop"), "{text}");
    assert!(text.contains("text/plain=dos.desktop;"), "{text}");
    assert!(text.contains("text/plain=tres.desktop;\n"), "dos deja de estar quitada: {text}");
    assert!(!text.contains("Added Associations"), "dos declara el tipo: no hace falta agregarla: {text}");

    let (apps, def) = query(&mut svc, &sink, &got, "text/plain");
    assert_eq!(def.as_deref(), Some("dos"));
    assert_eq!(apps[0], "dos");

    // Una app que no declara el tipo se agrega a Added Associations.
    svc.handle(Command::SetDefaultApp { mime: "text/plain".into(), app: AppId("tres".into()) }, &sink);
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let t = std::fs::read_to_string(env.paths.user_mimeapps()).unwrap();
        if t.contains("text/plain=tres.desktop;") && t.contains("[Added Associations]") {
            break;
        }
        assert!(Instant::now() < end, "no se escribió: {t}");
        std::thread::sleep(Duration::from_millis(5));
    }
    let (apps, def) = query(&mut svc, &sink, &got, "text/plain");
    assert_eq!(def.as_deref(), Some("tres"));
    assert_eq!(apps[0], "tres");

    // Una app inexistente avisa y no cambia nada.
    let before = std::fs::read_to_string(env.paths.user_mimeapps()).unwrap();
    svc.handle(Command::SetDefaultApp { mime: "text/plain".into(), app: AppId("fantasma".into()) }, &sink);
    wait_for(&got, "error", |e| matches!(e, Event::Notice { level: NoticeLevel::Error, .. }).then_some(()));
    assert_eq!(std::fs::read_to_string(env.paths.user_mimeapps()).unwrap(), before);
    // Un valor con salto de línea no se cuela en el archivo.
    svc.handle(Command::SetDefaultApp { mime: "a/b\nc=d".into(), app: AppId("uno".into()) }, &sink);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(std::fs::read_to_string(env.paths.user_mimeapps()).unwrap(), before);
    // Nada más en el directorio de configuración (el temporal se renombró).
    let names: Vec<_> = std::fs::read_dir(&env.paths.config_home).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(names.len(), 1, "{names:?}");
    svc.shutdown();
}

#[test]
fn set_default_crea_el_archivo_si_no_existe() {
    let env = Env::new("setdef-nuevo");
    env.desktop("sys/share", "uno", "Name=Uno\nExec=uno %f\nMimeType=text/plain;");
    assert!(!env.paths.config_home.exists());
    let mut svc = env.service();
    let (sink, got) = EventSink::collecting();
    svc.handle(Command::SetDefaultApp { mime: "text/plain".into(), app: AppId("uno.desktop".into()) }, &sink);
    wait_for(&got, "aviso", |e| matches!(e, Event::Notice { level: NoticeLevel::Info, .. }).then_some(()));
    assert_eq!(
        std::fs::read_to_string(env.paths.user_mimeapps()).unwrap(),
        "[Default Applications]\ntext/plain=uno.desktop;\n"
    );
}

#[test]
fn set_default_escribe_a_traves_del_enlace_sin_romperlo() {
    // Como en unos dotfiles: ~/.config/mimeapps.list es un enlace a otro sitio.
    let env = Env::new("setdef-enlace");
    env.desktop("sys/share", "uno", "Name=Uno\nExec=uno %f\nMimeType=text/plain;");
    let real = env.t.write("dotfiles/mimeapps.list", "# mio\n");
    std::fs::create_dir_all(&env.paths.config_home).unwrap();
    std::os::unix::fs::symlink(&real, env.paths.user_mimeapps()).unwrap();
    let mut svc = env.service();
    let (sink, got) = EventSink::collecting();
    svc.handle(Command::SetDefaultApp { mime: "text/plain".into(), app: AppId("uno".into()) }, &sink);
    wait_for(&got, "aviso", |e| matches!(e, Event::Notice { level: NoticeLevel::Info, .. }).then_some(()));
    let meta = std::fs::symlink_metadata(env.paths.user_mimeapps()).unwrap();
    assert!(meta.file_type().is_symlink(), "el enlace debe seguir siendo un enlace");
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "# mio\n\n[Default Applications]\ntext/plain=uno.desktop;\n");
    svc.shutdown();
}

#[test]
fn abrir_expande_exec_pasa_el_token_y_no_deja_zombis() {
    let env = Env::new("abrir");
    let out = env.t.join("salida.txt");
    let rec = recorder(&env, &out);
    env.desktop(
        "sys/share",
        "grabadora",
        &format!("Name=Grabadora\nExec=sh {rec} --nombre=%c %F\nMimeType=text/plain;"),
    );
    let f1 = env.t.write("docs/a b.txt", "hola");
    let f2 = env.t.write("docs/c.txt", "adiós");

    let mut svc = env.service();
    let (sink, got) = EventSink::collecting();
    svc.handle(
        Command::Open { paths: vec![f1.clone(), f2.clone()], with: None, activation_token: Some("tok-123".into()) },
        &sink,
    );
    let s = wait_file(&out);
    let lines: Vec<&str> = s.lines().collect();
    assert_eq!(lines[1], "arg=--nombre=Grabadora", "{s}");
    assert_eq!(lines[2], format!("arg={}", f1.display()));
    assert_eq!(lines[3], format!("arg={}", f2.display()));
    assert_eq!(lines[4], format!("cwd={}", f1.parent().unwrap().canonicalize().unwrap().display()));
    assert_eq!(lines[5], "xat=tok-123");
    assert_eq!(lines[6], "dsi=tok-123");
    let pid: u32 = lines[0].strip_prefix("pid=").unwrap().parse().unwrap();
    // Sin zombis: cuando el hijo terminó, su entrada en /proc desaparece (un zombi seguiría ahí).
    let end = Instant::now() + Duration::from_secs(10);
    while Path::new(&format!("/proc/{pid}")).exists() {
        assert!(Instant::now() < end, "el proceso {pid} quedó como zombi");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(got.lock().unwrap().is_empty(), "sin avisos: {:?}", got.lock().unwrap());

    // %f: una invocación por archivo; sin token no se hereda ninguno.
    let out2 = env.t.join("salida2.txt");
    let rec2 = recorder(&env, &out2);
    env.desktop("sys/share", "una_por_una", &format!("Name=Una\nExec=sh {rec2} %f\n"));
    svc.handle(
        Command::Open { paths: vec![f1.clone()], with: Some(AppId("una_por_una".into())), activation_token: None },
        &sink,
    );
    let s = wait_file(&out2);
    assert!(s.contains("xat=NONE") && s.contains("dsi=NONE"), "{s}");
    assert!(s.contains(&format!("arg={}", f1.display())));

    // App inexistente: aviso de error.
    svc.handle(Command::Open { paths: vec![f1], with: Some(AppId("nada".into())), activation_token: None }, &sink);
    wait_for(&got, "error", |e| matches!(e, Event::Notice { level: NoticeLevel::Error, .. }).then_some(()));
    svc.shutdown();
}

#[test]
fn abrir_sin_app_elige_por_contenido_y_agrupa() {
    let env = Env::new("abrir-defecto");
    let out = env.t.join("img.txt");
    let rec = recorder(&env, &out);
    env.desktop("sys/share", "visor", &format!("Name=Visor\nExec=sh {rec} %F\nMimeType=image/png;"));
    // Es un PNG con extensión de texto: manda el contenido (magic) porque no hay glob de png.
    let png = env.t.write("sin_ext", b"\x89PNG\r\n\x1a\nresto");
    let png2 = env.t.write("otra.png", b"\x89PNG\r\n\x1a\nresto");
    let nada = env.t.write("hojas.pdf", b"%PDF-1.4");
    let mut svc = env.service();
    let (sink, got) = EventSink::collecting();
    svc.handle(
        Command::Open { paths: vec![png.clone(), nada, png2.clone()], with: None, activation_token: None },
        &sink,
    );
    let s = wait_file(&out);
    assert!(s.contains(&format!("arg={}", png.display())) && s.contains(&format!("arg={}", png2.display())), "{s}");
    wait_for(&got, "aviso de que no hay app para el pdf", |e| match e {
        Event::Notice { level: NoticeLevel::Warning, text } if text.contains("application/pdf") => Some(()),
        _ => None,
    });
    svc.shutdown();
}

#[test]
fn apps_de_terminal_van_dentro_de_la_terminal_configurada() {
    let env = Env::new("term-app");
    let out = env.t.join("t.txt");
    let rec = recorder(&env, &out);
    env.desktop("sys/share", "tui", "Name=Tui\nExec=tui-falsa %f\nTerminal=true\nMimeType=text/plain;");
    let f = env.t.write("d/a.txt", "x");
    // La "terminal" es nuestro grabador: recibe -e, el comando y sus argumentos.
    let mut svc = env.service().with_terminal(vec!["sh".into(), rec, "--en={dir}".into()]);
    let (sink, _got) = EventSink::collecting();
    svc.handle(Command::Open { paths: vec![f.clone()], with: None, activation_token: None }, &sink);
    let s = wait_file(&out);
    let dir = f.parent().unwrap();
    assert!(s.contains(&format!("arg=--en={}", dir.display())), "{s}");
    assert!(s.contains("arg=-e\narg=tui-falsa\n"), "{s}");
    svc.shutdown();
}

#[test]
fn abrir_terminal_en_carpeta_con_token() {
    let env = Env::new("terminal");
    let out = env.t.join("term.txt");
    let rec = recorder(&env, &out);
    let dir = env.t.join("mi carpeta");
    std::fs::create_dir(&dir).unwrap();
    let mut svc = env.service().with_terminal(vec!["sh".into(), rec, "--directory".into(), "{dir}".into()]);
    let (sink, got) = EventSink::collecting();
    svc.handle(Command::OpenTerminal { dir: dir.clone(), activation_token: Some("t9".into()) }, &sink);
    let s = wait_file(&out);
    assert!(s.contains("arg=--directory\n"), "{s}");
    assert!(s.contains(&format!("arg={}\n", dir.display())), "{s}");
    assert!(s.contains(&format!("cwd={}", dir.canonicalize().unwrap().display())), "{s}");
    assert!(s.contains("xat=t9"), "{s}");
    // Carpeta inexistente: aviso, no pánico.
    svc.handle(Command::OpenTerminal { dir: env.t.join("no-existe"), activation_token: None }, &sink);
    wait_for(&got, "error", |e| matches!(e, Event::Notice { level: NoticeLevel::Error, .. }).then_some(()));
    svc.shutdown();
}

#[test]
fn spawn_con_respuesta_devuelve_salida_y_estado() {
    let env = Env::new("spawn");
    let mut svc = env.service();
    let (sink, got) = EventSink::collecting();

    let r1 = ReplyId::fresh();
    svc.handle(
        Command::Spawn {
            argv: vec!["sh".into(), "-c".into(), "echo salida; echo problema >&2; echo \"$PWD\"; exit 3".into()],
            cwd: Some(env.t.path().to_path_buf()),
            reply: Some(r1),
            activation_token: None,
        },
        &sink,
    );
    let (status, so, se) = wait_for(&got, "SpawnDone", |e| match e {
        Event::SpawnDone { reply, status, stdout, stderr } if *reply == r1 => {
            Some((*status, stdout.clone(), stderr.clone()))
        }
        _ => None,
    });
    assert_eq!(status, Some(3));
    assert_eq!(so, format!("salida\n{}\n", env.t.path().canonicalize().unwrap().display()));
    assert_eq!(se, "problema\n");

    // Programa inexistente con respuesta: SpawnDone sin estado y el motivo en stderr.
    let r2 = ReplyId::fresh();
    svc.handle(
        Command::Spawn { argv: vec!["/no/existe/jamas".into()], cwd: None, reply: Some(r2), activation_token: None },
        &sink,
    );
    let (status, se) = wait_for(&got, "SpawnDone", |e| match e {
        Event::SpawnDone { reply, status, stderr, .. } if *reply == r2 => Some((*status, stderr.clone())),
        _ => None,
    });
    assert_eq!(status, None);
    assert!(se.contains("/no/existe/jamas"), "{se}");

    // Muerto por señal: estado None.
    let r3 = ReplyId::fresh();
    svc.handle(
        Command::Spawn {
            argv: vec!["sh".into(), "-c".into(), "kill -9 $$".into()],
            cwd: None,
            reply: Some(r3),
            activation_token: None,
        },
        &sink,
    );
    let status = wait_for(&got, "SpawnDone", |e| match e {
        Event::SpawnDone { reply, status, .. } if *reply == r3 => Some(*status),
        _ => None,
    });
    assert_eq!(status, None);

    // Sin respuesta y fallando: aviso. Vacío: aviso.
    svc.handle(
        Command::Spawn { argv: vec!["/no/existe/jamas".into()], cwd: None, reply: None, activation_token: None },
        &sink,
    );
    wait_for(&got, "aviso", |e| matches!(e, Event::Notice { level: NoticeLevel::Error, .. }).then_some(()));
    let n = got.lock().unwrap().len();
    svc.handle(Command::Spawn { argv: vec![], cwd: None, reply: None, activation_token: None }, &sink);
    let end = Instant::now() + Duration::from_secs(10);
    while got.lock().unwrap().len() == n {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    svc.shutdown();
}

#[test]
fn spawn_no_bloquea_handle_ni_a_los_demas_comandos() {
    let env = Env::new("spawn-lento");
    let mut svc = env.service();
    let (sink, got) = EventSink::collecting();
    let r = ReplyId::fresh();
    let t0 = Instant::now();
    svc.handle(
        Command::Spawn { argv: vec!["sleep".into(), "1".into()], cwd: None, reply: Some(r), activation_token: None },
        &sink,
    );
    assert!(t0.elapsed() < Duration::from_millis(200), "handle bloqueó {:?}", t0.elapsed());
    // Mientras tanto otras consultas siguen respondiendo.
    let t1 = Instant::now();
    let _ = query(&mut svc, &sink, &got, "*");
    assert!(t1.elapsed() < Duration::from_millis(900), "QueryApps esperó al proceso: {:?}", t1.elapsed());
    wait_for(&got, "SpawnDone", |e| {
        matches!(e, Event::SpawnDone { reply, status: Some(0), .. } if *reply == r).then_some(())
    });
}

#[test]
fn resolve_mime_rapido_y_profundo_por_el_servicio() {
    let env = Env::new("resolve");
    let a = env.t.write("a.png", b"no soy png");
    let b = env.t.write("b.txt", b"hola");
    let c = env.t.write("sin_extension", b"\x89PNG\r\n\x1a\n");
    let d = env.t.join("carpeta");
    std::fs::create_dir(&d).unwrap();
    let falta = env.t.join("falta.txt");
    let mut svc = env.service();
    let (sink, got) = EventSink::collecting();
    let all = vec![a.clone(), b.clone(), c.clone(), d.clone(), falta];
    svc.handle(Command::ResolveMime { paths: all.clone(), deep: false }, &sink);
    let fast = wait_for(&got, "MimeResolved", |e| match e {
        Event::MimeResolved { items } => Some(items.iter().map(|(p, m)| (p.clone(), m.0.clone())).collect::<Vec<_>>()),
        _ => None,
    });
    assert_eq!(
        fast,
        [(a.clone(), "image/png".into()), (b.clone(), "text/plain".into()), (d.clone(), "inode/directory".into())],
        "rápido: sin glob (sin_extension) o sin archivo (falta.txt) no se devuelve nada"
    );
    got.lock().unwrap().clear();
    svc.handle(Command::ResolveMime { paths: all, deep: true }, &sink);
    let deep = wait_for(&got, "MimeResolved", |e| match e {
        Event::MimeResolved { items } => Some(items.iter().map(|(p, m)| (p.clone(), m.0.clone())).collect::<Vec<_>>()),
        _ => None,
    });
    assert_eq!(
        deep,
        [(a, "image/png".into()), (b, "text/plain".into()), (c, "image/png".into()), (d, "inode/directory".into())]
    );
}

#[test]
fn abrir_archivos_con_nombres_hostiles_no_ejecuta_nada() {
    // W4-4: por el servicio entero, con una app de verdad (un script) y archivos que existen.
    let env = Env::new("hostiles");
    let out = env.t.join("salida.txt");
    let rec = recorder(&env, &out);
    env.desktop("sys/share", "grabadora", &format!("Name=Grabadora\nExec=sh {rec} %F\nMimeType=text/plain;"));
    let canario = env.t.join("docs/pwned");
    let nombres =
        ["-rf.txt", "--help.txt", "a;touch pwned.txt", "$(touch pwned).txt", "`touch pwned`.txt", "it's \"q\".txt"];
    let files: Vec<PathBuf> = nombres.iter().map(|n| env.t.write(&format!("docs/{n}"), "x")).collect();
    let mut svc = env.service();
    let (sink, got) = EventSink::collecting();
    svc.handle(Command::Open { paths: files.clone(), with: None, activation_token: None }, &sink);
    let s = wait_file(&out);
    let args: Vec<&str> = s.lines().filter_map(|l| l.strip_prefix("arg=")).collect();
    let want: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
    assert_eq!(args, want, "{s}");
    // Y con un `sh -c "…%f"` (el texto de un shell): el nombre llega entero, no se ejecuta.
    let out2 = env.t.join("salida2.txt");
    env.desktop(
        "sys/share",
        "shell",
        &format!("Name=Shell\nExec=sh -c \"printf '%%s\\\\n' %f >> {o}; echo FIN >> {o}\"\n", o = out2.display()),
    );
    for f in &files {
        svc.handle(
            Command::Open { paths: vec![f.clone()], with: Some(AppId("shell".into())), activation_token: None },
            &sink,
        );
    }
    let end = Instant::now() + Duration::from_secs(10);
    while std::fs::read_to_string(&out2).map(|s| s.matches("FIN").count()).unwrap_or(0) < files.len() {
        assert!(Instant::now() < end, "tiempo agotado: {:?}", std::fs::read_to_string(&out2));
        std::thread::sleep(Duration::from_millis(5));
    }
    let s2 = std::fs::read_to_string(&out2).unwrap();
    for f in &files {
        assert!(s2.lines().any(|l| l == f.display().to_string()), "{} no llegó entero: {s2}", f.display());
    }
    assert!(!canario.exists(), "se ejecutó código de un nombre de archivo");
    assert!(!env.t.join("pwned").exists());
    assert!(got.lock().unwrap().is_empty(), "sin avisos: {:?}", got.lock().unwrap());
    svc.shutdown();
}

#[test]
fn spawn_con_respuesta_no_guarda_salida_sin_fin() {
    // `yes` escribe para siempre: se guardan unos MiB y el hijo muere por SIGPIPE.
    let env = Env::new("spawn-yes");
    let mut svc = env.service();
    let (sink, got) = EventSink::collecting();
    let r = ReplyId::fresh();
    let t0 = Instant::now();
    svc.handle(Command::Spawn { argv: vec!["yes".into()], cwd: None, reply: Some(r), activation_token: None }, &sink);
    let (status, n) = wait_for(&got, "SpawnDone", |e| match e {
        Event::SpawnDone { reply, status, stdout, .. } if *reply == r => Some((*status, stdout.len())),
        _ => None,
    });
    eprintln!("yes cortado en {:?} con {n} bytes", t0.elapsed());
    assert_eq!(status, None);
    assert_eq!(n, 4 * 1024 * 1024);
    // argv sin shell: los metacaracteres llegan tal cual.
    let r = ReplyId::fresh();
    let raro = "$(id); `id` | x > y && z";
    svc.handle(
        Command::Spawn {
            argv: vec!["printf".into(), "%s".into(), raro.into()],
            cwd: None,
            reply: Some(r),
            activation_token: None,
        },
        &sink,
    );
    let so = wait_for(&got, "SpawnDone", |e| match e {
        Event::SpawnDone { reply, stdout, .. } if *reply == r => Some(stdout.clone()),
        _ => None,
    });
    assert_eq!(so, raro);
    svc.shutdown();
}
