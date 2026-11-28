//! Leer y escribir los pipes de arrastrar y soltar y del portapapeles **en hilos propios**, para
//! que una app lenta o colgada no congele la ventana. La lectura tiene un tiempo límite y un
//! tamaño máximo.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::time::{Duration, Instant};

/// Más que esto no se acepta de otra app (una imagen grande cabe de sobra).
pub const MAX_BYTES: usize = 256 << 20;
/// Si la otra app no manda nada en este tiempo, se abandona.
pub const TIMEOUT: Duration = Duration::from_secs(5);

/// Espera a que `fd` tenga algo para leer, como mucho `timeout`.
fn wait_readable(fd: &File, timeout: Duration) -> io::Result<bool> {
    let mut p = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    loop {
        // SAFETY: `p` es un único pollfd válido durante la llamada.
        let r = unsafe { libc::poll(&mut p, 1, ms) };
        if r < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        return Ok(r > 0);
    }
}

/// Lee todo hasta que la otra punta cierra. Error si tarda más de `timeout` sin mandar nada o
/// si se pasa de `max` bytes.
pub fn read_all(fd: OwnedFd, timeout: Duration, max: usize) -> io::Result<Vec<u8>> {
    let mut f = File::from(fd);
    let mut out = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    let start = Instant::now();
    loop {
        if !wait_readable(&f, timeout)? {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "la otra app no mandó los datos a tiempo"));
        }
        match f.read(&mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                if out.len() + n > max {
                    return Err(io::Error::other("los datos ofrecidos son demasiado grandes"));
                }
                out.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
        // Un goteo infinito tampoco puede tener el hilo para siempre.
        if start.elapsed() > timeout * 12 {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "la transferencia tardó demasiado"));
        }
    }
}

/// Lee en un hilo y le pasa el resultado a `done`.
pub fn read_in_thread(fd: OwnedFd, done: impl FnOnce(io::Result<Vec<u8>>) + Send + 'static) {
    let spawned =
        std::thread::Builder::new().name("nido-wl-leer".into()).spawn(move || done(read_all(fd, TIMEOUT, MAX_BYTES)));
    if let Err(e) = spawned {
        log::warn!("no se pudo crear el hilo de lectura: {e}");
    }
}

/// Escribe `data` en un hilo y cierra. Si la otra app cierra antes, se ignora (`EPIPE`).
pub fn write_in_thread(fd: OwnedFd, data: Vec<u8>) {
    let spawned = std::thread::Builder::new().name("nido-wl-escribir".into()).spawn(move || {
        let mut f = File::from(fd);
        if let Err(e) = f.write_all(&data)
            && e.kind() != io::ErrorKind::BrokenPipe
        {
            log::debug!("no se pudo mandar el portapapeles: {e}");
        }
    });
    if let Err(e) = spawned {
        log::warn!("no se pudo crear el hilo de escritura: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::FromRawFd;

    fn pipe() -> (OwnedFd, OwnedFd) {
        let mut fds = [0; 2];
        // SAFETY: `fds` tiene espacio para los dos descriptores.
        let r = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
        assert_eq!(r, 0);
        // SAFETY: los dos fds acaban de crearse y son nuestros.
        unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
    }

    #[test]
    fn ida_y_vuelta_por_un_pipe() {
        let (r, w) = pipe();
        let data: Vec<u8> = (0..300_000u32).map(|i| i as u8).collect();
        write_in_thread(w, data.clone());
        assert_eq!(read_all(r, TIMEOUT, MAX_BYTES).unwrap(), data);
    }

    #[test]
    fn se_rinde_si_nadie_escribe() {
        let (r, w) = pipe();
        let t = Instant::now();
        let e = read_all(r, Duration::from_millis(50), MAX_BYTES).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert!(t.elapsed() < Duration::from_secs(2));
        drop(w);
    }

    #[test]
    fn limite_de_tamano() {
        let (r, w) = pipe();
        write_in_thread(w, vec![1; 10_000]);
        assert!(read_all(r, TIMEOUT, 100).is_err());
    }
}
