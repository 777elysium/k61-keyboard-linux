//! A tiny D-Bus client (std only), just enough for the tray icon.
//!
//! Supports the session bus over a Unix socket, EXTERNAL auth, little-endian messages, and the
//! basic types y b i u x s o g v a ( ) { }. No file descriptors.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Byte(u8),
    Bool(bool),
    I32(i32),
    U32(u32),
    I64(i64),
    Str(String),
    Obj(String),
    Sig(String),
    Var(Box<Val>),
    /// Element signature (needed when empty) and elements.
    Arr(String, Vec<Val>),
    Struct(Vec<Val>),
    Entry(Box<Val>, Box<Val>),
}

pub fn s(v: &str) -> Val {
    Val::Str(v.into())
}
pub fn var(v: Val) -> Val {
    Val::Var(Box::new(v))
}
/// a{sv} from (key, value) pairs.
pub fn dict(items: Vec<(&str, Val)>) -> Val {
    Val::Arr("{sv}".into(), items.into_iter().map(|(k, v)| Val::Entry(Box::new(s(k)), Box::new(var(v)))).collect())
}

impl Val {
    pub fn sig(&self) -> String {
        match self {
            Val::Byte(_) => "y".into(),
            Val::Bool(_) => "b".into(),
            Val::I32(_) => "i".into(),
            Val::U32(_) => "u".into(),
            Val::I64(_) => "x".into(),
            Val::Str(_) => "s".into(),
            Val::Obj(_) => "o".into(),
            Val::Sig(_) => "g".into(),
            Val::Var(_) => "v".into(),
            Val::Arr(e, _) => format!("a{}", e),
            Val::Struct(v) => format!("({})", v.iter().map(|x| x.sig()).collect::<String>()),
            Val::Entry(k, v) => format!("{{{}{}}}", k.sig(), v.sig()),
        }
    }
    pub fn str(&self) -> Option<&str> {
        match self {
            Val::Str(s) | Val::Obj(s) | Val::Sig(s) => Some(s),
            Val::Var(v) => v.str(),
            _ => None,
        }
    }
    pub fn int(&self) -> Option<i64> {
        match self {
            Val::Byte(b) => Some(*b as i64),
            Val::I32(i) => Some(*i as i64),
            Val::U32(u) => Some(*u as i64),
            Val::I64(i) => Some(*i),
            Val::Var(v) => v.int(),
            _ => None,
        }
    }
}

fn align_of(c: u8) -> usize {
    match c {
        b'y' | b'g' | b'v' => 1,
        b'n' | b'q' => 2,
        b'x' | b't' | b'd' | b'(' | b'{' => 8,
        _ => 4,
    }
}

fn pad(buf: &mut Vec<u8>, a: usize) {
    while buf.len() % a != 0 {
        buf.push(0);
    }
}

fn put(buf: &mut Vec<u8>, v: &Val) {
    pad(buf, align_of(v.sig().as_bytes()[0]));
    match v {
        Val::Byte(b) => buf.push(*b),
        Val::Bool(b) => buf.extend_from_slice(&(*b as u32).to_le_bytes()),
        Val::I32(i) => buf.extend_from_slice(&i.to_le_bytes()),
        Val::U32(u) => buf.extend_from_slice(&u.to_le_bytes()),
        Val::I64(i) => buf.extend_from_slice(&i.to_le_bytes()),
        Val::Str(t) | Val::Obj(t) => {
            buf.extend_from_slice(&(t.len() as u32).to_le_bytes());
            buf.extend_from_slice(t.as_bytes());
            buf.push(0);
        }
        Val::Sig(t) => {
            buf.push(t.len() as u8);
            buf.extend_from_slice(t.as_bytes());
            buf.push(0);
        }
        Val::Var(inner) => {
            put(buf, &Val::Sig(inner.sig()));
            put(buf, inner);
        }
        Val::Arr(e, items) => {
            let at = buf.len();
            buf.extend_from_slice(&[0; 4]);
            pad(buf, align_of(e.as_bytes()[0]));
            let start = buf.len();
            for it in items {
                put(buf, it);
            }
            let len = (buf.len() - start) as u32;
            buf[at..at + 4].copy_from_slice(&len.to_le_bytes());
        }
        Val::Struct(items) => items.iter().for_each(|it| put(buf, it)),
        Val::Entry(k, v) => {
            put(buf, k);
            put(buf, v);
        }
    }
}

/// Length of the first complete type in a signature.
fn one_type(sig: &[u8]) -> Option<usize> {
    match *sig.first()? {
        b'a' => Some(1 + one_type(&sig[1..])?),
        open @ (b'(' | b'{') => {
            let close = if open == b'(' { b')' } else { b'}' };
            let mut i = 1;
            while *sig.get(i)? != close {
                i += one_type(&sig[i..])?;
            }
            Some(i + 1)
        }
        _ => Some(1),
    }
}

fn split_sig(sig: &str) -> Option<Vec<String>> {
    let b = sig.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let n = one_type(&b[i..])?;
        out.push(sig[i..i + n].to_string());
        i += n;
    }
    Some(out)
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn align(&mut self, a: usize) {
        self.pos = self.pos.div_ceil(a) * a;
    }
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let r = self.buf.get(self.pos..self.pos + n)?;
        self.pos += n;
        Some(r)
    }
    fn u32(&mut self) -> Option<u32> {
        self.align(4);
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn val(&mut self, sig: &str, depth: u32) -> Option<Val> {
        if depth > 32 {
            return None;
        }
        let b = sig.as_bytes();
        self.align(align_of(b[0]));
        Some(match b[0] {
            b'y' => Val::Byte(self.take(1)?[0]),
            b'b' => Val::Bool(self.u32()? != 0),
            b'i' => Val::I32(self.u32()? as i32),
            b'u' => Val::U32(self.u32()?),
            b'n' => Val::I32(i16::from_le_bytes(self.take(2)?.try_into().ok()?) as i32),
            b'q' => Val::U32(u16::from_le_bytes(self.take(2)?.try_into().ok()?) as u32),
            b'x' | b't' => Val::I64(i64::from_le_bytes(self.take(8)?.try_into().ok()?)),
            b'd' => {
                self.take(8)?;
                Val::I64(0) // doubles aren't used here
            }
            b'h' => Val::U32(self.u32()?),
            b's' | b'o' => {
                let n = self.u32()? as usize;
                let t = String::from_utf8_lossy(self.take(n)?).into_owned();
                self.take(1)?;
                if b[0] == b's' { Val::Str(t) } else { Val::Obj(t) }
            }
            b'g' => {
                let n = self.take(1)?[0] as usize;
                let t = String::from_utf8_lossy(self.take(n)?).into_owned();
                self.take(1)?;
                Val::Sig(t)
            }
            b'v' => {
                let Val::Sig(inner) = self.val("g", depth + 1)? else { return None };
                if split_sig(&inner)?.len() != 1 {
                    return None;
                }
                Val::Var(Box::new(self.val(&inner, depth + 1)?))
            }
            b'a' => {
                let n = self.u32()? as usize;
                let elem = &sig[1..];
                self.align(align_of(elem.as_bytes()[0]));
                let end = self.pos + n;
                if end > self.buf.len() {
                    return None;
                }
                let mut items = Vec::new();
                while self.pos < end {
                    items.push(self.val(elem, depth + 1)?);
                }
                Val::Arr(elem.to_string(), items)
            }
            b'(' => {
                let mut items = Vec::new();
                for t in split_sig(&sig[1..sig.len() - 1])? {
                    items.push(self.val(&t, depth + 1)?);
                }
                Val::Struct(items)
            }
            b'{' => {
                let parts = split_sig(&sig[1..sig.len() - 1])?;
                let k = self.val(parts.first()?, depth + 1)?;
                let v = self.val(parts.get(1)?, depth + 1)?;
                Val::Entry(Box::new(k), Box::new(v))
            }
            _ => return None,
        })
    }
}

pub const CALL: u8 = 1;
pub const RETURN: u8 = 2;
pub const ERROR: u8 = 3;
pub const SIGNAL: u8 = 4;

#[derive(Clone, Debug, Default)]
pub struct Msg {
    pub kind: u8,
    pub serial: u32,
    pub path: String,
    pub interface: String,
    pub member: String,
    pub error: String,
    pub reply_to: u32,
    pub dest: String,
    pub sender: String,
    pub body: Vec<Val>,
    pub no_reply: bool,
}

impl Msg {
    pub fn arg_str(&self, i: usize) -> &str {
        self.body.get(i).and_then(|v| v.str()).unwrap_or("")
    }
    pub fn arg_int(&self, i: usize) -> i64 {
        self.body.get(i).and_then(|v| v.int()).unwrap_or(0)
    }
}

pub fn encode(m: &Msg, serial: u32) -> Vec<u8> {
    let mut body = Vec::new();
    for v in &m.body {
        put(&mut body, v);
    }
    let sig: String = m.body.iter().map(|v| v.sig()).collect();
    let mut fields = Vec::new();
    let mut field = |code: u8, v: Val| fields.push(Val::Struct(vec![Val::Byte(code), var(v)]));
    if !m.path.is_empty() {
        field(1, Val::Obj(m.path.clone()));
    }
    if !m.interface.is_empty() {
        field(2, s(&m.interface));
    }
    if !m.member.is_empty() {
        field(3, s(&m.member));
    }
    if !m.error.is_empty() {
        field(4, s(&m.error));
    }
    if m.reply_to != 0 {
        field(5, Val::U32(m.reply_to));
    }
    if !m.dest.is_empty() {
        field(6, s(&m.dest));
    }
    if !sig.is_empty() {
        field(8, Val::Sig(sig));
    }
    let mut out = vec![b'l', m.kind, if m.no_reply { 1 } else { 0 }, 1];
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    put(&mut out, &Val::Arr("(yv)".into(), fields));
    pad(&mut out, 8);
    out.extend_from_slice(&body);
    out
}

/// Decode one message from the front of `buf`. Ok(None) = need more bytes.
pub fn decode(buf: &[u8]) -> Result<Option<(Msg, usize)>, String> {
    if buf.len() < 16 {
        return Ok(None);
    }
    if buf[0] != b'l' {
        return Err("big-endian D-Bus messages are not supported".into());
    }
    let body_len = u32::from_le_bytes(buf[4..8].try_into().unwrap()) as usize;
    let fields_len = u32::from_le_bytes(buf[12..16].try_into().unwrap()) as usize;
    let header_end = (16 + fields_len).div_ceil(8) * 8;
    let total = header_end + body_len;
    if total > 128 * 1024 * 1024 {
        return Err("message too large".into());
    }
    if buf.len() < total {
        return Ok(None);
    }
    let mut m = Msg {
        kind: buf[1],
        no_reply: buf[2] & 1 != 0,
        serial: u32::from_le_bytes(buf[8..12].try_into().unwrap()),
        ..Default::default()
    };
    let mut r = Reader { buf: &buf[..header_end], pos: 12 };
    let Some(Val::Arr(_, fields)) = r.val("a(yv)", 0) else { return Err("bad header".into()) };
    let mut sig = String::new();
    for f in fields {
        let Val::Struct(f) = f else { continue };
        let (Some(code), Some(v)) = (f.first().and_then(|c| c.int()), f.get(1)) else { continue };
        let text = v.str().unwrap_or("").to_string();
        match code {
            1 => m.path = text,
            2 => m.interface = text,
            3 => m.member = text,
            4 => m.error = text,
            5 => m.reply_to = v.int().unwrap_or(0) as u32,
            6 => m.dest = text,
            7 => m.sender = text,
            8 => sig = text,
            _ => {}
        }
    }
    let mut r = Reader { buf: &buf[header_end..total], pos: 0 };
    for t in split_sig(&sig).ok_or("bad signature")? {
        m.body.push(r.val(&t, 0).ok_or("bad body")?);
    }
    Ok(Some((m, total)))
}

pub struct Conn {
    stream: UnixStream,
    buf: Vec<u8>,
    serial: u32,
    pub unique_name: String,
    /// Messages that arrived while waiting for a reply.
    pending: Vec<Msg>,
}

extern "C" {
    fn getuid() -> u32;
}

fn connect_address(addr: &str) -> Option<UnixStream> {
    for part in addr.split(';') {
        let Some(rest) = part.strip_prefix("unix:") else { continue };
        for kv in rest.split(',') {
            if let Some(p) = kv.strip_prefix("path=") {
                if let Ok(s) = UnixStream::connect(unescape(p)) {
                    return Some(s);
                }
            } else if let Some(name) = kv.strip_prefix("abstract=") {
                #[cfg(target_os = "linux")]
                {
                    use std::os::linux::net::SocketAddrExt;
                    if let Ok(a) = std::os::unix::net::SocketAddr::from_abstract_name(unescape(name).as_bytes()) {
                        if let Ok(s) = UnixStream::connect_addr(&a) {
                            return Some(s);
                        }
                    }
                }
            }
        }
    }
    None
}

fn unescape(t: &str) -> String {
    let b = t.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&t[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Conn {
    pub fn session() -> Result<Conn, String> {
        let addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().unwrap_or_else(|| {
            let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| format!("/run/user/{}", unsafe { getuid() }));
            format!("unix:path={}/bus", dir)
        });
        let mut stream = connect_address(&addr).ok_or("can't reach the session bus")?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).map_err(|e| e.to_string())?;
        let uid: String = unsafe { getuid() }.to_string().bytes().map(|b| format!("{:02x}", b)).collect();
        stream.write_all(format!("\0AUTH EXTERNAL {}\r\n", uid).as_bytes()).map_err(|e| e.to_string())?;
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        while !line.ends_with(b"\r\n") && line.len() < 512 {
            stream.read_exact(&mut byte).map_err(|e| e.to_string())?;
            line.push(byte[0]);
        }
        if !line.starts_with(b"OK ") {
            return Err(format!("D-Bus auth failed: {}", String::from_utf8_lossy(&line).trim()));
        }
        stream.write_all(b"BEGIN\r\n").map_err(|e| e.to_string())?;
        let mut c = Conn { stream, buf: Vec::new(), serial: 0, unique_name: String::new(), pending: Vec::new() };
        let r = c.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "Hello", vec![])?;
        c.unique_name = r.arg_str(0).to_string();
        Ok(c)
    }

    pub fn send(&mut self, m: &Msg) -> Result<u32, String> {
        self.serial += 1;
        self.stream.write_all(&encode(m, self.serial)).map_err(|e| e.to_string())?;
        Ok(self.serial)
    }

    /// Next incoming message, waiting at most `wait`.
    pub fn next(&mut self, wait: Duration) -> Result<Option<Msg>, String> {
        if !self.pending.is_empty() {
            return Ok(Some(self.pending.remove(0)));
        }
        let deadline = std::time::Instant::now() + wait;
        loop {
            if let Some((m, n)) = decode(&self.buf)? {
                self.buf.drain(..n);
                return Ok(Some(m));
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            self.stream.set_read_timeout(Some(left.max(Duration::from_millis(1)))).map_err(|e| e.to_string())?;
            let mut chunk = [0u8; 8192];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err("session bus closed".into()),
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return Ok(None),
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    pub fn call(&mut self, dest: &str, path: &str, iface: &str, member: &str, body: Vec<Val>) -> Result<Msg, String> {
        let serial = self.send(&Msg {
            kind: CALL, dest: dest.into(), path: path.into(), interface: iface.into(), member: member.into(), body,
            ..Default::default()
        })?;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut other = Vec::new();
        let result = loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break Err(format!("{} timed out", member));
            }
            match self.next(left)? {
                Some(m) if (m.kind == RETURN || m.kind == ERROR) && m.reply_to == serial => {
                    break if m.kind == RETURN { Ok(m) } else { Err(format!("{}: {}", m.error, m.arg_str(0))) };
                }
                Some(m) => other.push(m),
                None => {}
            }
        };
        self.pending.extend(other);
        result
    }

    pub fn reply(&mut self, to: &Msg, body: Vec<Val>) -> Result<(), String> {
        if to.no_reply {
            return Ok(());
        }
        self.send(&Msg { kind: RETURN, dest: to.sender.clone(), reply_to: to.serial, body, ..Default::default() }).map(|_| ())
    }

    pub fn error(&mut self, to: &Msg, name: &str, text: &str) -> Result<(), String> {
        if to.no_reply {
            return Ok(());
        }
        self.send(&Msg { kind: ERROR, dest: to.sender.clone(), reply_to: to.serial, error: name.into(),
                         body: vec![s(text)], ..Default::default() }).map(|_| ())
    }

    pub fn signal(&mut self, path: &str, iface: &str, member: &str, body: Vec<Val>) -> Result<(), String> {
        self.send(&Msg { kind: SIGNAL, path: path.into(), interface: iface.into(), member: member.into(), body,
                         ..Default::default() }).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let body = vec![
            Val::I32(-3),
            dict(vec![("label", s("Open")), ("enabled", Val::Bool(false))]),
            Val::Struct(vec![Val::I32(1), Val::Arr("v".into(), vec![var(Val::Struct(vec![Val::I32(2)]))])]),
            Val::Arr("(iiay)".into(), vec![Val::Struct(vec![Val::I32(2), Val::I32(1), Val::Arr("y".into(), vec![Val::Byte(7), Val::Byte(9)])])]),
        ];
        let m = Msg { kind: CALL, path: "/a".into(), interface: "x.y".into(), member: "M".into(), body: body.clone(), ..Default::default() };
        let bytes = encode(&m, 9);
        let (d, n) = decode(&bytes).unwrap().unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(d.body, body);
        assert_eq!((d.serial, d.member.as_str(), d.path.as_str()), (9, "M", "/a"));
        assert!(decode(&bytes[..bytes.len() - 1]).unwrap().is_none());
    }
}
