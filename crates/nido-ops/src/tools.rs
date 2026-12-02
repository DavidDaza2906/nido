//! Trabajos que usan programas externos: extraer, comprimir y descargar.
//!
//! Nunca pasan por un shell: cada programa se lanza con su lista de argumentos, en su propio
//! grupo de procesos (para que cancelar lo mate con todo lo que haya lanzado), con la entrada
//! cerrada y la salida de error capturada para el mensaje. Todo se escribe primero en un
//! temporal junto al destino y se pone en su lugar al final, así que cancelar no deja basura.

use crate::names;
use crate::run::{Fail, Mode, Place, R, Run, TmpDir, TmpFile, io_fail, other};
use nido_core::i18n::{fill, tr};
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Formatos que sabemos crear, por la extensión del destino.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fmt {
    Zip,
    SevenZ,
    /// Tar con su compresor (`None` = sin comprimir).
    Tar(Option<Filter>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Filter {
    Gzip,
    Xz,
    Bzip2,
    Zstd,
}

impl Filter {
    /// La opción de `bsdtar` y GNU `tar` (son las mismas).
    fn tar_flag(self) -> &'static str {
        match self {
            Filter::Gzip => "-z",
            Filter::Xz => "-J",
            Filter::Bzip2 => "-j",
            Filter::Zstd => "--zstd",
        }
    }
}

fn format_of(name: &OsStr) -> Option<Fmt> {
    let n = name.as_bytes().to_ascii_lowercase();
    let ends = |s: &str| n.len() > s.len() && n.ends_with(s.as_bytes());
    Some(if ends(".zip") {
        Fmt::Zip
    } else if ends(".7z") {
        Fmt::SevenZ
    } else if ends(".tar.gz") || ends(".tgz") {
        Fmt::Tar(Some(Filter::Gzip))
    } else if ends(".tar.xz") || ends(".txz") {
        Fmt::Tar(Some(Filter::Xz))
    } else if ends(".tar.bz2") || ends(".tbz2") || ends(".tbz") {
        Fmt::Tar(Some(Filter::Bzip2))
    } else if ends(".tar.zst") || ends(".tzst") {
        Fmt::Tar(Some(Filter::Zstd))
    } else if ends(".tar") {
        Fmt::Tar(None)
    } else {
        return None;
    })
}

fn is_tar_name(name: &OsStr) -> bool {
    matches!(format_of(name), Some(Fmt::Tar(_)))
}

/// Cuánto lleva leído el proceso `pid` del archivo `file` (Linux: la posición del descriptor
/// que lo tiene abierto). `None` si no lo tiene abierto o no se puede mirar.
fn read_position(pid: u32, file: &Path) -> Option<u64> {
    for fd in fs::read_dir(format!("/proc/{pid}/fd")).ok()?.flatten() {
        if fs::read_link(fd.path()).ok().as_deref() != Some(file) {
            continue;
        }
        let info = fs::read_to_string(format!("/proc/{pid}/fdinfo/{}", fd.file_name().to_string_lossy())).ok()?;
        return info.lines().find_map(|l| l.strip_prefix("pos:")).and_then(|v| v.trim().parse().ok());
    }
    None
}

fn os(s: &str) -> OsString {
    OsString::from(s)
}

/// Una ruta como argumento de un programa externo: si empieza con `-` (sería una opción) o con
/// `@` (`bsdtar -c @x` mete el *contenido* del archivo `x`, y `7z @x` lee una lista de
/// archivos de `x`) se le antepone `./`.
fn arg(p: &Path) -> OsString {
    match p.as_os_str().as_bytes().first() {
        Some(b'@') => Path::new(".").join(p).into_os_string(),
        _ => names::arg_path(p),
    }
}

impl Run<'_> {
    /// Busca un programa en `search_path` (o `$PATH`).
    pub(crate) fn which(&self, prog: &str) -> Option<PathBuf> {
        let path = self.cfg.search_path.clone().or_else(|| std::env::var_os("PATH"))?;
        std::env::split_paths(&path)
            .filter(|d| d.is_absolute())
            .map(|d| d.join(prog))
            .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0))
    }

    /// Lanza un programa y espera a que termine (el hilo duerme, sin sondeo). Cancelar mata a
    /// su grupo de procesos.
    fn run_tool(&mut self, prog: &Path, args: &[OsString], cwd: Option<&Path>) -> R {
        self.run_tool_watching(prog, args, cwd, None)
    }

    /// Como `run_tool`, y mientras corre va contando como hecho cuánto lleva leído del archivo
    /// `watch` (la posición de su descriptor en `/proc/<pid>/fdinfo`): una barra de progreso
    /// real sin que el programa tenga que informar nada.
    fn run_tool_watching(&mut self, prog: &Path, args: &[OsString], cwd: Option<&Path>, watch: Option<&Path>) -> R {
        let mut cmd = std::process::Command::new(prog);
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).process_group(0);
        if let Some(c) = cwd {
            cmd.current_dir(c);
        }
        let shown = prog.file_name().unwrap_or(prog.as_os_str()).to_string_lossy().into_owned();
        let child = cmd.spawn().map_err(|e| {
            other(prog, fill(tr("could not run {prog}: {e}"), &[("prog", &shown.to_string()), ("e", &e.to_string())]))
        })?;
        // Hay una ventana mínima entre que `wait` recoge al hijo y se borra el pid; matar en ese
        // instante apuntaría a un grupo que ya no existe (kill falla sin efecto) salvo que el
        // sistema haya reciclado justo ese número como líder de otro grupo.
        self.ctl.set_child(i32::try_from(child.id()).ok());
        let out = match watch {
            None => child.wait_with_output(),
            Some(w) => self.wait_watching(child, w),
        };
        self.ctl.set_child(None);
        let out = out.map_err(|e| other(prog, format!("{shown}: {e}")))?;
        if self.ctl.is_cancelled() {
            return Err(Fail::Cancel);
        }
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let lines: Vec<&str> = err.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
            let tail = lines[lines.len().saturating_sub(3)..].join(" · ");
            let code = out
                .status
                .code()
                .map(|c| fill(tr("code {c}"), &[("c", &c.to_string())]))
                .unwrap_or_else(|| tr("interrupted").into());
            return Err(other(
                prog,
                fill(
                    tr("{prog} failed ({code}): {tail}"),
                    &[("prog", &shown.to_string()), ("code", &code), ("tail", &tail.to_string())],
                ),
            ));
        }
        Ok(())
    }

    /// Espera al hijo mirando cada 50 ms cuánto lleva leído de `file`.
    fn wait_watching(&mut self, mut child: std::process::Child, file: &Path) -> std::io::Result<std::process::Output> {
        use std::io::Read;
        // La salida de error se junta en otro hilo (si se llenara el tubo, el hijo se trabaría).
        let mut err = child.stderr.take();
        let reader = std::thread::spawn(move || {
            let mut v = Vec::new();
            if let Some(e) = err.as_mut() {
                let _ = e.read_to_end(&mut v);
            }
            v
        });
        let pid = child.id();
        let mut shown = 0u64;
        let status = loop {
            if let Some(s) = child.try_wait()? {
                break s;
            }
            // La posición puede volver atrás (unzip lee primero el índice, al final): se muestra
            // tal cual.
            if let Some(pos) = read_position(pid, file)
                && pos != shown
            {
                shown = pos;
                self.view.done_bytes = pos.min(self.view.total_bytes.unwrap_or(u64::MAX));
                self.emit(false);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        let stderr = reader.join().unwrap_or_default();
        Ok(std::process::Output { status, stdout: Vec::new(), stderr })
    }

    /// Carpeta temporal oculta dentro de `dest` (mismo disco, así el `rename` final es atómico).
    fn temp_dir(&mut self, dest: &Path, hint: &OsStr) -> R<TmpDir> {
        // Si el nombre ya está ocupado (alguien lo preparó), se prueba otro.
        for _ in 0..16 {
            let tmp = self.temp(&dest.join(hint));
            match DirBuilder::new().mode(0o700).create(&tmp) {
                Ok(()) => return Ok(TmpDir(tmp)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(io_fail(&e, dest)),
            }
        }
        Err(io_fail(&std::io::Error::from(std::io::ErrorKind::AlreadyExists), dest))
    }

    pub(crate) fn extract(&mut self, archive: &Path, dest: &Path) -> R {
        let am = fs::metadata(archive).map_err(|e| io_fail(&e, archive))?;
        if !am.is_file() {
            return Err(other(archive, fill(tr("{path}: not a file"), &[("path", &archive.display().to_string())])));
        }
        let dm = fs::metadata(dest).map_err(|e| io_fail(&e, dest))?;
        if !dm.is_dir() {
            return Err(Fail::Err(dest.into(), nido_core::FsError::NotADirectory(dest.into())));
        }
        crate::run::clean_stale(dest);
        // El progreso es cuánto lleva leído el programa del archivo comprimido.
        self.set_totals(1, Some(am.len()));
        let archive = std::path::absolute(archive).map_err(|e| io_fail(&e, archive))?;
        let archive = fs::canonicalize(&archive).unwrap_or(archive);
        let name = archive.file_name().unwrap_or_default().to_owned();
        let lower = name.as_bytes().to_ascii_lowercase();
        // Nunca `..` ni vacío (`...zip`, `.zip`): la carpeta va siempre dentro de `dest`.
        let stem = names::archive_dir_name(&archive);
        let tmp = self.temp_dir(dest, &stem)?;
        let a = arg(&archive);
        let t = tmp.0.clone().into_os_string();

        // `--no-same-owner`: si nido corre como root, que el archivo no decida de quién son los
        // archivos extraídos. bsdtar y GNU tar ya se niegan a escribir fuera (`..`, rutas
        // absolutas, a través de enlaces).
        let (prog, args, in_tmp) = if let Some(p) = self.which("bsdtar") {
            (p, vec![os("-x"), os("--no-same-owner"), os("-f"), a, os("-C"), t], false)
        } else if let (true, Some(p)) = (is_tar_name(&name), self.which("tar")) {
            (p, vec![os("-x"), os("--no-same-owner"), os("-f"), a, os("-C"), t], false)
        } else if let (true, Some(p)) = (lower.ends_with(b".zip"), self.which("unzip")) {
            (p, vec![os("-q"), a, os("-d"), t], false)
        } else if let Some(p) = self.which("7z").or_else(|| self.which("7zz")).or_else(|| self.which("7za")) {
            // `-spd`: sin comodines; un archivo llamado `a*.7z` no extrae también `ab.7z`. Y
            // `-o.` desde la carpeta temporal: en `-o` un `*` se cambia por el nombre del
            // archivo, así que una carpeta con `*` en el nombre mandaría la salida a otra parte.
            (p, vec![os("x"), os("-y"), os("-spd"), os("-o."), a], true)
        } else {
            return Err(other(
                &archive,
                tr("Nothing to extract with: install libarchive (bsdtar), or tar, unzip or 7zip.").to_string(),
            ));
        };
        self.run_tool_watching(&prog, &args, in_tmp.then_some(tmp.0.as_path()), Some(&archive))?;
        // Leído entero (un programa que salta el final, como el índice de un zip, no llega).
        let rest = am.len().saturating_sub(self.view.done_bytes);
        self.add_bytes(rest);

        let mut items: Vec<_> = fs::read_dir(&tmp.0).map_err(|e| io_fail(&e, &tmp.0))?.flatten().collect();
        if items.is_empty() {
            return Err(other(&archive, fill(tr("{path}: it is empty"), &[("path", &archive.display().to_string())])));
        }
        // Un solo elemento de primer nivel va tal cual; varios, dentro de una carpeta con el
        // nombre del archivo (para no regarlos por el destino).
        let (src, target) = if items.len() == 1 {
            let only = items.remove(0);
            (only.path(), dest.join(only.file_name()))
        } else {
            let _ = fs::set_permissions(&tmp.0, Permissions::from_mode(0o755));
            (tmp.0.clone(), dest.join(&stem))
        };
        let sm = fs::symlink_metadata(&src).map_err(|e| io_fail(&e, &src))?;
        let Some((dst, place)) = self.resolve(&src, Some(&sm), target, Mode::Create)? else {
            return Ok(());
        };
        let mark = self.journal.len();
        self.move_entry(&src, &sm, &dst, place)?;
        self.adopt(mark);
        self.created.push(dst);
        self.add_item();
        Ok(())
    }

    pub(crate) fn compress(&mut self, sources: Vec<PathBuf>, dest: &Path) -> R {
        let name = dest.file_name().unwrap_or_default().to_owned();
        names::valid_name(&name).map_err(|e| Fail::Err(dest.into(), e))?;
        let Some(fmt) = format_of(&name) else {
            return Err(other(
                dest,
                fill(
                    tr("“{name}”: unknown format; use .zip, .7z, .tar, .tar.gz, .tar.xz, .tar.bz2 or .tar.zst"),
                    &[("name", &name.to_string_lossy())],
                ),
            ));
        };
        if sources.is_empty() {
            return Err(other(dest, tr("there is nothing to compress")));
        }
        let parent = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let pm = fs::metadata(parent).map_err(|e| io_fail(&e, parent))?;
        if !pm.is_dir() {
            return Err(Fail::Err(parent.into(), nido_core::FsError::NotADirectory(parent.into())));
        }
        self.set_totals(1, None);
        // (carpeta, nombre) de cada origen.
        let mut parts: Vec<(PathBuf, OsString)> = Vec::with_capacity(sources.len());
        for s in &sources {
            fs::symlink_metadata(s).map_err(|e| io_fail(&e, s))?;
            let abs = std::path::absolute(s).map_err(|e| io_fail(&e, s))?;
            let (Some(p), Some(n)) = (abs.parent(), abs.file_name()) else {
                return Err(Fail::Err(s.clone(), nido_core::FsError::InvalidName(s.display().to_string())));
            };
            parts.push((p.into(), n.to_owned()));
        }
        // El temporal termina con el mismo nombre (zip agrega `.zip` si no lo ve).
        let mut tname = format!(".nido-part-{:x}-", self.view.id.0).into_bytes();
        tname.extend_from_slice(name.as_bytes());
        let tmp = std::path::absolute(parent.join(OsString::from_vec(tname))).map_err(|e| io_fail(&e, parent))?;
        let _ = fs::remove_file(&tmp);
        let mut guard = TmpFile(Some(tmp.clone()));

        let named = |n: &OsStr| arg(Path::new(n));
        let same_parent = parts.iter().all(|(p, _)| *p == parts[0].0);
        let tar_args = |flags: Vec<OsString>| {
            let mut a = vec![os("-c"), os("-f"), tmp.clone().into_os_string()];
            a.extend(flags);
            for (p, n) in &parts {
                a.extend([os("-C"), p.clone().into_os_string(), named(n)]);
            }
            a
        };
        let mut plan: Option<(PathBuf, Vec<OsString>, Option<PathBuf>)> = None;
        if let Some(p) = self.which("bsdtar") {
            let flags = match fmt {
                Fmt::Zip => vec![os("--format"), os("zip")],
                Fmt::SevenZ => vec![os("--format"), os("7zip")],
                Fmt::Tar(f) => f.map(|f| vec![os(f.tar_flag())]).unwrap_or_default(),
            };
            plan = Some((p, tar_args(flags), None));
        }
        if plan.is_none()
            && let Fmt::Tar(f) = fmt
            && let Some(p) = self.which("tar")
        {
            plan = Some((p, tar_args(f.map(|f| vec![os(f.tar_flag())]).unwrap_or_default()), None));
        }
        if plan.is_none()
            && fmt == Fmt::Zip
            && same_parent
            && let Some(p) = self.which("zip")
        {
            // `-nw`: sin comodines propios de zip.
            let mut a = vec![os("-q"), os("-r"), os("-y"), os("-nw"), tmp.clone().into_os_string()];
            a.extend(parts.iter().map(|(_, n)| named(n)));
            plan = Some((p, a, Some(parts[0].0.clone())));
        }
        if plan.is_none()
            && matches!(fmt, Fmt::Zip | Fmt::SevenZ)
            && let Some(p) = self.which("7z").or_else(|| self.which("7zz")).or_else(|| self.which("7za"))
        {
            let t = if fmt == Fmt::Zip { "-tzip" } else { "-t7z" };
            // `-spd`: sin comodines (un archivo llamado `x*` no arrastra a `xa`).
            let mut a = vec![os("a"), os("-y"), os("-spd"), os(t), tmp.clone().into_os_string()];
            a.extend(parts.iter().map(|(p, n)| arg(&p.join(n))));
            plan = Some((p, a, None));
        }
        let Some((prog, args, cwd)) = plan else {
            return Err(other(dest, tr("Nothing to compress to that format with: install libarchive (bsdtar).")));
        };
        self.run_tool(&prog, &args, cwd.as_deref())?;

        let sm = fs::symlink_metadata(&tmp).map_err(|e| io_fail(&e, &tmp))?;
        let Some((dst, place)) = self.resolve(&tmp, Some(&sm), dest.into(), Mode::Create)? else {
            return Ok(());
        };
        self.finalize(&tmp, &dst, place)?;
        guard.disarm();
        if place == Place::New {
            self.note_created(&dst);
        }
        self.created.push(dst);
        self.add_item();
        Ok(())
    }

    pub(crate) fn download(&mut self, url: &str, dest: &Path) -> R {
        let lower = url.to_ascii_lowercase();
        if !["http://", "https://", "ftp://", "ftps://"].iter().any(|s| lower.starts_with(s)) {
            return Err(other(
                dest,
                fill(tr("only http, https or ftp addresses can be downloaded: {url}"), &[("url", url)]),
            ));
        }
        let dm = fs::metadata(dest).map_err(|e| io_fail(&e, dest))?;
        if !dm.is_dir() {
            return Err(Fail::Err(dest.into(), nido_core::FsError::NotADirectory(dest.into())));
        }
        let Some(curl) = self.which("curl") else {
            return Err(other(dest, tr("Downloading needs curl: install it (pacman -S curl).")));
        };
        self.set_totals(1, None);
        let tmp = self.temp_dir(dest, OsStr::new("descarga"))?;
        let seg = names::url_file_segment(url);
        let protos = "=http,https,ftp,ftps";
        let mut args = vec![
            // `-q` va primero: no leer `~/.curlrc` (podría cambiar la salida o el destino).
            os("-q"),
            // Una URL con `[]` o `{}` es una sola descarga, no un patrón.
            os("--globoff"),
            os("--fail"),
            os("--silent"),
            os("--show-error"),
            os("--location"),
            os("--max-redirs"),
            os("10"),
            os("--proto"),
            os(protos),
            os("--proto-redir"),
            os(protos),
            os("--output-dir"),
            tmp.0.clone().into_os_string(),
        ];
        if seg.is_some() {
            // El nombre sale de `Content-Disposition` si el servidor lo manda, si no de la URL.
            args.extend([os("--remote-name"), os("--remote-header-name")]);
        } else {
            args.extend([os("--output"), os("descarga")]);
        }
        args.push(os(url));
        self.run_tool(&curl, &args, None)?;

        let file = fs::read_dir(&tmp.0)
            .map_err(|e| io_fail(&e, &tmp.0))?
            .flatten()
            .next()
            .ok_or_else(|| other(dest, fill(tr("curl saved nothing from {url}"), &[("url", url)])))?;
        let mut name = file.file_name();
        // Sin `Content-Disposition`, curl usa el segmento tal cual (con `%20`): se decodifica.
        if let Some(seg) = seg
            && name.as_bytes() == seg.as_bytes()
        {
            let dec = OsString::from_vec(names::percent_decode(seg));
            if names::valid_name(&dec).is_ok() {
                name = dec;
            }
        }
        let src = file.path();
        let sm = fs::symlink_metadata(&src).map_err(|e| io_fail(&e, &src))?;
        self.add_bytes(sm.len());
        let Some((dst, place)) = self.resolve(&src, Some(&sm), dest.join(&name), Mode::Create)? else {
            return Ok(());
        };
        self.finalize(&src, &dst, place)?;
        if place == Place::New {
            self.note_created(&dst);
        }
        self.created.push(dst);
        self.add_item();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatos_por_extension() {
        assert_eq!(format_of(OsStr::new("a.ZIP")), Some(Fmt::Zip));
        assert_eq!(format_of(OsStr::new("a.tgz")), Some(Fmt::Tar(Some(Filter::Gzip))));
        assert_eq!(format_of(OsStr::new("a.tar.zst")), Some(Fmt::Tar(Some(Filter::Zstd))));
        assert_eq!(format_of(OsStr::new("a.tar")), Some(Fmt::Tar(None)));
        assert_eq!(format_of(OsStr::new("a.rar")), None);
        assert_eq!(format_of(OsStr::new(".zip")), None);
    }

    #[test]
    fn argumentos_que_parecen_opciones_o_listas() {
        assert_eq!(arg(Path::new("-rf")), OsString::from("./-rf"));
        assert_eq!(arg(Path::new("--help")), OsString::from("./--help"));
        assert_eq!(arg(Path::new("@lista")), OsString::from("./@lista"));
        assert_eq!(arg(Path::new("/a/@b")), OsString::from("/a/@b"));
        assert_eq!(arg(Path::new("normal")), OsString::from("normal"));
    }
}

#[cfg(test)]
mod progreso {
    use super::read_position;
    use std::io::{Read, Seek, SeekFrom};

    #[test]
    fn lee_la_posicion_de_un_archivo_abierto() {
        let p = std::env::temp_dir().join(format!("nido-pos-{}", std::process::id()));
        std::fs::write(&p, vec![7u8; 10_000]).unwrap();
        let p = std::fs::canonicalize(&p).unwrap();
        let mut f = std::fs::File::open(&p).unwrap();
        let mut b = [0u8; 1234];
        f.read_exact(&mut b).unwrap();
        assert_eq!(read_position(std::process::id(), &p), Some(1234));
        f.seek(SeekFrom::Start(8000)).unwrap();
        assert_eq!(read_position(std::process::id(), &p), Some(8000));
        drop(f);
        assert_eq!(read_position(std::process::id(), &p), None);
        let _ = std::fs::remove_file(&p);
    }
}
