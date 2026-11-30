//! Los patrones de Lua (`string.find`, `match`, `gmatch`, `gsub`) con presupuesto de tiempo.
//!
//! Los de LuaJIT corren enteros dentro de C, donde el hook de instrucciones no llega: un
//! `("a"):rep(20000):find(".-.-.-.-b")` es O(n⁴) y colgaría la UI para siempre. Estos hacen lo
//! mismo (la semántica de Lua 5.1 tal como la implementa LuaJIT 2.1, incluidos `%g`, `%f` y
//! `%b`), escritos desde el manual, pero cada [`CHECK_EVERY`] pasos miran el reloj de la
//! llamada y cortan con [`TIMEOUT_MSG`](crate::sandbox::TIMEOUT_MSG).

use crate::sandbox::{Guard, TIMEOUT_MSG};
use mlua::{Lua, Value, Variadic};
use std::sync::Arc;

/// Cada cuántos pasos del emparejador se mira el reloj.
const CHECK_EVERY: u32 = 4096;
/// Capturas como máximo (las de Lua).
const MAX_CAPTURES: usize = 32;
/// Recursión máxima del emparejador (la de LuaJIT: «pattern too complex»).
const MAX_DEPTH: u32 = 200;

const CAP_UNFINISHED: isize = -1;
const CAP_POSITION: isize = -2;

/// Por qué paró el emparejador.
#[derive(Debug, PartialEq)]
pub enum Stop {
    /// Patrón mal formado (el texto es el de Lua).
    Bad(&'static str),
    /// Se pasó el tiempo de la llamada.
    Timeout,
}

type R<T> = Result<T, Stop>;

/// Una captura: un trozo del texto o una posición (`()`, base 1).
#[derive(Clone, Debug, PartialEq)]
pub enum Cap<'s> {
    Str(&'s [u8]),
    Pos(usize),
}

pub struct Matcher<'s, 'p, 'c> {
    src: &'s [u8],
    pat: &'p [u8],
    level: usize,
    caps: [(usize, isize); MAX_CAPTURES],
    depth: u32,
    steps: u32,
    expired: &'c dyn Fn() -> bool,
}

fn class(c: u8, cl: u8) -> bool {
    let r = match cl.to_ascii_lowercase() {
        b'a' => c.is_ascii_alphabetic(),
        b'c' => c.is_ascii_control(),
        b'd' => c.is_ascii_digit(),
        b'g' => c.is_ascii_graphic(),
        b'l' => c.is_ascii_lowercase(),
        b'p' => c.is_ascii_punctuation(),
        // isspace de C: también \v.
        b's' => matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c),
        b'u' => c.is_ascii_uppercase(),
        b'w' => c.is_ascii_alphanumeric(),
        b'x' => c.is_ascii_hexdigit(),
        b'z' => c == 0,
        _ => return cl == c,
    };
    if cl.is_ascii_uppercase() { !r } else { r }
}

impl<'s, 'p, 'c> Matcher<'s, 'p, 'c> {
    pub fn new(src: &'s [u8], pat: &'p [u8], expired: &'c dyn Fn() -> bool) -> Self {
        Matcher { src, pat, level: 0, caps: [(0, 0); MAX_CAPTURES], depth: 0, steps: 0, expired }
    }

    fn step(&mut self) -> R<()> {
        self.steps += 1;
        if self.steps >= CHECK_EVERY {
            self.steps = 0;
            if (self.expired)() {
                return Err(Stop::Timeout);
            }
        }
        Ok(())
    }

    fn pat_at(&self, i: usize) -> u8 {
        self.pat.get(i).copied().unwrap_or(0)
    }

    /// Dónde termina la clase que empieza en `p`.
    fn class_end(&self, mut p: usize) -> R<usize> {
        let c = self.pat[p];
        p += 1;
        match c {
            b'%' => {
                if p >= self.pat.len() {
                    return Err(Stop::Bad("malformed pattern (ends with '%')"));
                }
                Ok(p + 1)
            }
            b'[' => {
                if self.pat_at(p) == b'^' {
                    p += 1;
                }
                // El primer carácter va siempre dentro (así `[]]` es un conjunto con `]`).
                loop {
                    if p >= self.pat.len() {
                        return Err(Stop::Bad("malformed pattern (missing ']')"));
                    }
                    let c = self.pat[p];
                    p += 1;
                    if c == b'%' && p < self.pat.len() {
                        p += 1;
                    }
                    if self.pat_at(p) == b']' && p < self.pat.len() {
                        return Ok(p + 1);
                    }
                }
            }
            _ => Ok(p),
        }
    }

    /// `[...]` con `p` en el `[` y `ec` en el `]`.
    fn bracket(&self, c: u8, mut p: usize, ec: usize) -> bool {
        let mut sig = true;
        if self.pat_at(p + 1) == b'^' {
            sig = false;
            p += 1;
        }
        p += 1;
        while p < ec {
            let pc = self.pat[p];
            if pc == b'%' {
                p += 1;
                if class(c, self.pat_at(p)) {
                    return sig;
                }
            } else if self.pat_at(p + 1) == b'-' && p + 2 < ec {
                if pc <= c && c <= self.pat[p + 2] {
                    return sig;
                }
                p += 2;
            } else if pc == c {
                return sig;
            }
            p += 1;
        }
        !sig
    }

    fn single(&self, s: usize, p: usize, ep: usize) -> bool {
        let Some(&c) = self.src.get(s) else { return false };
        match self.pat[p] {
            b'.' => true,
            b'%' => class(c, self.pat_at(p + 1)),
            b'[' => self.bracket(c, p, ep - 1),
            pc => pc == c,
        }
    }

    /// Intenta emparejar el patrón desde `p` con el texto desde `s`. Devuelve dónde terminó.
    pub fn do_match(&mut self, s: usize, p: usize) -> R<Option<usize>> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Stop::Bad("pattern too complex"));
        }
        let r = self.match_inner(s, p);
        self.depth -= 1;
        r
    }

    fn match_inner(&mut self, mut s: usize, mut p: usize) -> R<Option<usize>> {
        loop {
            self.step()?;
            if p >= self.pat.len() {
                return Ok(Some(s));
            }
            match self.pat[p] {
                b'(' => {
                    return if self.pat_at(p + 1) == b')' {
                        self.start_capture(s, p + 2, CAP_POSITION)
                    } else {
                        self.start_capture(s, p + 1, CAP_UNFINISHED)
                    };
                }
                b')' => return self.end_capture(s, p + 1),
                b'$' if p + 1 == self.pat.len() => return Ok((s == self.src.len()).then_some(s)),
                b'%' if self.pat_at(p + 1) == b'b' => match self.balance(s, p + 2)? {
                    Some(e) => {
                        s = e;
                        p += 4;
                        continue;
                    }
                    None => return Ok(None),
                },
                b'%' if self.pat_at(p + 1) == b'f' => {
                    p += 2;
                    if self.pat_at(p) != b'[' {
                        return Err(Stop::Bad("missing '[' after '%f' in pattern"));
                    }
                    let ep = self.class_end(p)?;
                    let prev = if s == 0 { 0 } else { self.src[s - 1] };
                    let cur = self.src.get(s).copied().unwrap_or(0);
                    if !self.bracket(prev, p, ep - 1) && self.bracket(cur, p, ep - 1) {
                        p = ep;
                        continue;
                    }
                    return Ok(None);
                }
                b'%' if self.pat_at(p + 1).is_ascii_digit() => match self.match_capture(s, self.pat_at(p + 1))? {
                    Some(e) => {
                        s = e;
                        p += 2;
                        continue;
                    }
                    None => return Ok(None),
                },
                _ => {}
            }
            let ep = self.class_end(p)?;
            let m = self.single(s, p, ep);
            match self.pat_at(ep) {
                b'?' if ep < self.pat.len() => {
                    if m && let Some(e) = self.do_match(s + 1, ep + 1)? {
                        return Ok(Some(e));
                    }
                    p = ep + 1;
                }
                b'*' if ep < self.pat.len() => return self.max_expand(s, p, ep),
                b'+' if ep < self.pat.len() => return if m { self.max_expand(s + 1, p, ep) } else { Ok(None) },
                b'-' if ep < self.pat.len() => return self.min_expand(s, p, ep),
                _ => {
                    if !m {
                        return Ok(None);
                    }
                    s += 1;
                    p = ep;
                }
            }
        }
    }

    fn balance(&mut self, s: usize, p: usize) -> R<Option<usize>> {
        if p + 1 >= self.pat.len() {
            return Err(Stop::Bad("unbalanced pattern"));
        }
        let (b, e) = (self.pat[p], self.pat[p + 1]);
        if self.src.get(s) != Some(&b) {
            return Ok(None);
        }
        let mut depth = 1usize;
        let mut i = s + 1;
        while i < self.src.len() {
            self.step()?;
            let c = self.src[i];
            if c == e {
                depth -= 1;
                if depth == 0 {
                    return Ok(Some(i + 1));
                }
            } else if c == b {
                depth += 1;
            }
            i += 1;
        }
        Ok(None)
    }

    fn max_expand(&mut self, s: usize, p: usize, ep: usize) -> R<Option<usize>> {
        let mut i = 0usize;
        while self.single(s + i, p, ep) {
            self.step()?;
            i += 1;
        }
        loop {
            if let Some(e) = self.do_match(s + i, ep + 1)? {
                return Ok(Some(e));
            }
            if i == 0 {
                return Ok(None);
            }
            i -= 1;
        }
    }

    fn min_expand(&mut self, mut s: usize, p: usize, ep: usize) -> R<Option<usize>> {
        loop {
            if let Some(e) = self.do_match(s, ep + 1)? {
                return Ok(Some(e));
            }
            if self.single(s, p, ep) {
                s += 1;
            } else {
                return Ok(None);
            }
        }
    }

    fn start_capture(&mut self, s: usize, p: usize, what: isize) -> R<Option<usize>> {
        if self.level >= MAX_CAPTURES {
            return Err(Stop::Bad("too many captures"));
        }
        self.caps[self.level] = (s, what);
        self.level += 1;
        let r = self.do_match(s, p)?;
        if r.is_none() {
            self.level -= 1;
        }
        Ok(r)
    }

    fn end_capture(&mut self, s: usize, p: usize) -> R<Option<usize>> {
        let Some(l) = (0..self.level).rev().find(|&i| self.caps[i].1 == CAP_UNFINISHED) else {
            return Err(Stop::Bad("invalid pattern capture"));
        };
        self.caps[l].1 = (s - self.caps[l].0) as isize;
        let r = self.do_match(s, p)?;
        if r.is_none() {
            self.caps[l].1 = CAP_UNFINISHED;
        }
        Ok(r)
    }

    fn match_capture(&mut self, s: usize, d: u8) -> R<Option<usize>> {
        let l = (d as isize) - (b'1' as isize);
        if l < 0 || l as usize >= self.level || self.caps[l as usize].1 == CAP_UNFINISHED {
            return Err(Stop::Bad("invalid capture index"));
        }
        let (start, len) = self.caps[l as usize];
        // Una captura de posición (`()`) mide `CAP_POSITION`: en LuaJIT su largo sin signo es
        // enorme y la referencia nunca empareja; aquí, igual.
        let Ok(len) = usize::try_from(len) else { return Ok(None) };
        if self.src.len() - s >= len && self.src[start..start + len] == self.src[s..s + len] {
            Ok(Some(s + len))
        } else {
            Ok(None)
        }
    }

    /// La captura `i` del emparejamiento `[s, e)`. Sin capturas, la 0 es todo.
    pub fn capture(&self, i: usize, s: usize, e: usize) -> R<Cap<'s>> {
        if i >= self.level {
            return if i == 0 { Ok(Cap::Str(&self.src[s..e])) } else { Err(Stop::Bad("invalid capture index")) };
        }
        let (start, len) = self.caps[i];
        match len {
            CAP_UNFINISHED => Err(Stop::Bad("unfinished capture")),
            CAP_POSITION => Ok(Cap::Pos(start + 1)),
            n => Ok(Cap::Str(&self.src[start..start + n as usize])),
        }
    }

    /// Todas las capturas (o el emparejamiento entero si no hay y `whole`).
    #[cfg(test)]
    pub fn captures(&self, s: usize, e: usize, whole: bool) -> R<Vec<Cap<'s>>> {
        let n = if self.level == 0 && whole { 1 } else { self.level };
        (0..n).map(|i| self.capture(i, s, e)).collect()
    }

    /// Busca desde `init` (base 0), con el `^` inicial como ancla. Devuelve `[inicio, fin)`.
    #[cfg(test)]
    pub fn search(&mut self, init: usize) -> R<Option<(usize, usize)>> {
        let anchor = self.pat.first() == Some(&b'^');
        let p = usize::from(anchor);
        let mut s = init;
        loop {
            self.level = 0;
            if let Some(e) = self.do_match(s, p)? {
                return Ok(Some((s, e)));
            }
            s += 1;
            if anchor || s > self.src.len() {
                return Ok(None);
            }
        }
    }
}

// ---------------------------------------------------------------- de cara a Lua

/// Cómo busca [`install`]: `find` y `match` respetan el `^` inicial; `gmatch` y `gsub` (que
/// quita el `^` él mismo) buscan sin ancla (2); `ONCE` prueba solo en la posición inicial;
/// `PLAIN` busca el texto tal cual (`find` con `plain` o sin especiales: el de LuaJIT es
/// O(n·m) en C, y `("a"):rep(1e6):find(("a"):rep(5e5) .. "b", 1, true)` no termina).
const MODE_SEARCH: i64 = 0;
const MODE_ONCE: i64 = 1;
const MODE_PLAIN: i64 = 3;

/// La marca con la que el emparejador avisa un error al preludio (`ERR, mensaje`): así el error
/// llega como un texto con la posición de quien llamó, igual que los de LuaJIT, y no como un
/// objeto de error de mlua con traza.
static ERR_MARK: u8 = 0;

fn err_mark() -> Value {
    Value::LightUserData(mlua::LightUserData(std::ptr::addr_of!(ERR_MARK) as *mut std::ffi::c_void))
}

/// Una vuelta del emparejador: busca `pat` en `src` desde `init` (base 0, ya acotado) y
/// devuelve `inicio, fin` (base 0, `[inicio, fin)`) y hasta `want` capturas, o nada.
fn pm(lua: &Lua, src: &[u8], pat: &[u8], init: usize, mode: i64, want: usize, g: &Guard) -> R<Vec<Value>> {
    let expired = || g.expired();
    if mode == MODE_PLAIN {
        let mut m = Matcher::new(src, pat, &expired);
        let mut s = init.min(src.len());
        while s + pat.len() <= src.len() {
            if src[s..].starts_with(pat) {
                return Ok(vec![Value::Integer(s as i64), Value::Integer((s + pat.len()) as i64)]);
            }
            // Con un texto largo cada comparación ya es cara: se mira el reloj en cada una.
            if pat.len() > 256 && expired() {
                return Err(Stop::Timeout);
            }
            m.step()?;
            s += 1;
        }
        return Ok(Vec::new());
    }
    let anchor = mode == MODE_SEARCH && pat.first() == Some(&b'^');
    let mut m = Matcher::new(src, &pat[usize::from(anchor)..], &expired);
    let mut s = init.min(src.len());
    let e = loop {
        m.level = 0;
        if let Some(e) = m.do_match(s, 0)? {
            break e;
        }
        s += 1;
        if anchor || mode == MODE_ONCE || s > src.len() {
            return Ok(Vec::new());
        }
    };
    let mut out = vec![Value::Integer(s as i64), Value::Integer(e as i64)];
    for i in 0..m.level.min(want) {
        out.push(match m.capture(i, s, e)? {
            Cap::Str(b) => lua.create_string(b).map(Value::String).map_err(|_| Stop::Bad("not enough memory"))?,
            Cap::Pos(p) => Value::Integer(p as i64),
        });
    }
    Ok(out)
}

/// Pone el emparejador con presupuesto como `__nido_pm` para que el preludio arme con él
/// `string.find`, `match`, `gmatch` y `gsub` (que así corren en Lua, con el reloj, y solo el
/// emparejamiento en sí corre aquí, mirando el reloj cada [`CHECK_EVERY`] pasos).
pub fn install(lua: &Lua, guard: &Arc<Guard>) -> mlua::Result<()> {
    let g = guard.clone();
    let f = lua.create_function(
        move |lua, (s, p, init, mode, want): (mlua::LuaString, mlua::LuaString, i64, i64, i64)| {
            let r = pm(lua, &s.as_bytes(), &p.as_bytes(), init.max(0) as usize, mode, want.max(0) as usize, &g);
            Ok(Variadic::from_iter(match r {
                Ok(v) => v,
                Err(Stop::Bad(m)) => vec![err_mark(), Value::String(lua.create_string(m)?)],
                Err(Stop::Timeout) => vec![err_mark(), Value::String(lua.create_string(TIMEOUT_MSG)?)],
            }))
        },
    )?;
    lua.globals().raw_set("__nido_pm", f)?;
    lua.globals().raw_set("__nido_perr", err_mark())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn never() -> bool {
        false
    }

    fn find(s: &str, p: &str) -> Option<(usize, usize, Vec<String>)> {
        let mut m = Matcher::new(s.as_bytes(), p.as_bytes(), &never);
        let (st, e) = m.search(0).unwrap()?;
        let caps = m
            .captures(st, e, false)
            .unwrap()
            .into_iter()
            .map(|c| match c {
                Cap::Str(b) => String::from_utf8_lossy(b).into_owned(),
                Cap::Pos(p) => format!("@{p}"),
            })
            .collect();
        Some((st + 1, e, caps))
    }

    #[test]
    fn como_lua() {
        assert_eq!(find("hello world", "o w"), Some((5, 7, vec![])));
        assert_eq!(find("  key = val  ", "^%s*(%w+)%s*=%s*(.-)%s*$"), Some((1, 13, vec!["key".into(), "val".into()])));
        assert_eq!(find("hello", "()ll()"), Some((3, 4, vec!["@3".into(), "@5".into()])));
        assert_eq!(find("THE (quick) fox", "%((%a+)%)"), Some((5, 11, vec!["quick".into()])));
        assert_eq!(find("f(a(b)c)", "%b()"), Some((2, 8, vec![])));
        assert_eq!(find("THE END", "%f[%a]%a+"), Some((1, 3, vec![])));
        assert_eq!(find("x", "[%a-z]").map(|r| r.0), Some(1));
        assert_eq!(find("-", "[a-]").map(|r| r.0), Some(1));
        assert_eq!(find("]", "[]]").map(|r| r.0), Some(1));
        assert_eq!(find("^", "[^^]"), None);
        assert_eq!(find("abab", "(ab)%1"), Some((1, 4, vec!["ab".into()])));
        // Una referencia a una captura de posición no empareja nunca (como en LuaJIT).
        assert_eq!(find("abc", "()%1"), None);
        assert_eq!(find("a b", "%g"), Some((1, 1, vec![])));
        assert_eq!(find("aaa", "^a-$"), Some((1, 3, vec![])));
        assert_eq!(find("abc", "x*"), Some((1, 0, vec![])));
    }

    #[test]
    fn errores_de_patron() {
        let e = |p: &str| Matcher::new(b"abc", p.as_bytes(), &never).search(0).unwrap_err();
        assert_eq!(e("%"), Stop::Bad("malformed pattern (ends with '%')"));
        assert_eq!(e("[a"), Stop::Bad("malformed pattern (missing ']')"));
        assert_eq!(e("%f"), Stop::Bad("missing '[' after '%f' in pattern"));
        assert_eq!(e("%1"), Stop::Bad("invalid capture index"));
        assert_eq!(e("a)"), Stop::Bad("invalid pattern capture"));
        assert_eq!(e(&"(".repeat(40)), Stop::Bad("too many captures"));
    }

    #[test]
    fn un_patron_catastrofico_respeta_el_reloj() {
        let s = "a".repeat(20_000);
        let t0 = std::time::Instant::now();
        let corta = || t0.elapsed() > std::time::Duration::from_millis(50);
        let r = Matcher::new(s.as_bytes(), b".-.-.-.-b", &corta).search(0);
        assert_eq!(r, Err(Stop::Timeout));
        assert!(t0.elapsed() < std::time::Duration::from_millis(200), "{:?}", t0.elapsed());
    }
}
