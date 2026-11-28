//! Protocolo D-Bus mínimo: lo justo para ser un servicio en el bus de sesión.
//!
//! Por qué no `zbus`: ver `rfcs/0008-W2-8-zbus-6-no-existe-con-esas-features.md`. Esto cubre la
//! especificación de D-Bus en lo que un servicio necesita:
//!
//! - direcciones `unix:path=` y `unix:abstract=` (con `;` y escapes `%xx`),
//! - autenticación `EXTERNAL` con el uid del proceso,
//! - mensajes en ambos órdenes de bytes (escribimos siempre little-endian),
//! - todos los tipos de la firma (`ybnqiuxtdsogavh`, estructuras y diccionarios), con límites de
//!   tamaño y de anidamiento para que un mensaje malicioso no tumbe el proceso.
//!
//! No negocia descriptores de archivo (`h` se lee como índice, nunca llega un fd).

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

/// Tamaño máximo de un mensaje (la especificación permite 128 MiB; con 64 sobra).
const MAX_MSG: usize = 64 << 20;
/// Anidamiento máximo de tipos (la especificación pone 32 para arreglos y 32 para estructuras).
const MAX_DEPTH: u32 = 64;

pub const METHOD_CALL: u8 = 1;
pub const METHOD_RETURN: u8 = 2;
pub const ERROR: u8 = 3;
pub const SIGNAL: u8 = 4;

/// Bandera `NO_REPLY_EXPECTED`.
pub const NO_REPLY: u8 = 0x1;

/// Un valor D-Bus cualquiera.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Byte(u8),
    Bool(bool),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F64(f64),
    Str(String),
    Path(String),
    Sig(String),
    /// Firma del elemento y elementos (la firma hace falta para los arreglos vacíos).
    Array(String, Vec<Value>),
    Struct(Vec<Value>),
    /// Entrada de diccionario `{kv}`; solo dentro de un `Array`.
    Entry(Box<Value>, Box<Value>),
    Variant(Box<Value>),
    /// Índice de descriptor (`h`). No se negocian fds, así que nunca es válido.
    Fd(u32),
}

impl Value {
    pub fn signature(&self) -> String {
        let mut s = String::new();
        self.sig_into(&mut s);
        s
    }

    fn sig_into(&self, s: &mut String) {
        match self {
            Value::Byte(_) => s.push('y'),
            Value::Bool(_) => s.push('b'),
            Value::I16(_) => s.push('n'),
            Value::U16(_) => s.push('q'),
            Value::I32(_) => s.push('i'),
            Value::U32(_) => s.push('u'),
            Value::I64(_) => s.push('x'),
            Value::U64(_) => s.push('t'),
            Value::F64(_) => s.push('d'),
            Value::Str(_) => s.push('s'),
            Value::Path(_) => s.push('o'),
            Value::Sig(_) => s.push('g'),
            Value::Array(e, _) => {
                s.push('a');
                s.push_str(e);
            }
            Value::Struct(v) => {
                s.push('(');
                for x in v {
                    x.sig_into(s);
                }
                s.push(')');
            }
            Value::Entry(k, v) => {
                s.push('{');
                k.sig_into(s);
                v.sig_into(s);
                s.push('}');
            }
            Value::Variant(_) => s.push('v'),
            Value::Fd(_) => s.push('h'),
        }
    }

    /// Quita las capas de `Variant`.
    pub fn inner(&self) -> &Value {
        let mut v = self;
        while let Value::Variant(x) = v {
            v = x;
        }
        v
    }

    pub fn as_str(&self) -> Option<&str> {
        match self.inner() {
            Value::Str(s) | Value::Path(s) | Value::Sig(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self.inner() {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_u32(&self) -> Option<u32> {
        match self.inner() {
            Value::U32(u) => Some(*u),
            _ => None,
        }
    }

    /// Elementos de un arreglo o campos de una estructura.
    pub fn items(&self) -> Option<&[Value]> {
        match self.inner() {
            Value::Array(_, v) | Value::Struct(v) => Some(v),
            _ => None,
        }
    }

    /// `ay` como bytes.
    pub fn as_bytes(&self) -> Option<Vec<u8>> {
        match self.inner() {
            Value::Array(e, v) if e == "y" => v
                .iter()
                .map(|x| match x {
                    Value::Byte(b) => Some(*b),
                    _ => None,
                })
                .collect(),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn bytes(b: &[u8]) -> Value {
        Value::Array("y".into(), b.iter().map(|x| Value::Byte(*x)).collect())
    }

    pub fn strs(v: impl IntoIterator<Item = String>) -> Value {
        Value::Array("s".into(), v.into_iter().map(Value::Str).collect())
    }

    /// Diccionario `a{sv}`.
    pub fn dict(v: Vec<(String, Value)>) -> Value {
        Value::Array(
            "{sv}".into(),
            v.into_iter()
                .map(|(k, x)| Value::Entry(Box::new(Value::Str(k)), Box::new(Value::Variant(Box::new(x)))))
                .collect(),
        )
    }

    /// Lee un `a{sv}` como pares (clave, valor sin la capa de variante).
    pub fn dict_entries(&self) -> Vec<(&str, &Value)> {
        let mut out = vec![];
        if let Some(items) = self.items() {
            for it in items {
                if let Value::Entry(k, v) = it
                    && let Some(k) = k.as_str()
                {
                    out.push((k, v.inner()));
                }
            }
        }
        out
    }
}

// --- firmas ---

fn sig_err(m: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("D-Bus: {m}"))
}

/// Largo en bytes del primer tipo completo de `sig`.
fn single_type_len(sig: &[u8], depth: u32) -> io::Result<usize> {
    if depth > MAX_DEPTH {
        return Err(sig_err("firma demasiado anidada"));
    }
    let Some(&c) = sig.first() else { return Err(sig_err("firma incompleta")) };
    match c {
        b'y' | b'b' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'd' | b's' | b'o' | b'g' | b'v' | b'h' => Ok(1),
        b'a' => Ok(1 + single_type_len(&sig[1..], depth + 1)?),
        b'(' => {
            let mut i = 1;
            while sig.get(i) != Some(&b')') {
                if i >= sig.len() {
                    return Err(sig_err("estructura sin cerrar"));
                }
                i += single_type_len(&sig[i..], depth + 1)?;
            }
            if i == 1 {
                return Err(sig_err("estructura vacía"));
            }
            Ok(i + 1)
        }
        b'{' => {
            let k = single_type_len(&sig[1..], depth + 1)?;
            let v = single_type_len(&sig[1 + k..], depth + 1)?;
            if sig.get(1 + k + v) != Some(&b'}') {
                return Err(sig_err("entrada de diccionario mal formada"));
            }
            Ok(k + v + 2)
        }
        _ => Err(sig_err("tipo desconocido en la firma")),
    }
}

/// Parte una firma en sus tipos completos.
pub fn split_sig(sig: &str) -> io::Result<Vec<&str>> {
    let b = sig.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let n = single_type_len(&b[i..], 0)?;
        out.push(&sig[i..i + n]);
        i += n;
    }
    Ok(out)
}

fn alignment(c: u8) -> usize {
    match c {
        b'y' | b'g' | b'v' => 1,
        b'n' | b'q' => 2,
        b'b' | b'i' | b'u' | b's' | b'o' | b'a' | b'h' => 4,
        _ => 8, // x t d ( {
    }
}

// --- lectura ---

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    be: bool,
}

impl<'a> Reader<'a> {
    fn align(&mut self, n: usize) -> io::Result<()> {
        let p = (self.pos + n - 1) & !(n - 1);
        if p > self.buf.len() {
            return Err(sig_err("mensaje truncado"));
        }
        self.pos = p;
        Ok(())
    }

    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let end =
            self.pos.checked_add(n).filter(|e| *e <= self.buf.len()).ok_or_else(|| sig_err("mensaje truncado"))?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn fixed<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        self.align(N)?;
        let mut a = [0u8; N];
        a.copy_from_slice(self.take(N)?);
        if self.be {
            a.reverse();
        }
        // `a` queda en little-endian.
        Ok(a)
    }

    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.fixed::<4>()?))
    }

    fn string(&mut self, len: usize) -> io::Result<String> {
        let b = self.take(len)?;
        if self.take(1)? != [0] {
            return Err(sig_err("cadena sin terminar"));
        }
        String::from_utf8(b.to_vec()).map_err(|_| sig_err("cadena no UTF-8"))
    }

    fn read(&mut self, sig: &str, depth: u32) -> io::Result<Value> {
        if depth > MAX_DEPTH {
            return Err(sig_err("valor demasiado anidado"));
        }
        let b = sig.as_bytes();
        let Some(&c) = b.first() else { return Err(sig_err("firma vacía")) };
        Ok(match c {
            b'y' => Value::Byte(self.take(1)?[0]),
            b'b' => match self.u32()? {
                0 => Value::Bool(false),
                1 => Value::Bool(true),
                _ => return Err(sig_err("booleano inválido")),
            },
            b'n' => Value::I16(i16::from_le_bytes(self.fixed::<2>()?)),
            b'q' => Value::U16(u16::from_le_bytes(self.fixed::<2>()?)),
            b'i' => Value::I32(i32::from_le_bytes(self.fixed::<4>()?)),
            b'u' => Value::U32(self.u32()?),
            b'h' => Value::Fd(self.u32()?),
            b'x' => Value::I64(i64::from_le_bytes(self.fixed::<8>()?)),
            b't' => Value::U64(u64::from_le_bytes(self.fixed::<8>()?)),
            b'd' => Value::F64(f64::from_le_bytes(self.fixed::<8>()?)),
            b's' | b'o' => {
                let n = self.u32()? as usize;
                let s = self.string(n)?;
                if c == b's' { Value::Str(s) } else { Value::Path(s) }
            }
            b'g' => {
                let n = self.take(1)?[0] as usize;
                Value::Sig(self.string(n)?)
            }
            b'v' => {
                let n = self.take(1)?[0] as usize;
                let s = self.string(n)?;
                let parts = split_sig(&s)?;
                if parts.len() != 1 {
                    return Err(sig_err("variante con más de un tipo"));
                }
                Value::Variant(Box::new(self.read(&s, depth + 1)?))
            }
            b'a' => {
                let elem = &sig[1..];
                let n = self.u32()? as usize;
                if n > MAX_MSG {
                    return Err(sig_err("arreglo demasiado grande"));
                }
                self.align(alignment(elem.as_bytes()[0]))?;
                let end = self
                    .pos
                    .checked_add(n)
                    .filter(|e| *e <= self.buf.len())
                    .ok_or_else(|| sig_err("arreglo truncado"))?;
                let mut items = vec![];
                while self.pos < end {
                    items.push(self.read(elem, depth + 1)?);
                }
                if self.pos != end {
                    return Err(sig_err("arreglo mal medido"));
                }
                Value::Array(elem.to_string(), items)
            }
            b'(' => {
                self.align(8)?;
                let mut fields = vec![];
                for t in split_sig(&sig[1..sig.len() - 1])? {
                    fields.push(self.read(t, depth + 1)?);
                }
                Value::Struct(fields)
            }
            b'{' => {
                self.align(8)?;
                let parts = split_sig(&sig[1..sig.len() - 1])?;
                if parts.len() != 2 {
                    return Err(sig_err("entrada de diccionario mal formada"));
                }
                let k = self.read(parts[0], depth + 1)?;
                let v = self.read(parts[1], depth + 1)?;
                Value::Entry(Box::new(k), Box::new(v))
            }
            _ => return Err(sig_err("tipo desconocido")),
        })
    }
}

// --- escritura (siempre little-endian) ---

#[derive(Default)]
struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn align(&mut self, n: usize) {
        while !self.buf.len().is_multiple_of(n) {
            self.buf.push(0);
        }
    }

    fn u32(&mut self, x: u32) {
        self.align(4);
        self.buf.extend_from_slice(&x.to_le_bytes());
    }

    fn write(&mut self, v: &Value) {
        match v {
            Value::Byte(b) => self.buf.push(*b),
            Value::Bool(b) => self.u32(*b as u32),
            Value::I16(x) => {
                self.align(2);
                self.buf.extend_from_slice(&x.to_le_bytes());
            }
            Value::U16(x) => {
                self.align(2);
                self.buf.extend_from_slice(&x.to_le_bytes());
            }
            Value::I32(x) => {
                self.align(4);
                self.buf.extend_from_slice(&x.to_le_bytes());
            }
            Value::U32(x) | Value::Fd(x) => self.u32(*x),
            Value::I64(x) => {
                self.align(8);
                self.buf.extend_from_slice(&x.to_le_bytes());
            }
            Value::U64(x) => {
                self.align(8);
                self.buf.extend_from_slice(&x.to_le_bytes());
            }
            Value::F64(x) => {
                self.align(8);
                self.buf.extend_from_slice(&x.to_le_bytes());
            }
            Value::Str(s) | Value::Path(s) => {
                self.u32(s.len() as u32);
                self.buf.extend_from_slice(s.as_bytes());
                self.buf.push(0);
            }
            Value::Sig(s) => {
                self.buf.push(s.len() as u8);
                self.buf.extend_from_slice(s.as_bytes());
                self.buf.push(0);
            }
            Value::Variant(x) => {
                let s = x.signature();
                self.buf.push(s.len() as u8);
                self.buf.extend_from_slice(s.as_bytes());
                self.buf.push(0);
                self.write(x);
            }
            Value::Array(elem, items) => {
                self.u32(0);
                let len_at = self.buf.len() - 4;
                self.align(alignment(elem.as_bytes().first().copied().unwrap_or(b'y')));
                let start = self.buf.len();
                for it in items {
                    self.write(it);
                }
                let n = (self.buf.len() - start) as u32;
                self.buf[len_at..len_at + 4].copy_from_slice(&n.to_le_bytes());
            }
            Value::Struct(fields) => {
                self.align(8);
                for f in fields {
                    self.write(f);
                }
            }
            Value::Entry(k, x) => {
                self.align(8);
                self.write(k);
                self.write(x);
            }
        }
    }
}

// --- mensajes ---

/// Un mensaje D-Bus con sus campos de cabecera ya decodificados.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub kind: u8,
    pub flags: u8,
    pub serial: u32,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub error_name: Option<String>,
    pub reply_serial: Option<u32>,
    pub destination: Option<String>,
    pub sender: Option<String>,
    pub signature: String,
    pub body: Vec<Value>,
}

impl Message {
    pub fn call(dest: &str, path: &str, iface: &str, member: &str, body: Vec<Value>) -> Message {
        Message {
            kind: METHOD_CALL,
            path: Some(path.into()),
            interface: Some(iface.into()),
            member: Some(member.into()),
            destination: Some(dest.into()),
            body,
            ..Default::default()
        }
    }

    /// Respuesta a `call`.
    pub fn reply_to(call: &Message, body: Vec<Value>) -> Message {
        Message {
            kind: METHOD_RETURN,
            flags: NO_REPLY,
            reply_serial: Some(call.serial),
            destination: call.sender.clone(),
            body,
            ..Default::default()
        }
    }

    pub fn error_to(call: &Message, name: &str, text: &str) -> Message {
        Message {
            kind: ERROR,
            flags: NO_REPLY,
            reply_serial: Some(call.serial),
            destination: call.sender.clone(),
            error_name: Some(name.into()),
            body: vec![Value::Str(text.into())],
            ..Default::default()
        }
    }

    pub fn encode(&self, serial: u32) -> Vec<u8> {
        let mut body = Writer::default();
        for v in &self.body {
            body.write(v);
        }
        let sig: String = self.body.iter().map(Value::signature).collect();

        let mut fields = vec![];
        let mut field =
            |code: u8, v: Value| fields.push(Value::Struct(vec![Value::Byte(code), Value::Variant(Box::new(v))]));
        if let Some(p) = &self.path {
            field(1, Value::Path(p.clone()));
        }
        if let Some(s) = &self.interface {
            field(2, Value::Str(s.clone()));
        }
        if let Some(s) = &self.member {
            field(3, Value::Str(s.clone()));
        }
        if let Some(s) = &self.error_name {
            field(4, Value::Str(s.clone()));
        }
        if let Some(r) = self.reply_serial {
            field(5, Value::U32(r));
        }
        if let Some(s) = &self.destination {
            field(6, Value::Str(s.clone()));
        }
        if !sig.is_empty() {
            field(8, Value::Sig(sig));
        }

        let mut h = Writer::default();
        h.buf.extend_from_slice(&[b'l', self.kind, self.flags, 1]);
        h.u32(body.buf.len() as u32);
        h.u32(serial);
        h.write(&Value::Array("(yv)".into(), fields));
        h.align(8);
        h.buf.extend_from_slice(&body.buf);
        h.buf
    }

    /// Lee un mensaje completo. Bloquea hasta que llegue o se cierre el socket.
    pub fn read_from(r: &mut impl Read) -> io::Result<Message> {
        let mut fixed = [0u8; 16];
        r.read_exact(&mut fixed)?;
        let be = match fixed[0] {
            b'l' => false,
            b'B' => true,
            _ => return Err(sig_err("orden de bytes desconocido")),
        };
        let num = |b: &[u8]| {
            let a: [u8; 4] = [b[0], b[1], b[2], b[3]];
            if be { u32::from_be_bytes(a) } else { u32::from_le_bytes(a) }
        };
        let body_len = num(&fixed[4..8]) as usize;
        let serial = num(&fixed[8..12]);
        let fields_len = num(&fixed[12..16]) as usize;
        if body_len > MAX_MSG || fields_len > MAX_MSG {
            return Err(sig_err("mensaje demasiado grande"));
        }
        let header_len = (16 + fields_len + 7) & !7;
        let mut header = vec![0u8; header_len];
        header[..16].copy_from_slice(&fixed);
        r.read_exact(&mut header[16..])?;
        let mut body = vec![0u8; body_len];
        r.read_exact(&mut body)?;

        let mut m = Message { kind: fixed[1], flags: fixed[2], serial, ..Default::default() };
        let mut hr = Reader { buf: &header, pos: 12, be };
        let fields = hr.read("a(yv)", 0)?;
        for f in fields.items().unwrap_or(&[]) {
            let Some([Value::Byte(code), v]) = f.items().map(|x| <&[Value; 2]>::try_from(x).ok()).unwrap_or(None)
            else {
                continue;
            };
            let s = v.as_str().map(str::to_string);
            match code {
                1 => m.path = s,
                2 => m.interface = s,
                3 => m.member = s,
                4 => m.error_name = s,
                5 => m.reply_serial = v.as_u32(),
                6 => m.destination = s,
                7 => m.sender = s,
                8 => m.signature = s.unwrap_or_default(),
                _ => {}
            }
        }
        let mut br = Reader { buf: &body, pos: 0, be };
        for t in split_sig(&m.signature)? {
            m.body.push(br.read(t, 0)?);
        }
        Ok(m)
    }
}

// --- direcciones y conexión ---

/// La dirección del bus de sesión: `$DBUS_SESSION_BUS_ADDRESS` o `$XDG_RUNTIME_DIR/bus`.
pub fn session_address() -> Result<String, String> {
    if let Ok(a) = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        && !a.is_empty()
    {
        return Ok(a);
    }
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(d) => Ok(format!("unix:path={}/bus", d.to_string_lossy())),
        None => Err("no hay bus de sesión: falta DBUS_SESSION_BUS_ADDRESS y XDG_RUNTIME_DIR".into()),
    }
}

fn unescape(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(x) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(x);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn connect_one(entry: &str) -> io::Result<UnixStream> {
    use std::os::unix::ffi::OsStrExt;
    let Some(rest) = entry.strip_prefix("unix:") else {
        return Err(io::Error::new(io::ErrorKind::Unsupported, format!("transporte no soportado: {entry}")));
    };
    for kv in rest.split(',') {
        let Some((k, v)) = kv.split_once('=') else { continue };
        match k {
            "path" => {
                let p = unescape(v);
                return UnixStream::connect(std::ffi::OsStr::from_bytes(&p));
            }
            "abstract" => {
                use std::os::linux::net::SocketAddrExt;
                let addr = std::os::unix::net::SocketAddr::from_abstract_name(unescape(v))?;
                return UnixStream::connect_addr(&addr);
            }
            _ => {}
        }
    }
    Err(io::Error::new(io::ErrorKind::InvalidInput, format!("dirección sin path ni abstract: {entry}")))
}

/// Una conexión autenticada al bus. Se escribe desde cualquier hilo; se lee desde uno solo con
/// el `BufReader` que devuelve [`Conn::connect`].
pub struct Conn {
    stream: Mutex<UnixStream>,
    serial: AtomicU32,
    unique: Mutex<String>,
}

impl Conn {
    /// Se conecta, se autentica y manda `Hello`. Los mensajes que lleguen antes de la respuesta
    /// (señales del bus) quedan en `backlog`.
    pub fn connect(address: &str, backlog: &mut Vec<Message>) -> io::Result<(Conn, BufReader<UnixStream>)> {
        let mut last = io::Error::new(io::ErrorKind::InvalidInput, "dirección vacía");
        let mut stream = None;
        for entry in address.split(';').filter(|e| !e.is_empty()) {
            match connect_one(entry) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => last = e,
            }
        }
        let Some(mut stream) = stream else { return Err(last) };

        // Autenticación EXTERNAL: el uid en hexadecimal de su representación decimal.
        let uid = std::fs::metadata("/proc/self").map(|m| m.uid())?;
        let hex: String = uid.to_string().bytes().map(|b| format!("{b:02x}")).collect();
        stream.write_all(b"\0")?;
        stream.write_all(format!("AUTH EXTERNAL {hex}\r\n").as_bytes())?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if !line.starts_with("OK ") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("el bus rechazó la autenticación: {}", line.trim()),
            ));
        }
        stream.write_all(b"BEGIN\r\n")?;

        let conn = Conn { stream: Mutex::new(stream), serial: AtomicU32::new(1), unique: Mutex::new(String::new()) };
        let hello = conn.call_sync(
            &mut reader,
            Message::call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "Hello", vec![]),
            backlog,
        )?;
        let name = hello.body.first().and_then(Value::as_str).unwrap_or_default().to_string();
        *conn.unique.lock().unwrap_or_else(|e| e.into_inner()) = name;
        Ok((conn, reader))
    }

    pub fn unique_name(&self) -> String {
        self.unique.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Manda un mensaje y devuelve el serial que se le asignó.
    pub fn send(&self, m: &Message) -> io::Result<u32> {
        let serial = self.serial.fetch_add(1, Ordering::Relaxed).max(1);
        let bytes = m.encode(serial);
        self.stream.lock().unwrap_or_else(|e| e.into_inner()).write_all(&bytes)?;
        Ok(serial)
    }

    /// Llamada síncrona: solo antes de arrancar el hilo lector (o desde él).
    pub fn call_sync(&self, reader: &mut impl Read, m: Message, backlog: &mut Vec<Message>) -> io::Result<Message> {
        let serial = self.send(&m)?;
        loop {
            let r = Message::read_from(reader)?;
            if r.reply_serial == Some(serial) && (r.kind == METHOD_RETURN || r.kind == ERROR) {
                if r.kind == ERROR {
                    let text = r.body.first().and_then(Value::as_str).unwrap_or_default();
                    return Err(io::Error::other(format!("{}: {text}", r.error_name.unwrap_or_default())));
                }
                return Ok(r);
            }
            backlog.push(r);
        }
    }

    /// Cierra el socket: el hilo lector ve fin de archivo y termina.
    pub fn shutdown(&self) {
        let _ = self.stream.lock().unwrap_or_else(|e| e.into_inner()).shutdown(std::net::Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firmas() {
        assert_eq!(split_sig("osssa{sv}").unwrap(), vec!["o", "s", "s", "s", "a{sv}"]);
        assert_eq!(split_sig("a(sa(us))(ssa(ss)s)").unwrap(), vec!["a(sa(us))", "(ssa(ss)s)"]);
        assert!(split_sig("a").is_err());
        assert!(split_sig("(").is_err());
        assert!(split_sig("()").is_err());
        assert!(split_sig("{sv").is_err());
        let hondo = "a".repeat(200) + "y";
        assert!(split_sig(&hondo).is_err());
    }

    #[test]
    fn ida_y_vuelta() {
        let opts = Value::dict(vec![
            ("multiple".into(), Value::Bool(true)),
            ("current_folder".into(), Value::bytes(b"/tmp\0")),
            (
                "filters".into(),
                Value::Array(
                    "(sa(us))".into(),
                    vec![Value::Struct(vec![
                        Value::Str("Imágenes".into()),
                        Value::Array(
                            "(us)".into(),
                            vec![Value::Struct(vec![Value::U32(0), Value::Str("*.png".into())])],
                        ),
                    ])],
                ),
            ),
            ("vacío".into(), Value::Array("s".into(), vec![])),
            ("x".into(), Value::I64(-5)),
            ("d".into(), Value::F64(1.5)),
        ]);
        let m = Message {
            kind: METHOD_CALL,
            path: Some("/a/b".into()),
            member: Some("M".into()),
            sender: None,
            body: vec![Value::Path("/r".into()), Value::Byte(7), opts],
            ..Default::default()
        };
        let bytes = m.encode(42);
        let back = Message::read_from(&mut &bytes[..]).unwrap();
        assert_eq!(back.serial, 42);
        assert_eq!(back.signature, "oya{sv}");
        assert_eq!(back.body, m.body);
        assert_eq!(back.path.as_deref(), Some("/a/b"));
    }

    #[test]
    fn big_endian() {
        // Mensaje `B` armado a mano: llamada sin cuerpo con path "/x".
        let mut h = vec![b'B', 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 9];
        // Arreglo de campos: un campo (y=1, v="o" "/x").
        let campo = [1u8, 1, b'o', 0, 0, 0, 0, 2, b'/', b'x', 0];
        h.extend_from_slice(&(campo.len() as u32).to_be_bytes());
        h.extend_from_slice(&campo);
        while h.len() % 8 != 0 {
            h.push(0);
        }
        let m = Message::read_from(&mut &h[..]).unwrap();
        assert_eq!(m.serial, 9);
        assert_eq!(m.path.as_deref(), Some("/x"));
    }

    #[test]
    fn basura_no_entra_en_panico() {
        let m = Message::call("a.b", "/p", "a.b", "M", vec![Value::Str("hola".into()), Value::bytes(&[1, 2, 3])]);
        let bytes = m.encode(1);
        for corte in 0..bytes.len() {
            let _ = Message::read_from(&mut &bytes[..corte]);
        }
        let mut malo = bytes.clone();
        for i in 0..malo.len() {
            malo[i] ^= 0xff;
            let _ = Message::read_from(&mut &malo[..]);
            malo[i] ^= 0xff;
        }
    }

    #[test]
    fn escapes_de_direccion() {
        assert_eq!(unescape("/tmp/a%20b"), b"/tmp/a b");
        assert_eq!(unescape("%zz%"), b"%zz%");
    }
}
