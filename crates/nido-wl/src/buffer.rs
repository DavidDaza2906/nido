//! Cuentas de escala y de daño para los buffers shm, sin Wayland (se prueban solas).
//!
//! **Doble buffer con daño.** El compositor puede estar leyendo el buffer A mientras nido
//! escribe el B. Cuando le toca otra vez al A, le faltan los cambios que se hicieron en el B.
//! Por eso cada buffer guarda lo que tiene "viejo" ([`Stale`]): antes de pintar en él se copia
//! eso **del último buffer presentado** ([`copy_rects`]) y después la UI pinta solo el daño
//! de este cuadro directo ahí. No hay una copia privada del cuadro fuera de los buffers shm.
//!
//! **En reposo, un solo buffer.** Cuando la superficie está quieta, los buffers que el
//! compositor ya soltó (todos menos el último) devuelven sus páginas ([`release_pages`]) y
//! quedan "viejos enteros": el próximo cuadro los rehace copiando del último.

/// Un rectángulo en píxeles físicos: `(x, y, ancho, alto)`.
pub type R = (i32, i32, i32, i32);

/// Escala 1.0 en unidades de `wp_fractional_scale_v1` (120 = 1.0, 150 = 1.25, 180 = 1.5).
pub const SCALE_ONE: u32 = 120;

/// Tamaño físico de un lado lógico con escala `scale120`, redondeado como pide
/// `fractional-scale-v1` (`round(lógico × escala)`).
pub fn physical(logical: u32, scale120: u32) -> u32 {
    ((logical as u64 * scale120 as u64 + 60) / 120).max(1) as u32
}

/// Recorta `r` a un buffer de `w`×`h`. `None` si queda vacío.
pub fn clip(r: R, w: u32, h: u32) -> Option<R> {
    let x0 = r.0.max(0);
    let y0 = r.1.max(0);
    let x1 = r.0.saturating_add(r.2).min(w as i32);
    let y1 = r.1.saturating_add(r.3).min(h as i32);
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1 - x0, y1 - y0))
}

/// Copia los rectángulos `rects` de `src` a `dst` (los dos de `w`×`h`, 4 bytes por píxel,
/// sin relleno). Con `rects` = `None` copia todo.
pub fn copy_rects(dst: &mut [u8], src: &[u8], w: u32, h: u32, rects: Option<&[R]>) {
    let stride = w as usize * 4;
    let len = stride * h as usize;
    if dst.len() < len || src.len() < len {
        return;
    }
    let Some(rects) = rects else {
        dst[..len].copy_from_slice(&src[..len]);
        return;
    };
    for &r in rects {
        let Some((x, y, rw, rh)) = clip(r, w, h) else { continue };
        let (x, rw) = (x as usize * 4, rw as usize * 4);
        for row in y as usize..(y + rh) as usize {
            let o = row * stride + x;
            dst[o..o + rw].copy_from_slice(&src[o..o + rw]);
        }
    }
}

/// Devuelve al sistema las páginas enteras de `data` (memoria compartida de un buffer que nadie
/// está leyendo): `madvise(MADV_REMOVE)` las saca del memfd y después se leen como ceros.
pub fn release_pages(data: &mut [u8]) {
    // SAFETY: `sysconf` no tiene precondiciones.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as usize;
    let start = data.as_mut_ptr() as usize;
    let a = start.div_ceil(page) * page;
    let b = (start + data.len()) / page * page;
    if b > a {
        // SAFETY: `[a, b)` son páginas enteras dentro de `data` (redondeadas hacia adentro, sin
        // tocar las vecinas de otro buffer); el buffer no lo usa nadie y quien lo vuelva a usar
        // lo marca viejo entero y lo copia completo antes de mostrarlo.
        let r = unsafe { libc::madvise(a as *mut libc::c_void, b - a, libc::MADV_REMOVE) };
        if r != 0 {
            log::debug!("madvise(MADV_REMOVE): {}", std::io::Error::last_os_error());
        }
    }
}

/// Más de esto y se copia el buffer entero: sale más barato que recorrer tantos pedazos.
const MAX_RECTS: usize = 32;

/// Lo que un buffer tiene desactualizado respecto del último cuadro presentado.
#[derive(Clone, Debug, PartialEq)]
pub struct Stale(Option<Vec<R>>);

impl Stale {
    /// Un buffer nuevo: no tiene nada válido.
    pub fn full() -> Self {
        Stale(None)
    }

    /// Un buffer al día.
    pub fn clean() -> Self {
        Stale(Some(Vec::new()))
    }

    /// Otro buffer recibió `damage`: este queda viejo ahí.
    pub fn add(&mut self, damage: &[R]) {
        if let Some(v) = &mut self.0 {
            if damage.is_empty() || v.len() + damage.len() > MAX_RECTS {
                self.0 = None;
            } else {
                v.extend_from_slice(damage);
            }
        }
    }

    /// Lo que le falta a este buffer (`None` = todo) para estar al día con el último cuadro.
    /// Lo deja marcado como limpio.
    pub fn take(&mut self) -> Option<Vec<R>> {
        std::mem::replace(self, Stale::clean()).0
    }

    /// Lo que hay que copiar para dejar este buffer al día con `damage` aplicado (`None` =
    /// todo). Deja el buffer marcado como limpio. Un `damage` vacío significa "todo".
    pub fn take_with(&mut self, damage: &[R]) -> Option<Vec<R>> {
        let old = std::mem::replace(self, Stale::clean());
        match old.0 {
            Some(mut v) if !damage.is_empty() && v.len() + damage.len() <= MAX_RECTS => {
                v.extend_from_slice(damage);
                Some(v)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escalas_fraccionales() {
        assert_eq!(physical(800, 120), 800);
        assert_eq!(physical(800, 150), 1000);
        assert_eq!(physical(801, 150), 1001); // 1001,25 → 1001
        assert_eq!(physical(803, 180), 1205); // 1204,5 → 1205
        assert_eq!(physical(100, 240), 200);
        assert_eq!(physical(0, 150), 1);
    }

    #[test]
    fn recorte() {
        assert_eq!(clip((-5, -5, 10, 10), 100, 100), Some((0, 0, 5, 5)));
        assert_eq!(clip((95, 0, 10, 10), 100, 100), Some((95, 0, 5, 10)));
        assert_eq!(clip((200, 0, 10, 10), 100, 100), None);
        assert_eq!(clip((0, 0, 0, 10), 100, 100), None);
    }

    #[test]
    fn copia_solo_lo_danado() {
        let (w, h) = (4u32, 3u32);
        let src = vec![9u8; (w * h * 4) as usize];
        let mut dst = vec![0u8; (w * h * 4) as usize];
        copy_rects(&mut dst, &src, w, h, Some(&[(1, 1, 2, 1)]));
        let px = |d: &[u8], x: u32, y: u32| d[((y * w + x) * 4) as usize];
        assert_eq!(px(&dst, 1, 1), 9);
        assert_eq!(px(&dst, 2, 1), 9);
        assert_eq!(px(&dst, 0, 1), 0);
        assert_eq!(px(&dst, 3, 1), 0);
        assert_eq!(px(&dst, 1, 0), 0);
        copy_rects(&mut dst, &src, w, h, None);
        assert!(dst.iter().all(|&b| b == 9));
    }

    #[test]
    fn soltar_paginas_deja_ceros_y_no_toca_las_vecinas() {
        // Memoria compartida de verdad (un memfd, como el pool de SCTK).
        let len = 6 * 4096;
        // SAFETY: llamadas al sistema sobre un fd y un mapeo propios del test.
        unsafe {
            let fd = libc::memfd_create(c"nido-wl-test".as_ptr(), 0);
            assert!(fd >= 0);
            assert_eq!(libc::ftruncate(fd, len as libc::off_t), 0);
            let p = libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd, 0);
            assert_ne!(p, libc::MAP_FAILED);
            let all = std::slice::from_raw_parts_mut(p as *mut u8, len);
            all.fill(7);
            // Un "buffer" que empieza y termina a mitad de página.
            release_pages(&mut all[100..5 * 4096 + 10]);
            assert_eq!(all[99], 7, "la página del vecino de antes no se toca");
            assert_eq!(all[4095], 7, "la primera página es compartida: se conserva");
            assert!(all[4096..5 * 4096].iter().all(|&b| b == 0), "las páginas enteras se soltaron");
            assert_eq!(all[5 * 4096 + 20], 7, "la última página es compartida: se conserva");
            libc::munmap(p, len);
            libc::close(fd);
        }
    }

    #[test]
    fn doble_buffer_acumula_el_dano_del_otro() {
        // Dos buffers recién creados: el primero se copia entero.
        let mut a = Stale::full();
        let mut b = Stale::full();
        assert_eq!(a.take_with(&[(0, 0, 1, 1)]), None);
        b.add(&[(0, 0, 1, 1)]);
        // El B también se copia entero (nunca tuvo nada).
        assert_eq!(b.take_with(&[(5, 5, 1, 1)]), None);
        a.add(&[(5, 5, 1, 1)]);
        // Al volver al A: el daño de este cuadro más lo que se pintó en el B.
        assert_eq!(a.take_with(&[(7, 7, 1, 1)]), Some(vec![(5, 5, 1, 1), (7, 7, 1, 1)]));
        b.add(&[(7, 7, 1, 1)]);
        assert_eq!(b.take_with(&[(9, 9, 1, 1)]), Some(vec![(7, 7, 1, 1), (9, 9, 1, 1)]));
        // Daño vacío = todo.
        a.add(&[]);
        assert_eq!(a.take_with(&[(0, 0, 1, 1)]), None);
        // Demasiados pedazos = todo.
        let mut c = Stale::clean();
        c.add(&vec![(0, 0, 1, 1); MAX_RECTS + 1]);
        assert_eq!(c.take_with(&[(0, 0, 1, 1)]), None);
    }
}
