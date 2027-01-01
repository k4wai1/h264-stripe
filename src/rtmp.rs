use crate::flv::{
    flv_timestamp_u32, video_dts_ms, FlvTagSink, FLV_MAX_TAG_DATA, FLV_TAG_AUDIO,
    FLV_TAG_SCRIPT, FLV_TAG_VIDEO,
};
use crate::Result;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const RTMP_DEFAULT_CHUNK_SIZE: u32 = 128;
pub const RTMP_CLIENT_CHUNK_SIZE: u32 = 4096;
pub const RTMP_CSID_CONTROL: u32 = 2;
pub const RTMP_CSID_COMMAND: u32 = 3;
pub const RTMP_CSID_AUDIO: u32 = 4;
pub const RTMP_CSID_VIDEO: u32 = 5;
pub const RTMP_DEFAULT_PORT: u16 = 1935;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtmpUrl {
    pub host: String,
    pub port: u16,
    pub app: String,
    pub stream_key: String,
    pub tc_url: String,
}

pub fn is_rtmp_url(s: &str) -> bool {
    s.starts_with("rtmp://") || s.starts_with("rtmps://")
}

fn format_host_for_url(host: &str) -> String {
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

fn parse_port(s: &str) -> Result<u16> {
    if s.is_empty() || !s.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("URL RTMP inválida: puerto '{s}'"));
    }
    let p: u32 = s
        .parse()
        .map_err(|_| format!("URL RTMP inválida: puerto '{s}'"))?;
    if p == 0 || p > 65535 {
        return Err(format!("URL RTMP inválida: puerto {p} fuera de rango"));
    }
    Ok(p as u16)
}

fn parse_authority(authority: &str) -> Result<(String, u16)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest
            .find(']')
            .ok_or("URL RTMP inválida: IPv6 sin ']'")?;
        let host = &rest[..end];
        if host.is_empty() {
            return Err("URL RTMP inválida: host IPv6 vacío".into());
        }
        let after = &rest[end + 1..];
        let port = if after.is_empty() {
            RTMP_DEFAULT_PORT
        } else if let Some(p) = after.strip_prefix(':') {
            parse_port(p)?
        } else {
            return Err("URL RTMP inválida: caracteres tras IPv6".into());
        };
        return Ok((host.to_string(), port));
    }
    if authority.matches(':').count() > 1 {
        return Err("URL RTMP inválida: IPv6 debe ir entre corchetes".into());
    }
    if let Some((host, port_str)) = authority.split_once(':') {
        if host.is_empty() {
            return Err("URL RTMP inválida: host vacío".into());
        }
        let port = parse_port(port_str)?;
        Ok((host.to_string(), port))
    } else {
        Ok((authority.to_string(), RTMP_DEFAULT_PORT))
    }
}

/// Parseo estricto de `rtmp://host[:port]/app/stream_key`.
/// Si la ruta tiene varios segmentos, el último es `stream_key` y los anteriores
/// forman `app` (rutas de aplicación documentadas, p. ej. `app/ruta/stream`).
pub fn parse_rtmp_url(url: &str) -> Result<RtmpUrl> {
    if url.starts_with("rtmps://") {
        return Err("rtmps:// no soportado: este cliente RTMP Rust no implementa TLS (cero dependencias)".into());
    }
    let rest = url.strip_prefix("rtmp://").ok_or_else(|| {
        format!("URL RTMP inválida '{url}': se requiere esquema rtmp://")
    })?;
    if rest.is_empty() {
        return Err("URL RTMP inválida: falta host".into());
    }
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx + 1..]),
        None => return Err("URL RTMP inválida: falta /app/stream_key".into()),
    };
    if authority.is_empty() {
        return Err("URL RTMP inválida: host vacío".into());
    }
    if authority.contains('@') {
        return Err("URL RTMP inválida: credenciales/userinfo no soportados".into());
    }
    if authority.contains('?') || authority.contains('#') {
        return Err("URL RTMP inválida: query/fragment en host no soportados".into());
    }
    if authority.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("URL RTMP inválida: host con espacios o caracteres de control".into());
    }
    let (host, port) = parse_authority(authority)?;
    if host.is_empty() {
        return Err("URL RTMP inválida: host vacío".into());
    }
    if path.is_empty() {
        return Err("URL RTMP inválida: falta app/stream_key".into());
    }
    if path.contains('?') || path.contains('#') {
        return Err("URL RTMP inválida: query/fragment no soportados".into());
    }
    if path.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("URL RTMP inválida: ruta con espacios o caracteres de control".into());
    }
    let segments: Vec<&str> = path.split('/').collect();
    if segments.len() < 2 || segments.iter().any(|s| s.is_empty()) {
        return Err("URL RTMP inválida: se requiere /app/stream_key con segmentos no vacíos".into());
    }
    let stream_key = segments[segments.len() - 1].to_string();
    let app = segments[..segments.len() - 1].join("/");
    let host_for_url = format_host_for_url(&host);
    let tc_url = format!("rtmp://{host_for_url}:{port}/{app}");
    Ok(RtmpUrl {
        host,
        port,
        app,
        stream_key,
        tc_url,
    })
}

// ---------------------------------------------------------------------------
// AMF0
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Amf0Value {
    Number(f64),
    Boolean(bool),
    String(String),
    Object(Vec<(String, Amf0Value)>),
    Null,
    Undefined,
    EcmaArray(Vec<(String, Amf0Value)>),
    StrictArray(Vec<Amf0Value>),
    LongString(String),
}

impl Amf0Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Amf0Value::String(s) | Amf0Value::LongString(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            Amf0Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Amf0Value::Boolean(b) => Some(*b),
            _ => None,
        }
    }

    pub fn object_get(&self, key: &str) -> Option<&Amf0Value> {
        match self {
            Amf0Value::Object(props) | Amf0Value::EcmaArray(props) => {
                props.iter().find(|(k, _)| k == key).map(|(_, v)| v)
            }
            _ => None,
        }
    }

    pub fn object_get_str(&self, key: &str) -> Option<&str> {
        self.object_get(key).and_then(|v| v.as_str())
    }
}

fn amf0_write_string_body(s: &str, out: &mut Vec<u8>) -> Result<()> {
    if s.len() > u16::MAX as usize {
        return Err("AMF0: string demasiado largo para cuerpo u16".into());
    }
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn amf0_write_properties(props: &[(String, Amf0Value)], out: &mut Vec<u8>) -> Result<()> {
    for (key, value) in props {
        amf0_write_string_body(key, out)?;
        amf0_encode_into(value, out)?;
    }
    out.extend_from_slice(&[0x00, 0x00, 0x09]);
    Ok(())
}

fn amf0_encode_into(value: &Amf0Value, out: &mut Vec<u8>) -> Result<()> {
    match value {
        Amf0Value::Number(n) => {
            out.push(0x00);
            out.extend_from_slice(&n.to_be_bytes());
        }
        Amf0Value::Boolean(b) => {
            out.push(0x01);
            out.push(if *b { 1 } else { 0 });
        }
        Amf0Value::String(s) => {
            if s.len() > u16::MAX as usize {
                out.push(0x0C);
                out.extend_from_slice(&(s.len() as u32).to_be_bytes());
                out.extend_from_slice(s.as_bytes());
            } else {
                out.push(0x02);
                amf0_write_string_body(s, out)?;
            }
        }
        Amf0Value::LongString(s) => {
            out.push(0x0C);
            out.extend_from_slice(&(s.len() as u32).to_be_bytes());
            out.extend_from_slice(s.as_bytes());
        }
        Amf0Value::Object(props) => {
            out.push(0x03);
            amf0_write_properties(props, out)?;
        }
        Amf0Value::Null => out.push(0x05),
        Amf0Value::Undefined => out.push(0x06),
        Amf0Value::EcmaArray(props) => {
            out.push(0x08);
            out.extend_from_slice(&(props.len() as u32).to_be_bytes());
            amf0_write_properties(props, out)?;
        }
        Amf0Value::StrictArray(items) => {
            out.push(0x0A);
            out.extend_from_slice(&(items.len() as u32).to_be_bytes());
            for item in items {
                amf0_encode_into(item, out)?;
            }
        }
    }
    Ok(())
}

pub fn amf0_encode(value: &Amf0Value) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    amf0_encode_into(value, &mut out)?;
    Ok(out)
}

pub fn amf0_encode_all(values: &[Amf0Value]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for v in values {
        amf0_encode_into(v, &mut out)?;
    }
    Ok(out)
}

fn read_slice<'a>(data: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8]> {
    let end = pos
        .checked_add(n)
        .ok_or("AMF0: desbordamiento de longitud")?;
    if end > data.len() {
        return Err("AMF0: datos truncados".into());
    }
    let s = &data[*pos..end];
    *pos = end;
    Ok(s)
}

fn read_u16_be(data: &[u8], pos: &mut usize) -> Result<u16> {
    let b = read_slice(data, pos, 2)?;
    Ok(u16::from_be_bytes([b[0], b[1]]))
}

fn read_u32_be(data: &[u8], pos: &mut usize) -> Result<u32> {
    let b = read_slice(data, pos, 4)?;
    Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn decode_utf8(bytes: &[u8], what: &str) -> Result<String> {
    String::from_utf8(bytes.to_vec()).map_err(|_| format!("AMF0: {what} UTF-8 inválido"))
}

fn amf0_decode_string_body(data: &[u8], pos: &mut usize) -> Result<String> {
    let len = read_u16_be(data, pos)? as usize;
    let bytes = read_slice(data, pos, len)?;
    decode_utf8(bytes, "string")
}

fn amf0_decode_long_string_body(data: &[u8], pos: &mut usize) -> Result<String> {
    let len = read_u32_be(data, pos)? as usize;
    let bytes = read_slice(data, pos, len)?;
    decode_utf8(bytes, "long string")
}

fn amf0_decode_properties(data: &[u8], pos: &mut usize) -> Result<Vec<(String, Amf0Value)>> {
    let mut props = Vec::new();
    loop {
        let key_len = read_u16_be(data, pos)? as usize;
        if key_len == 0 {
            let marker = *data
                .get(*pos)
                .ok_or("AMF0: fin inesperado en propiedades")?;
            if marker == 0x09 {
                *pos += 1;
                break;
            }
        }
        let key_bytes = read_slice(data, pos, key_len)?;
        let key = decode_utf8(key_bytes, "clave")?;
        let value = amf0_decode_one(data, pos)?;
        props.push((key, value));
    }
    Ok(props)
}

pub fn amf0_decode_one(data: &[u8], pos: &mut usize) -> Result<Amf0Value> {
    let marker = *data.get(*pos).ok_or("AMF0: fin inesperado")?;
    *pos += 1;
    match marker {
        0x00 => {
            let b = read_slice(data, pos, 8)?;
            let n = f64::from_be_bytes([
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
            ]);
            Ok(Amf0Value::Number(n))
        }
        0x01 => {
            let b = read_slice(data, pos, 1)?;
            Ok(Amf0Value::Boolean(b[0] != 0))
        }
        0x02 => Ok(Amf0Value::String(amf0_decode_string_body(data, pos)?)),
        0x03 => Ok(Amf0Value::Object(amf0_decode_properties(data, pos)?)),
        0x05 => Ok(Amf0Value::Null),
        0x06 => Ok(Amf0Value::Undefined),
        0x08 => {
            let _count = read_u32_be(data, pos)?;
            Ok(Amf0Value::EcmaArray(amf0_decode_properties(data, pos)?))
        }
        0x0A => {
            let count = read_u32_be(data, pos)? as usize;
            if count > data.len() {
                return Err(format!("AMF0: strict array con count excesivo {count}"));
            }
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(amf0_decode_one(data, pos)?);
            }
            Ok(Amf0Value::StrictArray(items))
        }
        0x0C => Ok(Amf0Value::LongString(amf0_decode_long_string_body(
            data, pos,
        )?)),
        other => Err(format!("AMF0: tipo 0x{other:02x} no soportado")),
    }
}

pub fn amf0_decode_all(data: &[u8]) -> Result<Vec<Amf0Value>> {
    let mut pos = 0usize;
    let mut values = Vec::new();
    while pos < data.len() {
        values.push(amf0_decode_one(data, &mut pos)?);
    }
    Ok(values)
}

// ---------------------------------------------------------------------------
// Chunks RTMP
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtmpMessage {
    pub message_type_id: u8,
    pub message_stream_id: u32,
    pub timestamp: u32,
    pub payload: Vec<u8>,
}

fn push_u24_be(out: &mut Vec<u8>, value: u32) {
    out.push(((value >> 16) & 0xFF) as u8);
    out.push(((value >> 8) & 0xFF) as u8);
    out.push((value & 0xFF) as u8);
}

fn read_u24_be(data: &[u8]) -> u32 {
    ((data[0] as u32) << 16) | ((data[1] as u32) << 8) | data[2] as u32
}

pub fn encode_rtmp_message_chunks(
    csid: u32,
    msg: &RtmpMessage,
    chunk_size: u32,
) -> Result<Vec<u8>> {
    if !(2..=63).contains(&csid) {
        return Err(format!("RTMP: csid {csid} fuera de rango soportado 2..63"));
    }
    if chunk_size == 0 {
        return Err("RTMP: chunk_size=0 inválido".into());
    }
    if msg.payload.len() > 0x00FF_FFFF {
        return Err(format!(
            "RTMP: mensaje demasiado grande ({} bytes)",
            msg.payload.len()
        ));
    }
    let extended = msg.timestamp >= 0x00FF_FFFF;
    let ts_field = if extended { 0x00FF_FFFF } else { msg.timestamp };
    let mut out = Vec::with_capacity(msg.payload.len() + 32);
    out.push(csid as u8); // fmt=0
    push_u24_be(&mut out, ts_field);
    push_u24_be(&mut out, msg.payload.len() as u32);
    out.push(msg.message_type_id);
    out.extend_from_slice(&msg.message_stream_id.to_le_bytes());
    if extended {
        out.extend_from_slice(&msg.timestamp.to_be_bytes());
    }
    let first_len = std::cmp::min(chunk_size as usize, msg.payload.len());
    out.extend_from_slice(&msg.payload[..first_len]);
    let mut offset = first_len;
    while offset < msg.payload.len() {
        out.push(0xC0 | csid as u8); // fmt=3
        if extended {
            out.extend_from_slice(&msg.timestamp.to_be_bytes());
        }
        let n = std::cmp::min(chunk_size as usize, msg.payload.len() - offset);
        out.extend_from_slice(&msg.payload[offset..offset + n]);
        offset += n;
    }
    Ok(out)
}

#[derive(Default, Clone)]
struct IncomingChunkState {
    initialized: bool,
    timestamp: u32,
    timestamp_delta: u32,
    message_length: u32,
    message_type_id: u8,
    message_stream_id: u32,
    extended_timestamp: bool,
    last_fmt: u8,
    buffer: Vec<u8>,
}

impl IncomingChunkState {
    fn header_snapshot(&self) -> Self {
        Self {
            initialized: self.initialized,
            timestamp: self.timestamp,
            timestamp_delta: self.timestamp_delta,
            message_length: self.message_length,
            message_type_id: self.message_type_id,
            message_stream_id: self.message_stream_id,
            extended_timestamp: self.extended_timestamp,
            last_fmt: self.last_fmt,
            // Nunca se comparten buffers parciales entre readers.
            buffer: Vec::new(),
        }
    }
}

pub struct RtmpChunkReader {
    chunk_size: u32,
    streams: HashMap<u32, IncomingChunkState>,
    bytes_read: u64,
}

impl RtmpChunkReader {
    pub fn new() -> Self {
        Self {
            chunk_size: RTMP_DEFAULT_CHUNK_SIZE,
            streams: HashMap::new(),
            bytes_read: 0,
        }
    }

    pub fn chunk_size(&self) -> u32 {
        self.chunk_size
    }

    pub fn bytes_read(&self) -> u64 {
        self.bytes_read
    }

    pub fn set_chunk_size(&mut self, size: u32) -> Result<()> {
        let s = size & 0x7FFF_FFFF;
        if s == 0 {
            return Err("RTMP: Set Chunk Size 0 inválido".into());
        }
        self.chunk_size = s;
        Ok(())
    }

    pub fn abort(&mut self, csid: u32) {
        if let Some(st) = self.streams.get_mut(&csid) {
            st.buffer.clear();
        }
    }

    /// Snapshot para el hilo lector de control al iniciar la publicación:
    /// conserva chunk_size y el estado de cabecera por CSID aprendido en la fase
    /// de comandos (timestamp/delta/longitud/tipo/stream_id/extended/last_fmt)
    /// para que mensajes fmt1/2/3 posteriores en el mismo CSID hereden el header
    /// correctamente. Los buffers parciales no se comparten y bytes_read empieza
    /// en 0 para contabilizar la ventana de Acknowledgement de la publicación.
    fn snapshot_for_control(&self) -> Self {
        let mut streams = HashMap::with_capacity(self.streams.len());
        for (csid, st) in &self.streams {
            streams.insert(*csid, st.header_snapshot());
        }
        Self {
            chunk_size: self.chunk_size,
            streams,
            bytes_read: 0,
        }
    }

    fn read_exact_counted<R: Read>(
        reader: &mut R,
        buf: &mut [u8],
        bytes_read: &mut u64,
    ) -> Result<()> {
        let mut off = 0usize;
        while off < buf.len() {
            match reader.read(&mut buf[off..]) {
                Ok(0) => return Err("RTMP: EOF inesperado leyendo stream".into()),
                Ok(n) => {
                    off += n;
                    *bytes_read = bytes_read.saturating_add(n as u64);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("RTMP read: {e}")),
            }
        }
        Ok(())
    }

    pub fn read_message<R: Read>(&mut self, reader: &mut R) -> Result<RtmpMessage> {
        loop {
            let mut b = [0u8; 1];
            Self::read_exact_counted(reader, &mut b, &mut self.bytes_read)?;
            let fmt = b[0] >> 6;
            let mut csid = (b[0] & 0x3F) as u32;
            if csid == 0 {
                let mut x = [0u8; 1];
                Self::read_exact_counted(reader, &mut x, &mut self.bytes_read)?;
                csid = 64 + x[0] as u32;
            } else if csid == 1 {
                let mut x = [0u8; 2];
                Self::read_exact_counted(reader, &mut x, &mut self.bytes_read)?;
                csid = 64 + x[0] as u32 + (x[1] as u32) * 256;
            }
            let state = self.streams.entry(csid).or_default();
            if fmt != 3 && !state.buffer.is_empty() {
                return Err(format!(
                    "RTMP: nuevo mensaje en csid {csid} antes de completar el anterior"
                ));
            }
            match fmt {
                0 => {
                    let mut h = [0u8; 11];
                    Self::read_exact_counted(reader, &mut h, &mut self.bytes_read)?;
                    let ts3 = read_u24_be(&h[0..3]);
                    let len = read_u24_be(&h[3..6]);
                    let type_id = h[6];
                    let stream_id =
                        u32::from_le_bytes([h[7], h[8], h[9], h[10]]);
                    let (timestamp, extended) = if ts3 == 0x00FF_FFFF {
                        let mut e = [0u8; 4];
                        Self::read_exact_counted(reader, &mut e, &mut self.bytes_read)?;
                        (u32::from_be_bytes(e), true)
                    } else {
                        (ts3, false)
                    };
                    state.initialized = true;
                    state.timestamp = timestamp;
                    state.timestamp_delta = 0;
                    state.message_length = len;
                    state.message_type_id = type_id;
                    state.message_stream_id = stream_id;
                    state.extended_timestamp = extended;
                    state.last_fmt = 0;
                    state.buffer.clear();
                }
                1 => {
                    let mut h = [0u8; 7];
                    Self::read_exact_counted(reader, &mut h, &mut self.bytes_read)?;
                    if !state.initialized {
                        // Política estricta: fmt1/2/3 solo heredan el header del
                        // mismo CSID. Sin header previo real no se inventa
                        // stream_id/timestamp (ocultaría corrupción de framing).
                        return Err(format!(
                            "RTMP: cabecera fmt1 sin mensaje previo en csid {csid} (framing inválido)"
                        ));
                    }
                    let delta3 = read_u24_be(&h[0..3]);
                    let len = read_u24_be(&h[3..6]);
                    let type_id = h[6];
                    let (delta, extended) = if delta3 == 0x00FF_FFFF {
                        let mut e = [0u8; 4];
                        Self::read_exact_counted(reader, &mut e, &mut self.bytes_read)?;
                        (u32::from_be_bytes(e), true)
                    } else {
                        (delta3, false)
                    };
                    state.timestamp = state.timestamp.wrapping_add(delta);
                    state.timestamp_delta = delta;
                    state.message_length = len;
                    state.message_type_id = type_id;
                    state.extended_timestamp = extended;
                    state.last_fmt = 1;
                    state.buffer.clear();
                }
                2 => {
                    let mut h = [0u8; 3];
                    Self::read_exact_counted(reader, &mut h, &mut self.bytes_read)?;
                    if !state.initialized {
                        return Err(format!(
                            "RTMP: cabecera fmt2 sin mensaje previo en csid {csid} (framing inválido)"
                        ));
                    }
                    let delta3 = read_u24_be(&h[0..3]);
                    let (delta, extended) = if delta3 == 0x00FF_FFFF {
                        let mut e = [0u8; 4];
                        Self::read_exact_counted(reader, &mut e, &mut self.bytes_read)?;
                        (u32::from_be_bytes(e), true)
                    } else {
                        (delta3, false)
                    };
                    state.timestamp = state.timestamp.wrapping_add(delta);
                    state.timestamp_delta = delta;
                    state.extended_timestamp = extended;
                    state.last_fmt = 2;
                    state.buffer.clear();
                }
                3 => {
                    if !state.initialized {
                        return Err(format!(
                            "RTMP: chunk fmt3 sin cabecera previa en csid {csid} (framing inválido)"
                        ));
                    }
                    let ext_val = if state.extended_timestamp {
                        let mut e = [0u8; 4];
                        Self::read_exact_counted(reader, &mut e, &mut self.bytes_read)?;
                        Some(u32::from_be_bytes(e))
                    } else {
                        None
                    };
                    if state.buffer.is_empty() {
                        match state.last_fmt {
                            0 => {
                                if let Some(ext) = ext_val {
                                    state.timestamp = ext;
                                }
                            }
                            1 | 2 => {
                                if let Some(ext) = ext_val {
                                    state.timestamp_delta = ext;
                                }
                                state.timestamp =
                                    state.timestamp.wrapping_add(state.timestamp_delta);
                            }
                            _ => {}
                        }
                    }
                }
                _ => unreachable!(),
            }
            let remaining =
                (state.message_length as usize).saturating_sub(state.buffer.len());
            let to_read = std::cmp::min(self.chunk_size as usize, remaining);
            if to_read > 0 {
                let mut chunk = vec![0u8; to_read];
                Self::read_exact_counted(reader, &mut chunk, &mut self.bytes_read)?;
                state.buffer.extend_from_slice(&chunk);
            }
            if state.message_length == 0
                || state.buffer.len() == state.message_length as usize
            {
                return Ok(RtmpMessage {
                    message_type_id: state.message_type_id,
                    message_stream_id: state.message_stream_id,
                    timestamp: state.timestamp,
                    payload: std::mem::take(&mut state.buffer),
                });
            }
        }
    }
}

impl Default for RtmpChunkReader {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Handshake, comandos y cliente RTMP
// ---------------------------------------------------------------------------

fn random_c1() -> [u8; 1536] {
    let mut c1 = [0u8; 1536];
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as u32;
    c1[0..4].copy_from_slice(&secs.to_be_bytes());
    // bytes 4..8 = zero field
    let mut seed = now.as_nanos() as u64 ^ ((std::process::id() as u64) << 32) ^ 0x9E37_79B9_7F4A_7C15;
    if seed == 0 {
        seed = 0x1234_5678_9ABC_DEF0;
    }
    for chunk in c1[8..].chunks_mut(8) {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let bytes = seed.to_le_bytes();
        let n = chunk.len().min(8);
        chunk[..n].copy_from_slice(&bytes[..n]);
    }
    c1
}

/// Handshake simple RTMP: C0+C1 (1537 bytes) -> S0+S1+S2 -> C2 = eco exacto de S1.
/// Política de interoperabilidad: S0 debe ser versión 3 y S1/S2 deben leerse
/// completos (1536 bytes cada uno). Los bytes 4..8 de S1 (epoch/time) son
/// arbitrarios; S2 se consume para mantener el framing pero no se valida byte a
/// byte contra C1 (handshake simple sin validación criptográfica/digest).
pub fn perform_handshake<T: Read + Write>(
    transport: &mut T,
    c1: &[u8; 1536],
) -> Result<()> {
    let mut c0c1 = Vec::with_capacity(1537);
    c0c1.push(3u8);
    c0c1.extend_from_slice(c1);
    transport
        .write_all(&c0c1)
        .map_err(|e| format!("RTMP handshake write C0+C1: {e}"))?;
    transport
        .flush()
        .map_err(|e| format!("RTMP handshake flush C0+C1: {e}"))?;

    let mut s0 = [0u8; 1];
    transport
        .read_exact(&mut s0)
        .map_err(|e| format!("RTMP handshake EOF/error leyendo S0: {e}"))?;
    if s0[0] != 3 {
        return Err(format!(
            "RTMP handshake: versión S0={} no soportada (esperado 3)",
            s0[0]
        ));
    }
    let mut s1 = [0u8; 1536];
    transport
        .read_exact(&mut s1)
        .map_err(|e| format!("RTMP handshake EOF/error leyendo S1: {e}"))?;
    let mut s2 = [0u8; 1536];
    transport
        .read_exact(&mut s2)
        .map_err(|e| format!("RTMP handshake EOF/error leyendo S2: {e}"))?;
    // S2 no se valida contra C1: aceptar servidores modernos/YouTube que no
    // devuelvan eco exacto sin implementar digest complejo.
    let _ = s2;
    // C2 = eco de S1.
    transport
        .write_all(&s1)
        .map_err(|e| format!("RTMP handshake write C2: {e}"))?;
    transport
        .flush()
        .map_err(|e| format!("RTMP handshake flush C2: {e}"))?;
    Ok(())
}

fn describe_status(info: &Amf0Value) -> String {
    let code = info.object_get_str("code").unwrap_or("");
    let level = info.object_get_str("level").unwrap_or("");
    let desc = info.object_get_str("description").unwrap_or("");
    format!("code={code} level={level} description={desc}")
}

struct CommandMessage {
    name: String,
    transaction_id: f64,
    #[allow(dead_code)]
    command_object: Amf0Value,
    info: Amf0Value,
}

fn decode_command(msg: &RtmpMessage) -> Result<CommandMessage> {
    let payload: &[u8] = if msg.message_type_id == 17 {
        if msg.payload.first() == Some(&0) {
            &msg.payload[1..]
        } else {
            &msg.payload[..]
        }
    } else {
        &msg.payload[..]
    };
    let values = amf0_decode_all(payload)?;
    if values.len() < 2 {
        return Err("RTMP: comando AMF0 incompleto".into());
    }
    let name = values[0]
        .as_str()
        .ok_or("RTMP: nombre de comando AMF0 no es string")?
        .to_string();
    let transaction_id = values[1]
        .as_number()
        .ok_or("RTMP: transaction id AMF0 no es número")?;
    let command_object = values.get(2).cloned().unwrap_or(Amf0Value::Null);
    let info = values.get(3).cloned().unwrap_or(Amf0Value::Null);
    Ok(CommandMessage {
        name,
        transaction_id,
        command_object,
        info,
    })
}

fn connect_object(url: &RtmpUrl) -> Amf0Value {
    Amf0Value::Object(vec![
        ("app".into(), Amf0Value::String(url.app.clone())),
        ("type".into(), Amf0Value::String("nonprivate".into())),
        (
            "flashVer".into(),
            Amf0Value::String("FMLE/3.0 (compatible; h264-stripe)".into()),
        ),
        ("tcUrl".into(), Amf0Value::String(url.tc_url.clone())),
        ("fpad".into(), Amf0Value::Boolean(false)),
        ("capabilities".into(), Amf0Value::Number(15.0)),
        ("audioCodecs".into(), Amf0Value::Number(0x0FFF as f64)),
        ("videoCodecs".into(), Amf0Value::Number(0x0080 as f64)),
        ("videoFunction".into(), Amf0Value::Number(1.0)),
        ("objectEncoding".into(), Amf0Value::Number(0.0)),
    ])
}

pub fn flv_tag_to_rtmp_message(
    tag_type: u8,
    timestamp_ms: u64,
    tag_data: &[u8],
    message_stream_id: u32,
) -> Result<RtmpMessage> {
    let message_type_id = match tag_type {
        FLV_TAG_AUDIO => 8u8,
        FLV_TAG_VIDEO => 9u8,
        FLV_TAG_SCRIPT => 18u8,
        other => return Err(format!("RTMP: tag FLV tipo {other} no soportado")),
    };
    if tag_data.len() > FLV_MAX_TAG_DATA {
        return Err(format!(
            "RTMP: payload de tag demasiado grande ({} bytes)",
            tag_data.len()
        ));
    }
    Ok(RtmpMessage {
        message_type_id,
        message_stream_id,
        timestamp: flv_timestamp_u32(timestamp_ms),
        payload: tag_data.to_vec(),
    })
}

pub trait RtmpTransport: Read + Write {
    /// Devuelve una mitad lectora independiente para el hilo de control durante
    /// la publicación (TcpStream::try_clone). Por defecto no hay lector extra.
    fn clone_reader(&self) -> Result<Option<Box<dyn Read + Send>>> {
        Ok(None)
    }

    /// Desbloquea el lector de control y cierra el transporte de forma limpia.
    fn shutdown_io(&self) -> Result<()> {
        Ok(())
    }
}

impl RtmpTransport for TcpStream {
    fn clone_reader(&self) -> Result<Option<Box<dyn Read + Send>>> {
        let cloned = self
            .try_clone()
            .map_err(|e| format!("RTMP try_clone para lector de control: {e}"))?;
        Ok(Some(Box::new(cloned)))
    }

    fn shutdown_io(&self) -> Result<()> {
        match self.shutdown(Shutdown::Both) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotConnected => Ok(()),
            Err(e) => Err(format!("RTMP shutdown: {e}")),
        }
    }
}

enum ControlEvent {
    Message(RtmpMessage, u64),
    Error(String),
}

struct ControlReader {
    rx: Receiver<ControlEvent>,
    join: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}

pub struct RtmpClient<T: RtmpTransport> {
    transport: T,
    chunk_reader: RtmpChunkReader,
    chunk_size_out: u32,
    stream_id: u32,
    window_ack_size: u32,
    last_ack_sent: u64,
    sent_window_ack: bool,
    bytes_written: u64,
    publishing: bool,
    control: Option<ControlReader>,
    control_messages_processed: u64,
    pings_answered: u64,
    acks_sent: u64,
}

impl<T: RtmpTransport> RtmpClient<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            chunk_reader: RtmpChunkReader::new(),
            chunk_size_out: RTMP_DEFAULT_CHUNK_SIZE,
            stream_id: 0,
            window_ack_size: 0,
            last_ack_sent: 0,
            sent_window_ack: false,
            bytes_written: 0,
            publishing: false,
            control: None,
            control_messages_processed: 0,
            pings_answered: 0,
            acks_sent: 0,
        }
    }

    pub fn control_stats(&self) -> (u64, u64, u64) {
        (
            self.control_messages_processed,
            self.pings_answered,
            self.acks_sent,
        )
    }

    pub fn stream_id(&self) -> u32 {
        self.stream_id
    }

    pub fn is_publishing(&self) -> bool {
        self.publishing
    }

    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    fn write_raw(&mut self, data: &[u8]) -> Result<()> {
        self.transport
            .write_all(data)
            .map_err(|e| format!("RTMP write: {e}"))?;
        self.bytes_written = self.bytes_written.saturating_add(data.len() as u64);
        Ok(())
    }

    fn read_exact_transport(&mut self, buf: &mut [u8]) -> Result<()> {
        let mut off = 0usize;
        while off < buf.len() {
            match self.transport.read(&mut buf[off..]) {
                Ok(0) => return Err("RTMP: EOF inesperado de la conexión".into()),
                Ok(n) => off += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("RTMP read: {e}")),
            }
        }
        Ok(())
    }

    pub fn handshake_with_c1(&mut self, c1: &[u8; 1536]) -> Result<()> {
        let mut c0c1 = Vec::with_capacity(1537);
        c0c1.push(3u8);
        c0c1.extend_from_slice(c1);
        self.write_raw(&c0c1)?;
        self.transport
            .flush()
            .map_err(|e| format!("RTMP handshake flush C0+C1: {e}"))?;
        let mut s0 = [0u8; 1];
        self.read_exact_transport(&mut s0)
            .map_err(|e| format!("RTMP handshake leyendo S0: {e}"))?;
        if s0[0] != 3 {
            return Err(format!(
                "RTMP handshake: versión S0={} no soportada (esperado 3)",
                s0[0]
            ));
        }
        let mut s1 = [0u8; 1536];
        self.read_exact_transport(&mut s1)
            .map_err(|e| format!("RTMP handshake leyendo S1: {e}"))?;
        let mut s2 = [0u8; 1536];
        self.read_exact_transport(&mut s2)
            .map_err(|e| format!("RTMP handshake leyendo S2: {e}"))?;
        // S1[4..8] (epoch/time) es arbitrario y S2 no se valida contra C1:
        // handshake simple sin validación criptográfica; C2 = eco de S1.
        let _ = s2;
        self.write_raw(&s1)?;
        self.transport
            .flush()
            .map_err(|e| format!("RTMP handshake flush C2: {e}"))?;
        Ok(())
    }

    pub fn handshake(&mut self) -> Result<()> {
        let c1 = random_c1();
        self.handshake_with_c1(&c1)
    }

    fn send_message(
        &mut self,
        csid: u32,
        message_type_id: u8,
        message_stream_id: u32,
        timestamp_ms: u64,
        payload: &[u8],
    ) -> Result<()> {
        let msg = RtmpMessage {
            message_type_id,
            message_stream_id,
            timestamp: flv_timestamp_u32(timestamp_ms),
            payload: payload.to_vec(),
        };
        let bytes = encode_rtmp_message_chunks(csid, &msg, self.chunk_size_out)?;
        self.write_raw(&bytes)
    }

    fn send_set_chunk_size(&mut self, size: u32) -> Result<()> {
        let s = size & 0x7FFF_FFFF;
        if s == 0 {
            return Err("RTMP: Set Chunk Size 0 inválido".into());
        }
        self.send_message(RTMP_CSID_CONTROL, 1, 0, 0, &s.to_be_bytes())?;
        self.chunk_size_out = s;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn send_command(
        &mut self,
        csid: u32,
        message_stream_id: u32,
        name: &str,
        transaction_id: f64,
        command_object: Amf0Value,
        args: &[Amf0Value],
    ) -> Result<()> {
        let mut values = vec![
            Amf0Value::String(name.to_string()),
            Amf0Value::Number(transaction_id),
            command_object,
        ];
        values.extend_from_slice(args);
        let payload = amf0_encode_all(&values)?;
        self.send_message(csid, 20, message_stream_id, 0, &payload)
    }

    fn maybe_send_ack_for(&mut self, bytes: u64) -> Result<()> {
        if self.window_ack_size > 0 {
            let threshold = self.window_ack_size as u64;
            if bytes >= self.last_ack_sent.saturating_add(threshold) {
                let seq = (bytes & 0xFFFF_FFFF) as u32;
                self.send_message(RTMP_CSID_CONTROL, 3, 0, 0, &seq.to_be_bytes())?;
                self.last_ack_sent = bytes;
                self.acks_sent += 1;
            }
        }
        Ok(())
    }

    fn maybe_send_ack(&mut self) -> Result<()> {
        let bytes = self.chunk_reader.bytes_read();
        self.maybe_send_ack_for(bytes)
    }

    fn handle_control_message(&mut self, msg: &RtmpMessage) -> Result<()> {
        match msg.message_type_id {
            1 => {
                if msg.payload.len() != 4 {
                    return Err("RTMP: Set Chunk Size con longitud inválida".into());
                }
                let size = u32::from_be_bytes([
                    msg.payload[0],
                    msg.payload[1],
                    msg.payload[2],
                    msg.payload[3],
                ]);
                self.chunk_reader.set_chunk_size(size)?;
            }
            2 => {
                if msg.payload.len() != 4 {
                    return Err("RTMP: Abort Message con longitud inválida".into());
                }
                let csid = u32::from_be_bytes([
                    msg.payload[0],
                    msg.payload[1],
                    msg.payload[2],
                    msg.payload[3],
                ]);
                self.chunk_reader.abort(csid);
            }
            3 => {}
            4 => {
                if msg.payload.len() < 2 {
                    return Err("RTMP: User Control Message truncado".into());
                }
                let event = u16::from_be_bytes([msg.payload[0], msg.payload[1]]);
                if event == 6 {
                    // Ping Request -> Ping Response (event type 7).
                    if msg.payload.len() < 6 {
                        return Err("RTMP: Ping Request truncado".into());
                    }
                    let mut resp = Vec::with_capacity(6);
                    resp.extend_from_slice(&7u16.to_be_bytes());
                    resp.extend_from_slice(&msg.payload[2..6]);
                    self.send_message(RTMP_CSID_CONTROL, 4, 0, 0, &resp)?;
                    self.pings_answered += 1;
                }
            }
            5 => {
                if msg.payload.len() != 4 {
                    return Err("RTMP: Window Acknowledgement Size con longitud inválida".into());
                }
                self.window_ack_size = u32::from_be_bytes([
                    msg.payload[0],
                    msg.payload[1],
                    msg.payload[2],
                    msg.payload[3],
                ]);
            }
            6 => {
                if msg.payload.len() < 5 {
                    return Err("RTMP: Set Peer Bandwidth con longitud inválida".into());
                }
                if !self.sent_window_ack {
                    let size = [
                        msg.payload[0],
                        msg.payload[1],
                        msg.payload[2],
                        msg.payload[3],
                    ];
                    self.send_message(RTMP_CSID_CONTROL, 5, 0, 0, &size)?;
                    self.sent_window_ack = true;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn start_control_reader(&mut self) -> Result<()> {
        if self.control.is_some() {
            return Ok(());
        }
        let reader = match self.transport.clone_reader()? {
            Some(r) => r,
            None => return Ok(()),
        };
        let control_chunk_reader = self.chunk_reader.snapshot_for_control();
        self.control_messages_processed = 0;
        self.pings_answered = 0;
        self.acks_sent = 0;
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let join = thread::Builder::new()
            .name("rtmp-control".into())
            .spawn(move || {
                let mut reader = reader;
                let mut chunk_reader = control_chunk_reader;
                loop {
                    if stop_thread.load(Ordering::SeqCst) {
                        break;
                    }
                    match chunk_reader.read_message(&mut reader) {
                        Ok(msg) => {
                            if msg.message_type_id == 1 && msg.payload.len() == 4 {
                                let size = u32::from_be_bytes([
                                    msg.payload[0],
                                    msg.payload[1],
                                    msg.payload[2],
                                    msg.payload[3],
                                ]);
                                if let Err(e) = chunk_reader.set_chunk_size(size) {
                                    let _ = tx.send(ControlEvent::Error(e));
                                    break;
                                }
                            } else if msg.message_type_id == 2 && msg.payload.len() == 4 {
                                let csid = u32::from_be_bytes([
                                    msg.payload[0],
                                    msg.payload[1],
                                    msg.payload[2],
                                    msg.payload[3],
                                ]);
                                chunk_reader.abort(csid);
                            }
                            let bytes = chunk_reader.bytes_read();
                            if tx.send(ControlEvent::Message(msg, bytes)).is_err() {
                                break;
                            }
                        }
                        Err(e) => {
                            if !stop_thread.load(Ordering::SeqCst) {
                                let _ = tx.send(ControlEvent::Error(e));
                            }
                            break;
                        }
                    }
                }
            })
            .map_err(|e| format!("RTMP: no se pudo crear hilo lector de control: {e}"))?;
        self.control = Some(ControlReader {
            rx,
            join: Some(join),
            stop,
        });
        Ok(())
    }

    fn process_control_events(&mut self) -> Result<()> {
        let mut events = Vec::new();
        let mut disconnected = false;
        let mut stopping = false;
        if let Some(ctrl) = self.control.as_ref() {
            stopping = ctrl.stop.load(Ordering::SeqCst);
            loop {
                match ctrl.rx.try_recv() {
                    Ok(ev) => events.push(ev),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        for ev in events {
            match ev {
                ControlEvent::Message(msg, bytes_read) => {
                    self.handle_media_control_message(&msg, bytes_read)?;
                }
                ControlEvent::Error(e) => return Err(e),
            }
        }
        if disconnected && !stopping {
            return Err("RTMP: hilo lector de control terminó inesperadamente".into());
        }
        Ok(())
    }

    fn handle_media_control_message(
        &mut self,
        msg: &RtmpMessage,
        bytes_read: u64,
    ) -> Result<()> {
        self.control_messages_processed += 1;
        match msg.message_type_id {
            1 | 2 | 3 | 6 => {
                self.handle_control_message(msg)?;
            }
            5 => {
                self.handle_control_message(msg)?;
            }
            4 => {
                if msg.payload.len() < 2 {
                    return Err("RTMP: User Control Message truncado".into());
                }
                let event = u16::from_be_bytes([msg.payload[0], msg.payload[1]]);
                if event == 1 {
                    return Err(
                        "RTMP: servidor cerró el stream (Stream EOF) durante la publicación".into(),
                    );
                }
                self.handle_control_message(msg)?;
            }
            17 | 20 => {
                let cmd = decode_command(msg)?;
                if cmd.name == "_error" {
                    return Err(format!(
                        "RTMP: error del servidor durante publicación: {}",
                        describe_status(&cmd.info)
                    ));
                }
                if cmd.name == "onStatus" {
                    let code = cmd.info.object_get_str("code").unwrap_or("");
                    let level = cmd.info.object_get_str("level").unwrap_or("");
                    if level == "error"
                        || code.contains("BadName")
                        || code.contains("Denied")
                        || code.contains("Rejected")
                        || code.contains("Failed")
                    {
                        return Err(format!(
                            "RTMP: onStatus de error durante publicación: {}",
                            describe_status(&cmd.info)
                        ));
                    }
                }
            }
            _ => {}
        }
        // Comprobar el umbral de Acknowledgement con CADA mensaje recibido durante
        // media (no solo con Window Ack Size); el envío lo hace el hilo escritor.
        self.maybe_send_ack_for(bytes_read)?;
        Ok(())
    }

    fn close_connection(&mut self) -> Result<()> {
        let mut result = self.process_control_events();
        if result.is_ok() {
            if let Err(e) = self.transport.flush() {
                result = Err(format!("RTMP flush: {e}"));
            }
        }
        if let Some(ctrl) = self.control.take() {
            ctrl.stop.store(true, Ordering::SeqCst);
            let shutdown_res = self.transport.shutdown_io();
            if result.is_ok() {
                if let Err(e) = shutdown_res {
                    result = Err(e);
                }
            }
            if let Some(handle) = ctrl.join {
                if handle.join().is_err() && result.is_ok() {
                    result = Err("RTMP: hilo lector de control paniqueó".into());
                }
            }
        }
        result
    }

    fn read_next_message(&mut self) -> Result<RtmpMessage> {
        let msg = self.chunk_reader.read_message(&mut self.transport)?;
        self.maybe_send_ack()?;
        Ok(msg)
    }

    fn read_next_command(&mut self) -> Result<CommandMessage> {
        loop {
            let msg = self.read_next_message()?;
            self.handle_control_message(&msg)?;
            if msg.message_type_id == 20 || msg.message_type_id == 17 {
                return decode_command(&msg);
            }
        }
    }

    fn wait_connect_result(&mut self) -> Result<()> {
        loop {
            let cmd = self.read_next_command()?;
            if cmd.name == "_error" {
                return Err(format!("RTMP connect rechazado: {}", describe_status(&cmd.info)));
            }
            if cmd.name == "_result" && (cmd.transaction_id - 1.0).abs() < 1e-6 {
                if let Some(code) = cmd.info.object_get_str("code") {
                    if code != "NetConnection.Connect.Success" {
                        return Err(format!(
                            "RTMP connect rechazado: {}",
                            describe_status(&cmd.info)
                        ));
                    }
                }
                return Ok(());
            }
            if cmd.name == "onStatus" {
                if let Some(code) = cmd.info.object_get_str("code") {
                    if code.contains("Success") {
                        return Ok(());
                    }
                    if code.contains("Rejected")
                        || code.contains("Failed")
                        || code.contains("Error")
                    {
                        return Err(format!(
                            "RTMP connect rechazado: {}",
                            describe_status(&cmd.info)
                        ));
                    }
                }
            }
        }
    }

    fn wait_create_stream_result(&mut self) -> Result<u32> {
        loop {
            let cmd = self.read_next_command()?;
            if cmd.name == "_error" {
                return Err(format!(
                    "RTMP error de comando antes de createStream: {}",
                    describe_status(&cmd.info)
                ));
            }
            if cmd.name == "_result" && (cmd.transaction_id - 4.0).abs() < 1e-6 {
                let n = cmd
                    .info
                    .as_number()
                    .ok_or("RTMP: createStream _result sin stream id numérico")?;
                if n < 1.0 || n.fract() != 0.0 || n > u32::MAX as f64 {
                    return Err(format!("RTMP: stream id inválido {n}"));
                }
                return Ok(n as u32);
            }
            if cmd.name == "onStatus" {
                if cmd.info.object_get_str("level") == Some("error") {
                    return Err(format!(
                        "RTMP error antes de createStream: {}",
                        describe_status(&cmd.info)
                    ));
                }
            }
        }
    }

    fn wait_publish_start(&mut self) -> Result<()> {
        loop {
            let cmd = self.read_next_command()?;
            if cmd.name == "_error" {
                return Err(format!(
                    "RTMP publish rechazado: {}",
                    describe_status(&cmd.info)
                ));
            }
            if cmd.name == "onStatus" {
                let code = cmd.info.object_get_str("code").unwrap_or("");
                if code.contains("Publish.Start") {
                    return Ok(());
                }
                if !code.is_empty() {
                    return Err(format!(
                        "RTMP publish rechazado/no iniciado: {}",
                        describe_status(&cmd.info)
                    ));
                }
            }
        }
    }

    pub fn connect_and_publish(&mut self, url: &RtmpUrl) -> Result<u32> {
        self.send_set_chunk_size(RTMP_CLIENT_CHUNK_SIZE)?;
        self.send_command(
            RTMP_CSID_COMMAND,
            0,
            "connect",
            1.0,
            connect_object(url),
            &[],
        )?;
        self.wait_connect_result()?;
        self.send_command(
            RTMP_CSID_COMMAND,
            0,
            "releaseStream",
            2.0,
            Amf0Value::Null,
            &[Amf0Value::String(url.stream_key.clone())],
        )?;
        self.send_command(
            RTMP_CSID_COMMAND,
            0,
            "FCPublish",
            3.0,
            Amf0Value::Null,
            &[Amf0Value::String(url.stream_key.clone())],
        )?;
        self.send_command(
            RTMP_CSID_COMMAND,
            0,
            "createStream",
            4.0,
            Amf0Value::Null,
            &[],
        )?;
        let stream_id = self.wait_create_stream_result()?;
        if stream_id == 0 {
            return Err("RTMP: createStream devolvió stream id 0".into());
        }
        self.stream_id = stream_id;
        self.send_command(
            RTMP_CSID_COMMAND,
            stream_id,
            "publish",
            5.0,
            Amf0Value::Null,
            &[
                Amf0Value::String(url.stream_key.clone()),
                Amf0Value::String("live".into()),
            ],
        )?;
        self.wait_publish_start()?;
        self.publishing = true;
        self.start_control_reader()?;
        Ok(stream_id)
    }
}

pub fn connect_tcp(url: &RtmpUrl) -> Result<RtmpClient<TcpStream>> {
    let stream = TcpStream::connect((url.host.as_str(), url.port))
        .map_err(|e| format!("RTMP conexión a {}:{} falló: {e}", url.host, url.port))?;
    let _ = stream.set_nodelay(true);
    let mut client = RtmpClient::new(stream);
    client.handshake()?;
    client.connect_and_publish(url)?;
    Ok(client)
}

impl<T: RtmpTransport> FlvTagSink for RtmpClient<T> {
    fn begin(&mut self, _has_audio: bool, _has_video: bool) -> Result<()> {
        if !self.publishing || self.stream_id == 0 {
            return Err("RTMP: publish no iniciado antes de enviar tags".into());
        }
        Ok(())
    }

    fn write_tag(&mut self, tag_type: u8, timestamp_ms: u64, data: &[u8]) -> Result<()> {
        if !self.publishing || self.stream_id == 0 {
            return Err("RTMP: publish no iniciado antes de enviar tags".into());
        }
        self.process_control_events()?;
        let msg = flv_tag_to_rtmp_message(tag_type, timestamp_ms, data, self.stream_id)?;
        let csid = match msg.message_type_id {
            8 => RTMP_CSID_AUDIO,
            9 => RTMP_CSID_VIDEO,
            18 => RTMP_CSID_COMMAND,
            other => return Err(format!("RTMP: message type {other} no soportado")),
        };
        let bytes = encode_rtmp_message_chunks(csid, &msg, self.chunk_size_out)?;
        self.write_raw(&bytes)?;
        self.process_control_events()
    }

    fn flush(&mut self) -> Result<()> {
        self.process_control_events()?;
        self.transport
            .flush()
            .map_err(|e| format!("RTMP flush: {e}"))
    }

    fn close(&mut self) -> Result<()> {
        self.close_connection()
    }

    fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    fn control_stats(&self) -> (u64, u64, u64) {
        RtmpClient::control_stats(self)
    }
}

// ---------------------------------------------------------------------------
// Pacing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PacingReport {
    pub deadline_ms: u64,
    pub slept_ms: u64,
    pub lag_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacingPlan {
    pub enabled: bool,
    pub fps: u32,
    pub chunk_frames: u32,
}

impl PacingPlan {
    pub fn new(enabled: bool, fps: u32, chunk_frames: u32) -> Result<Self> {
        if fps == 0 {
            return Err("pacing: fps=0 inválido".into());
        }
        if chunk_frames == 0 {
            return Err("pacing: chunk_frames=0 inválido".into());
        }
        Ok(Self {
            enabled,
            fps,
            chunk_frames,
        })
    }

    pub fn chunk_deadline_ms(&self, first_frame: u64) -> Result<u64> {
        video_dts_ms(first_frame, self.fps)
    }

    pub fn total_duration_ms(&self, total_frames: u64) -> Result<u64> {
        video_dts_ms(total_frames, self.fps)
    }

    pub fn deadlines_ms(&self, total_chunks: u64) -> Result<Vec<u64>> {
        let mut out = Vec::with_capacity(total_chunks as usize);
        for i in 0..total_chunks {
            let first_frame = i
                .checked_mul(self.chunk_frames as u64)
                .ok_or("pacing: índice de chunk desborda")?;
            out.push(self.chunk_deadline_ms(first_frame)?);
        }
        Ok(out)
    }
}

pub struct Pacer {
    plan: PacingPlan,
    start: Instant,
}

impl Pacer {
    pub fn new(enabled: bool, fps: u32, chunk_frames: u32) -> Result<Self> {
        let plan = PacingPlan::new(enabled, fps, chunk_frames)?;
        Ok(Self {
            plan,
            start: Instant::now(),
        })
    }

    pub fn plan(&self) -> PacingPlan {
        self.plan
    }

    pub fn wait_until_ms(&self, deadline_ms: u64) -> PacingReport {
        if !self.plan.enabled {
            return PacingReport {
                deadline_ms,
                slept_ms: 0,
                lag_ms: 0,
            };
        }
        let target = match self.start.checked_add(Duration::from_millis(deadline_ms)) {
            Some(t) => t,
            None => {
                return PacingReport {
                    deadline_ms,
                    slept_ms: 0,
                    lag_ms: i64::MAX,
                }
            }
        };
        let now = Instant::now();
        if target > now {
            let wait = target - now;
            std::thread::sleep(wait);
            PacingReport {
                deadline_ms,
                slept_ms: wait.as_millis() as u64,
                lag_ms: 0,
            }
        } else {
            let lag = now.duration_since(target).as_millis();
            PacingReport {
                deadline_ms,
                slept_ms: 0,
                lag_ms: lag.min(i64::MAX as u128) as i64,
            }
        }
    }

    pub fn wait_for_chunk(&self, first_frame: u64) -> Result<PacingReport> {
        let deadline_ms = self.plan.chunk_deadline_ms(first_frame)?;
        Ok(self.wait_until_ms(deadline_ms))
    }

    pub fn wait_until_total(&self, total_frames: u64) -> Result<PacingReport> {
        let deadline_ms = self.plan.total_duration_ms(total_frames)?;
        Ok(self.wait_until_ms(deadline_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flv::{FlvTagSink, FLV_TAG_AUDIO, FLV_TAG_VIDEO};
    use std::collections::VecDeque;
    use std::io::{self, Cursor, Read, Write};
    use std::sync::{Arc, Condvar, Mutex};

    struct MockTransport {
        input: Cursor<Vec<u8>>,
        output: Vec<u8>,
    }

    impl RtmpTransport for MockTransport {}

    impl MockTransport {
        fn new(input: Vec<u8>) -> Self {
            Self {
                input: Cursor::new(input),
                output: Vec::new(),
            }
        }
    }

    impl Read for MockTransport {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for MockTransport {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.output.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct SharedState {
        data: VecDeque<u8>,
        closed: bool,
    }

    struct SharedTransport {
        state: Arc<(Mutex<SharedState>, Condvar)>,
        output: Vec<u8>,
    }

    struct SharedReader {
        state: Arc<(Mutex<SharedState>, Condvar)>,
    }

    fn shared_read(
        state: &Arc<(Mutex<SharedState>, Condvar)>,
        buf: &mut [u8],
    ) -> io::Result<usize> {
        let (lock, cv) = &**state;
        let mut st = lock.lock().unwrap();
        while st.data.is_empty() && !st.closed {
            st = cv.wait(st).unwrap();
        }
        if st.data.is_empty() && st.closed {
            return Ok(0);
        }
        let n = buf.len().min(st.data.len());
        for b in buf.iter_mut().take(n) {
            *b = st.data.pop_front().unwrap();
        }
        Ok(n)
    }

    impl Read for SharedReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            shared_read(&self.state, buf)
        }
    }

    impl Read for SharedTransport {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            shared_read(&self.state, buf)
        }
    }

    impl Write for SharedTransport {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.output.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl SharedTransport {
        fn new() -> (Self, Arc<(Mutex<SharedState>, Condvar)>) {
            let state = Arc::new((
                Mutex::new(SharedState {
                    data: VecDeque::new(),
                    closed: false,
                }),
                Condvar::new(),
            ));
            (
                Self {
                    state: state.clone(),
                    output: Vec::new(),
                },
                state,
            )
        }

        fn push(&self, bytes: &[u8]) {
            let (lock, cv) = &*self.state;
            let mut st = lock.lock().unwrap();
            st.data.extend(bytes.iter().copied());
            cv.notify_all();
        }
    }

    impl RtmpTransport for SharedTransport {
        fn clone_reader(&self) -> Result<Option<Box<dyn Read + Send>>> {
            Ok(Some(Box::new(SharedReader {
                state: self.state.clone(),
            })))
        }

        fn shutdown_io(&self) -> Result<()> {
            let (lock, cv) = &*self.state;
            let mut st = lock.lock().unwrap();
            st.closed = true;
            cv.notify_all();
            Ok(())
        }
    }

    fn cmd_payload(name: &str, txid: f64, obj: Amf0Value, args: &[Amf0Value]) -> Vec<u8> {
        let mut values = vec![
            Amf0Value::String(name.to_string()),
            Amf0Value::Number(txid),
            obj,
        ];
        values.extend_from_slice(args);
        amf0_encode_all(&values).unwrap()
    }

    fn status_obj(code: &str, level: &str) -> Amf0Value {
        Amf0Value::Object(vec![
            ("level".into(), Amf0Value::String(level.into())),
            ("code".into(), Amf0Value::String(code.into())),
            ("description".into(), Amf0Value::String("test".into())),
        ])
    }

    fn server_message(
        csid: u32,
        msg_type: u8,
        stream_id: u32,
        ts: u32,
        payload: Vec<u8>,
        chunk_size: u32,
    ) -> Vec<u8> {
        encode_rtmp_message_chunks(
            csid,
            &RtmpMessage {
                message_type_id: msg_type,
                message_stream_id: stream_id,
                timestamp: ts,
                payload,
            },
            chunk_size,
        )
        .unwrap()
    }

    fn fmt1_message(
        csid: u32,
        delta: u32,
        msg_type: u8,
        payload: &[u8],
        chunk_size: u32,
    ) -> Vec<u8> {
        let ext = delta >= 0x00FF_FFFF;
        let dfield = if ext { 0x00FF_FFFF } else { delta };
        let mut out = Vec::new();
        out.push(0x40 | (csid as u8)); // fmt=1
        out.extend_from_slice(&dfield.to_be_bytes()[1..]);
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes()[1..]);
        out.push(msg_type);
        if ext {
            out.extend_from_slice(&delta.to_be_bytes());
        }
        let first = std::cmp::min(chunk_size as usize, payload.len());
        out.extend_from_slice(&payload[..first]);
        let mut off = first;
        while off < payload.len() {
            out.push(0xC0 | (csid as u8));
            if ext {
                out.extend_from_slice(&delta.to_be_bytes());
            }
            let n = std::cmp::min(chunk_size as usize, payload.len() - off);
            out.extend_from_slice(&payload[off..off + n]);
            off += n;
        }
        out
    }

    fn decode_output_messages(bytes: Vec<u8>) -> Vec<RtmpMessage> {
        let mut reader = RtmpChunkReader::new();
        let mut msgs = Vec::new();
        let mut cursor = Cursor::new(bytes);
        while (cursor.position() as usize) < cursor.get_ref().len() {
            let msg = reader.read_message(&mut cursor).unwrap();
            if msg.message_type_id == 1 && msg.payload.len() == 4 {
                let size = u32::from_be_bytes([
                    msg.payload[0],
                    msg.payload[1],
                    msg.payload[2],
                    msg.payload[3],
                ]);
                reader.set_chunk_size(size).unwrap();
            }
            msgs.push(msg);
        }
        msgs
    }

    #[test]
    fn parse_url_valid_and_invalid() {
        let u = parse_rtmp_url("rtmp://example.com/live/key").unwrap();
        assert_eq!(u.host, "example.com");
        assert_eq!(u.port, 1935);
        assert_eq!(u.app, "live");
        assert_eq!(u.stream_key, "key");
        assert_eq!(u.tc_url, "rtmp://example.com:1935/live");

        let u2 = parse_rtmp_url("rtmp://127.0.0.1:1935/live/test").unwrap();
        assert_eq!(u2.host, "127.0.0.1");
        assert_eq!(u2.port, 1935);
        assert_eq!(u2.app, "live");
        assert_eq!(u2.stream_key, "test");

        let u3 = parse_rtmp_url("rtmp://host:1936/app/ruta/stream_key").unwrap();
        assert_eq!(u3.port, 1936);
        assert_eq!(u3.app, "app/ruta");
        assert_eq!(u3.stream_key, "stream_key");
        assert_eq!(u3.tc_url, "rtmp://host:1936/app/ruta");

        let u4 = parse_rtmp_url("rtmp://[::1]:1935/live/key").unwrap();
        assert_eq!(u4.host, "::1");
        assert_eq!(u4.port, 1935);
        assert_eq!(u4.tc_url, "rtmp://[::1]:1935/live");

        assert!(parse_rtmp_url("rtmps://host/app/key")
            .unwrap_err()
            .contains("TLS"));
        for bad in [
            "http://host/app/key",
            "rtmp://host",
            "rtmp://host/",
            "rtmp://host/live",
            "rtmp://host/live/",
            "rtmp://host//key",
            "rtmp://:1935/live/key",
            "rtmp://host:0/live/key",
            "rtmp://host:70000/live/key",
            "rtmp://host:abc/live/key",
            "rtmp://user@host/live/key",
            "rtmp://host/live/key?x=1",
            "rtmp://host/live/key#frag",
            "rtmp://host/live/key with space",
        ] {
            assert!(parse_rtmp_url(bad).is_err(), "debió fallar: {bad}");
        }
        assert!(is_rtmp_url("rtmp://h/a/b"));
        assert!(is_rtmp_url("rtmps://h/a/b"));
        assert!(!is_rtmp_url("http://h/a/b"));
    }

    #[test]
    fn amf0_roundtrip_basic_types_and_commands() {
        let values = vec![
            Amf0Value::Number(1.5),
            Amf0Value::Boolean(true),
            Amf0Value::Boolean(false),
            Amf0Value::String("hola".into()),
            Amf0Value::Null,
            Amf0Value::Undefined,
            Amf0Value::Object(vec![
                ("code".into(), Amf0Value::String("OK".into())),
                ("n".into(), Amf0Value::Number(7.0)),
            ]),
            Amf0Value::EcmaArray(vec![
                ("a".into(), Amf0Value::Number(1.0)),
                ("b".into(), Amf0Value::Boolean(true)),
            ]),
            Amf0Value::StrictArray(vec![
                Amf0Value::Number(2.0),
                Amf0Value::String("x".into()),
            ]),
            Amf0Value::LongString("largo".into()),
        ];
        let encoded = amf0_encode_all(&values).unwrap();
        let decoded = amf0_decode_all(&encoded).unwrap();
        assert_eq!(decoded, values);

        let payload = cmd_payload(
            "connect",
            1.0,
            Amf0Value::Object(vec![
                ("app".into(), Amf0Value::String("live".into())),
                ("tcUrl".into(), Amf0Value::String("rtmp://h:1935/live".into())),
                ("flashVer".into(), Amf0Value::String("FMLE/3.0".into())),
            ]),
            &[],
        );
        let vals = amf0_decode_all(&payload).unwrap();
        assert_eq!(vals[0].as_str(), Some("connect"));
        assert_eq!(vals[1].as_number(), Some(1.0));
        assert_eq!(vals[2].object_get_str("app"), Some("live"));
        assert_eq!(
            vals[2].object_get_str("tcUrl"),
            Some("rtmp://h:1935/live")
        );
        assert_eq!(vals[2].object_get_str("flashVer"), Some("FMLE/3.0"));

        let onstatus = cmd_payload(
            "onStatus",
            0.0,
            Amf0Value::Null,
            &[status_obj("NetStream.Publish.Start", "status")],
        );
        let msg = RtmpMessage {
            message_type_id: 20,
            message_stream_id: 0,
            timestamp: 0,
            payload: onstatus,
        };
        let cmd = decode_command(&msg).unwrap();
        assert_eq!(cmd.name, "onStatus");
        assert_eq!(
            cmd.info.object_get_str("code"),
            Some("NetStream.Publish.Start")
        );

        assert!(amf0_decode_all(&[0x00, 0x01]).is_err());
        assert!(amf0_decode_all(&[0x0A, 0xFF, 0xFF, 0xFF, 0xFF]).is_err());
    }

    #[test]
    fn rtmp_chunk_headers_and_extended_timestamps() {
        let msg = RtmpMessage {
            message_type_id: 9,
            message_stream_id: 0x0102_0304,
            timestamp: 0x0012_3456,
            payload: vec![0xAA, 0xBB, 0xCC],
        };
        let encoded = encode_rtmp_message_chunks(5, &msg, 4096).unwrap();
        assert_eq!(encoded[0], 5); // fmt=0 csid=5
        assert_eq!(&encoded[1..4], &[0x12, 0x34, 0x56]);
        assert_eq!(&encoded[4..7], &[0, 0, 3]);
        assert_eq!(encoded[7], 9);
        assert_eq!(&encoded[8..12], &[0x04, 0x03, 0x02, 0x01]); // stream id LE
        assert_eq!(&encoded[12..], &[0xAA, 0xBB, 0xCC]);

        let msg_ext = RtmpMessage {
            message_type_id: 8,
            message_stream_id: 1,
            timestamp: 0x0100_0005,
            payload: vec![1, 2, 3, 4, 5],
        };
        let enc = encode_rtmp_message_chunks(4, &msg_ext, 2).unwrap();
        assert_eq!(enc[0], 4);
        assert_eq!(&enc[1..4], &[0xFF, 0xFF, 0xFF]);
        assert_eq!(&enc[4..7], &[0, 0, 5]);
        assert_eq!(enc[7], 8);
        assert_eq!(&enc[8..12], &[1, 0, 0, 0]);
        assert_eq!(&enc[12..16], &[0x01, 0x00, 0x00, 0x05]);
        assert_eq!(&enc[16..18], &[1, 2]);
        // Continuación fmt=3 csid=4 con extended timestamp repetido.
        assert_eq!(enc[18], 0xC4);
        assert_eq!(&enc[19..23], &[0x01, 0x00, 0x00, 0x05]);
        assert_eq!(&enc[23..25], &[3, 4]);
        assert_eq!(enc[25], 0xC4);
        assert_eq!(&enc[26..30], &[0x01, 0x00, 0x00, 0x05]);
        assert_eq!(&enc[30..31], &[5]);

        // Roundtrip de reensamblado y continuación.
        let mut reader = RtmpChunkReader::new();
        reader.set_chunk_size(2).unwrap();
        let mut cursor = Cursor::new(enc);
        let back = reader.read_message(&mut cursor).unwrap();
        assert_eq!(back, msg_ext);
        assert_eq!(cursor.position() as usize, cursor.get_ref().len());

        let mut reader2 = RtmpChunkReader::new();
        reader2.set_chunk_size(2).unwrap();
        let mut c2 = Cursor::new(encode_rtmp_message_chunks(5, &msg, 2).unwrap());
        let back2 = reader2.read_message(&mut c2).unwrap();
        assert_eq!(back2, msg);

        // fmt1/fmt2 comprimidos y timestamp delta.
        let mut wire = Vec::new();
        wire.push(5u8);
        push_u24_be(&mut wire, 100);
        push_u24_be(&mut wire, 2);
        wire.push(8);
        wire.extend_from_slice(&1u32.to_le_bytes());
        wire.extend_from_slice(&[1, 2]);
        wire.push(0x45); // fmt1 csid 5
        push_u24_be(&mut wire, 50);
        push_u24_be(&mut wire, 2);
        wire.push(9);
        wire.extend_from_slice(&[3, 4]);
        wire.push(0x85); // fmt2 csid 5
        push_u24_be(&mut wire, 25);
        wire.extend_from_slice(&[5, 6]);
        wire.push(0xC5); // fmt3 continuation/new message csid 5
        wire.extend_from_slice(&[7, 8]);
        let mut r = RtmpChunkReader::new();
        let mut cur = Cursor::new(wire);
        let m1 = r.read_message(&mut cur).unwrap();
        assert_eq!(m1.timestamp, 100);
        assert_eq!(m1.message_type_id, 8);
        let m2 = r.read_message(&mut cur).unwrap();
        assert_eq!(m2.timestamp, 150);
        assert_eq!(m2.message_type_id, 9);
        let m3 = r.read_message(&mut cur).unwrap();
        assert_eq!(m3.timestamp, 175);
        assert_eq!(m3.payload, vec![5, 6]);
        let m4 = r.read_message(&mut cur).unwrap();
        assert_eq!(m4.timestamp, 200);
        assert_eq!(m4.payload, vec![7, 8]);

        // Set Chunk Size entrante.
        let mut r2 = RtmpChunkReader::new();
        r2.set_chunk_size(4096).unwrap();
        assert_eq!(r2.chunk_size(), 4096);
        assert!(r2.set_chunk_size(0).is_err());
    }

    #[test]
    fn snapshot_for_control_preserves_csid_header_state() {
        let mut main = RtmpChunkReader::new();
        main.set_chunk_size(4096).unwrap();
        let fmt0 = server_message(3, 20, 7, 100, vec![1, 2, 3], 4096);
        let mut cur = Cursor::new(fmt0);
        let m0 = main.read_message(&mut cur).unwrap();
        assert_eq!(m0.timestamp, 100);
        assert_eq!(m0.message_stream_id, 7);

        let mut snap = main.snapshot_for_control();
        assert_eq!(snap.chunk_size(), 4096);
        assert_eq!(snap.bytes_read(), 0);
        let fmt1 = fmt1_message(3, 50, 4, &[0, 0, 0, 0, 0, 1], 4096);
        let mut cur2 = Cursor::new(fmt1);
        let m1 = snap.read_message(&mut cur2).unwrap();
        assert_eq!(m1.timestamp, 150);
        assert_eq!(m1.message_stream_id, 7);
        assert_eq!(m1.message_type_id, 4);
        assert_eq!(m1.payload, vec![0, 0, 0, 0, 0, 1]);
    }

    #[test]
    fn fmt1_without_prior_state_is_rejected() {
        let mut r = RtmpChunkReader::new();
        let fmt1 = fmt1_message(3, 50, 4, &[0, 0, 0, 0, 0, 1], 128);
        let mut cur = Cursor::new(fmt1);
        let err = r.read_message(&mut cur).unwrap_err();
        assert!(err.contains("fmt1 sin mensaje previo"), "{err}");
    }

    #[test]
    fn handshake_synthetic_validation() {
        let c1 = [0x42u8; 1536];

        // S1 con zero field = 0 y S2 = eco de C1.
        let mut s1_zero = [0x24u8; 1536];
        s1_zero[4..8].fill(0);
        let mut input = Vec::new();
        input.push(3u8); // S0
        input.extend_from_slice(&s1_zero);
        input.extend_from_slice(&c1); // S2 = eco C1
        let mut transport = MockTransport::new(input);
        perform_handshake(&mut transport, &c1).unwrap();
        assert_eq!(transport.output.len(), 1537 + 1536);
        assert_eq!(transport.output[0], 3);
        assert_eq!(&transport.output[1..1537], &c1);
        assert_eq!(&transport.output[1537..], &s1_zero);

        // S1 con epoch/time no cero (servidores modernos/YouTube) y S2 eco.
        let mut s1_epoch = [0x24u8; 1536];
        s1_epoch[4..8].copy_from_slice(&[0x12, 0x34, 0x56, 0x78]);
        let mut input_epoch = Vec::new();
        input_epoch.push(3u8);
        input_epoch.extend_from_slice(&s1_epoch);
        input_epoch.extend_from_slice(&c1);
        let mut tr_epoch = MockTransport::new(input_epoch);
        perform_handshake(&mut tr_epoch, &c1).unwrap();
        assert_eq!(&tr_epoch.output[1537..], &s1_epoch);

        // S2 que no es eco exacto de C1: se acepta sin validación criptográfica
        // (handshake simple); C2 sigue siendo eco exacto de S1.
        let mut input_non_echo = Vec::new();
        input_non_echo.push(3u8);
        input_non_echo.extend_from_slice(&s1_epoch);
        input_non_echo.extend_from_slice(&[0x33u8; 1536]);
        let mut tr_non_echo = MockTransport::new(input_non_echo);
        perform_handshake(&mut tr_non_echo, &c1).unwrap();
        assert_eq!(tr_non_echo.output.len(), 1537 + 1536);
        assert_eq!(&tr_non_echo.output[1537..], &s1_epoch);

        // S0 inválido.
        let mut bad = vec![4u8];
        bad.extend_from_slice(&s1_zero);
        bad.extend_from_slice(&c1);
        let mut tr = MockTransport::new(bad);
        assert!(perform_handshake(&mut tr, &c1).unwrap_err().contains("S0"));

        // EOF en handshake.
        let mut tr4 = MockTransport::new(Vec::new());
        assert!(perform_handshake(&mut tr4, &c1).unwrap_err().contains("EOF"));
    }

    #[test]
    fn client_handshake_accepts_s1_epoch_and_non_echo_s2() {
        let c1 = [0x11u8; 1536];
        let mut s1 = [0x22u8; 1536];
        s1[4..8].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let mut input = Vec::new();
        input.push(3u8);
        input.extend_from_slice(&s1);
        input.extend_from_slice(&[0x55u8; 1536]); // S2 no eco
        let mut client = RtmpClient::new(MockTransport::new(input));
        client.handshake_with_c1(&c1).unwrap();
        let transport = client.into_transport();
        assert_eq!(transport.output.len(), 1537 + 1536);
        assert_eq!(transport.output[0], 3);
        assert_eq!(&transport.output[1..1537], &c1);
        assert_eq!(&transport.output[1537..], &s1);
    }

    fn build_publish_server_stream(reject_publish: bool) -> Vec<u8> {
        let mut wire = Vec::new();
        // Set Chunk Size del servidor a 4096 (codificado con chunk 128).
        wire.extend_from_slice(&server_message(
            2,
            1,
            0,
            0,
            4096u32.to_be_bytes().to_vec(),
            128,
        ));
        // Window Acknowledgement Size (chunk 4096).
        wire.extend_from_slice(&server_message(
            2,
            5,
            0,
            0,
            2_500_000u32.to_be_bytes().to_vec(),
            4096,
        ));
        // Ping Request tipo 6 -> el cliente debe responder tipo 7.
        wire.extend_from_slice(&server_message(
            2,
            4,
            0,
            0,
            vec![0, 6, 0, 0, 0x12, 0x34],
            4096,
        ));
        // _result connect.
        wire.extend_from_slice(&server_message(
            3,
            20,
            0,
            0,
            cmd_payload(
                "_result",
                1.0,
                Amf0Value::Object(vec![
                    ("fmsVer".into(), Amf0Value::String("FMS/3,0,1,123".into())),
                ]),
                &[status_obj("NetConnection.Connect.Success", "status")],
            ),
            4096,
        ));
        // _result releaseStream y FCPublish.
        wire.extend_from_slice(&server_message(
            3,
            20,
            0,
            0,
            cmd_payload("_result", 2.0, Amf0Value::Null, &[Amf0Value::Undefined]),
            4096,
        ));
        wire.extend_from_slice(&server_message(
            3,
            20,
            0,
            0,
            cmd_payload("_result", 3.0, Amf0Value::Null, &[Amf0Value::Undefined]),
            4096,
        ));
        // _result createStream -> stream id 1.
        wire.extend_from_slice(&server_message(
            3,
            20,
            0,
            0,
            cmd_payload("_result", 4.0, Amf0Value::Null, &[Amf0Value::Number(1.0)]),
            4096,
        ));
        // onStatus publish.
        let (code, level) = if reject_publish {
            ("NetStream.Publish.BadName", "error")
        } else {
            ("NetStream.Publish.Start", "status")
        };
        wire.extend_from_slice(&server_message(
            5,
            20,
            1,
            0,
            cmd_payload(
                "onStatus",
                0.0,
                Amf0Value::Null,
                &[status_obj(code, level)],
            ),
            4096,
        ));
        wire
    }

    #[test]
    fn connect_create_stream_publish_sequence_and_ping() {
        let url = parse_rtmp_url("rtmp://127.0.0.1:1935/live/test").unwrap();
        let mut client = RtmpClient::new(MockTransport::new(build_publish_server_stream(false)));
        let sid = client.connect_and_publish(&url).unwrap();
        assert_eq!(sid, 1);
        assert_eq!(client.stream_id(), 1);
        assert!(client.is_publishing());

        // Enviar tags FLV como mensajes RTMP (sin cabecera FLV ni PreviousTagSize).
        client
            .write_tag(FLV_TAG_VIDEO, 0, &[0x17, 0x00, 0x00, 0x00, 0x00, 0xAA])
            .unwrap();
        client
            .write_tag(FLV_TAG_AUDIO, 23, &[0xAF, 0x01, 0xBB, 0xCC])
            .unwrap();
        client.flush().unwrap();

        let transport = client.into_transport();
        let output = transport.output;
        assert!(!output.starts_with(b"FLV"));
        let msgs = decode_output_messages(output);
        // Primer mensaje: Set Chunk Size 4096.
        assert_eq!(msgs[0].message_type_id, 1);
        assert_eq!(msgs[0].payload, 4096u32.to_be_bytes().to_vec());
        // Ping Response emitido por el cliente.
        let ping_resp = msgs.iter().find(|m| {
            m.message_type_id == 4 && m.payload == vec![0, 7, 0, 0, 0x12, 0x34]
        });
        assert!(ping_resp.is_some(), "falta Ping Response tipo 7");
        // Comandos connect/releaseStream/FCPublish/createStream/publish.
        let command_names: Vec<String> = msgs
            .iter()
            .filter(|m| m.message_type_id == 20)
            .map(|m| {
                let vals = amf0_decode_all(&m.payload).unwrap();
                vals[0].as_str().unwrap().to_string()
            })
            .collect();
        assert_eq!(
            command_names,
            vec!["connect", "releaseStream", "FCPublish", "createStream", "publish"]
        );
        let connect_msg = msgs
            .iter()
            .find(|m| {
                m.message_type_id == 20
                    && amf0_decode_all(&m.payload).unwrap()[0].as_str() == Some("connect")
            })
            .unwrap();
        let connect_vals = amf0_decode_all(&connect_msg.payload).unwrap();
        let obj = &connect_vals[2];
        assert_eq!(obj.object_get_str("app"), Some("live"));
        assert_eq!(obj.object_get_str("tcUrl"), Some("rtmp://127.0.0.1:1935/live"));
        assert!(obj.object_get_str("flashVer").is_some());
        assert_eq!(connect_msg.message_stream_id, 0);
        let create_msg = msgs
            .iter()
            .find(|m| {
                m.message_type_id == 20
                    && amf0_decode_all(&m.payload).unwrap()[0].as_str() == Some("createStream")
            })
            .unwrap();
        assert_eq!(create_msg.message_stream_id, 0);
        let publish_msg = msgs
            .iter()
            .find(|m| {
                m.message_type_id == 20
                    && amf0_decode_all(&m.payload).unwrap()[0].as_str() == Some("publish")
            })
            .unwrap();
        assert_eq!(publish_msg.message_stream_id, 1);
        let pub_vals = amf0_decode_all(&publish_msg.payload).unwrap();
        assert_eq!(pub_vals[3].as_str(), Some("test"));
        assert_eq!(pub_vals[4].as_str(), Some("live"));

        let video_msg = msgs.iter().find(|m| m.message_type_id == 9).unwrap();
        assert_eq!(video_msg.message_stream_id, 1);
        assert_eq!(video_msg.timestamp, 0);
        assert_eq!(
            video_msg.payload,
            vec![0x17, 0x00, 0x00, 0x00, 0x00, 0xAA]
        );
        let audio_msg = msgs.iter().find(|m| m.message_type_id == 8).unwrap();
        assert_eq!(audio_msg.message_stream_id, 1);
        assert_eq!(audio_msg.timestamp, 23);
        assert_eq!(audio_msg.payload, vec![0xAF, 0x01, 0xBB, 0xCC]);
    }

    #[test]
    fn connect_and_publish_rejections_and_eof() {
        let url = parse_rtmp_url("rtmp://127.0.0.1:1935/live/test").unwrap();
        let mut client =
            RtmpClient::new(MockTransport::new(build_publish_server_stream(true)));
        let err = client.connect_and_publish(&url).unwrap_err();
        assert!(err.contains("publish"), "{err}");
        assert!(err.contains("BadName"), "{err}");

        // Connect rechazado.
        let mut wire = Vec::new();
        wire.extend_from_slice(&server_message(
            3,
            20,
            0,
            0,
            cmd_payload(
                "_result",
                1.0,
                Amf0Value::Null,
                &[status_obj("NetConnection.Connect.Rejected", "error")],
            ),
            128,
        ));
        let mut c2 = RtmpClient::new(MockTransport::new(wire));
        let err2 = c2.connect_and_publish(&url).unwrap_err();
        assert!(err2.contains("connect"), "{err2}");
        assert!(err2.contains("Rejected"), "{err2}");

        // EOF al esperar respuesta.
        let mut c3 = RtmpClient::new(MockTransport::new(Vec::new()));
        let err3 = c3.connect_and_publish(&url).unwrap_err();
        assert!(err3.contains("EOF"), "{err3}");
    }

    #[test]
    fn ping_request_response_direct() {
        let mut client = RtmpClient::new(MockTransport::new(Vec::new()));
        let ping = RtmpMessage {
            message_type_id: 4,
            message_stream_id: 0,
            timestamp: 0,
            payload: vec![0, 6, 0xDE, 0xAD, 0xBE, 0xEF],
        };
        client.handle_control_message(&ping).unwrap();
        let output = client.into_transport().output;
        let msgs = decode_output_messages(output);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].message_type_id, 4);
        assert_eq!(msgs[0].message_stream_id, 0);
        assert_eq!(msgs[0].payload, vec![0, 7, 0xDE, 0xAD, 0xBE, 0xEF]);
    }

    #[test]
    fn flv_tag_conversion_has_no_flv_header_or_prev_tag_size() {
        let tag = vec![0x17u8, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0xAA];
        let msg = flv_tag_to_rtmp_message(FLV_TAG_VIDEO, 41, &tag, 7).unwrap();
        assert_eq!(msg.message_type_id, 9);
        assert_eq!(msg.message_stream_id, 7);
        assert_eq!(msg.timestamp, 41);
        assert_eq!(msg.payload, tag);
        let chunks = encode_rtmp_message_chunks(RTMP_CSID_VIDEO, &msg, 4096).unwrap();
        assert!(!chunks.starts_with(b"FLV"));
        // El payload RTMP es exactamente el tag FLV; no hay PreviousTagSize final.
        assert_eq!(&chunks[12..], &tag[..]);
        let audio = flv_tag_to_rtmp_message(FLV_TAG_AUDIO, 0, &[0xAF, 0x01, 1], 1).unwrap();
        assert_eq!(audio.message_type_id, 8);
        assert_eq!(audio.timestamp, 0);
        assert!(flv_tag_to_rtmp_message(99, 0, &[], 1).is_err());
    }

    #[test]
    fn pacing_plan_no_drift_and_disabled_for_tests() {
        let plan = PacingPlan::new(true, 24, 48).unwrap();
        let deadlines = plan.deadlines_ms(60).unwrap();
        assert_eq!(deadlines.len(), 60);
        assert_eq!(deadlines[0], 0);
        assert_eq!(deadlines[1], 2000);
        assert_eq!(deadlines[59], 118000);
        for (i, d) in deadlines.iter().enumerate() {
            assert_eq!(*d, (i as u64) * 2000);
        }
        assert_eq!(plan.total_duration_ms(2880).unwrap(), 120000);
        assert_eq!(plan.chunk_deadline_ms(48 * 12).unwrap(), 24000);

        let plan30 = PacingPlan::new(true, 30, 60).unwrap();
        assert_eq!(plan30.deadlines_ms(5).unwrap(), vec![0, 2000, 4000, 6000, 8000]);
        let plan25 = PacingPlan::new(true, 25, 50).unwrap();
        assert_eq!(plan25.deadlines_ms(5).unwrap(), vec![0, 2000, 4000, 6000, 8000]);
        // Sin deriva: cada deadline es floor(frame*1000/fps) exacto.
        let plan_odd = PacingPlan::new(true, 30, 7).unwrap();
        let ds = plan_odd.deadlines_ms(100).unwrap();
        for (i, d) in ds.iter().enumerate() {
            let expect = ((i as u64 * 7) * 1000) / 30;
            assert_eq!(*d, expect);
        }
        assert!(ds.windows(2).all(|w| w[0] <= w[1]));

        let disabled = PacingPlan::new(false, 24, 48).unwrap();
        assert!(!disabled.enabled);
        let pacer = Pacer::new(false, 24, 48).unwrap();
        let r = pacer.wait_for_chunk(48 * 50).unwrap();
        assert_eq!(r.deadline_ms, 100000);
        assert_eq!(r.slept_ms, 0);
        assert_eq!(r.lag_ms, 0);
        let r0 = pacer.wait_for_chunk(0).unwrap();
        assert_eq!(r0.deadline_ms, 0);
        assert!(PacingPlan::new(true, 0, 48).is_err());
        assert!(PacingPlan::new(true, 24, 0).is_err());

        // Timestamps RTMP/FLV sin signo, empezando en 0 y con wrap 32-bit.
        assert_eq!(flv_tag_to_rtmp_message(FLV_TAG_VIDEO, 0, &[], 1).unwrap().timestamp, 0);
        assert_eq!(flv_tag_to_rtmp_message(FLV_TAG_VIDEO, 0x1_0000_0005, &[], 1).unwrap().timestamp, 5);
        assert!(plan.chunk_deadline_ms(0).unwrap() == 0);
    }

    fn preload_publish_responses(state: &Arc<(Mutex<SharedState>, Condvar)>) {
        let mut server = Vec::new();
        server.extend_from_slice(&server_message(
            3,
            20,
            0,
            0,
            cmd_payload(
                "_result",
                1.0,
                Amf0Value::Null,
                &[status_obj("NetConnection.Connect.Success", "status")],
            ),
            128,
        ));
        server.extend_from_slice(&server_message(
            3,
            20,
            0,
            0,
            cmd_payload("_result", 2.0, Amf0Value::Null, &[Amf0Value::Undefined]),
            128,
        ));
        server.extend_from_slice(&server_message(
            3,
            20,
            0,
            0,
            cmd_payload("_result", 3.0, Amf0Value::Null, &[Amf0Value::Undefined]),
            128,
        ));
        server.extend_from_slice(&server_message(
            3,
            20,
            0,
            0,
            cmd_payload("_result", 4.0, Amf0Value::Null, &[Amf0Value::Number(1.0)]),
            128,
        ));
        server.extend_from_slice(&server_message(
            5,
            20,
            1,
            0,
            cmd_payload(
                "onStatus",
                0.0,
                Amf0Value::Null,
                &[status_obj("NetStream.Publish.Start", "status")],
            ),
            128,
        ));
        let (lock, cv) = &**state;
        let mut st = lock.lock().unwrap();
        st.data.extend(server);
        cv.notify_all();
    }

    #[test]
    fn control_reader_during_media_answers_ping_ack_and_closes() {
        let url = parse_rtmp_url("rtmp://127.0.0.1:1935/live/test").unwrap();
        let (transport, state) = SharedTransport::new();
        let mut client = RtmpClient::new(transport);
        preload_publish_responses(&state);
        let sid = client.connect_and_publish(&url).unwrap();
        assert_eq!(sid, 1);

        // Mensajes de control que llegan DURANTE la publicación.
        let mut media_ctrl = Vec::new();
        media_ctrl.extend_from_slice(&server_message(
            2,
            5,
            0,
            0,
            16u32.to_be_bytes().to_vec(),
            128,
        ));
        media_ctrl.extend_from_slice(&server_message(
            2,
            4,
            0,
            0,
            vec![0, 6, 0x12, 0x34, 0x56, 0x78],
            128,
        ));
        {
            let (lock, cv) = &*state;
            let mut st = lock.lock().unwrap();
            st.data.extend(media_ctrl);
            cv.notify_all();
        }
        let mut saw = false;
        for _ in 0..400 {
            client.process_control_events().unwrap();
            let (_, pings, acks) = client.control_stats();
            if pings >= 1 && acks >= 1 {
                saw = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(saw, "stats={:?}", client.control_stats());
        let (msgs, pings, acks) = client.control_stats();
        assert_eq!(msgs, 2);
        assert_eq!(pings, 1);
        assert!(acks >= 1);

        client
            .write_tag(FLV_TAG_VIDEO, 0, &[0x17, 0x00, 0x00, 0x00, 0x00])
            .unwrap();
        client.close().unwrap();
        let transport = client.into_transport();
        let out_msgs = decode_output_messages(transport.output);
        assert!(out_msgs.iter().any(|m| {
            m.message_type_id == 4 && m.payload == vec![0, 7, 0x12, 0x34, 0x56, 0x78]
        }));
        assert!(out_msgs.iter().any(|m| m.message_type_id == 3));
        assert!(out_msgs.iter().any(|m| m.message_type_id == 9));
    }

    #[test]
    fn control_reader_inherits_csid3_header_from_command_phase() {
        let url = parse_rtmp_url("rtmp://127.0.0.1:1935/live/test").unwrap();
        let (transport, state) = SharedTransport::new();
        let mut client = RtmpClient::new(transport);
        preload_publish_responses(&state);
        let sid = client.connect_and_publish(&url).unwrap();
        assert_eq!(sid, 1);

        // El servidor ya envió fmt0 en csid3 durante los comandos (publish
        // responses); ahora envía fmt1 en el mismo csid3 heredando su header.
        let fmt1 = fmt1_message(3, 50, 4, &[0, 0, 0, 0, 0, 1], 128);
        {
            let (lock, cv) = &*state;
            let mut st = lock.lock().unwrap();
            st.data.extend(fmt1);
            cv.notify_all();
        }
        let mut saw = false;
        for _ in 0..400 {
            client.process_control_events().unwrap();
            if client.control_stats().0 >= 1 {
                saw = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(saw, "stats={:?}", client.control_stats());
        assert!(client.control_stats().0 >= 1);
        client
            .write_tag(FLV_TAG_VIDEO, 0, &[0x17, 0x00, 0x00, 0x00, 0x00])
            .unwrap();
        client.close().unwrap();
    }

    #[test]
    fn control_reader_ack_once_per_threshold_with_correct_seq_and_clean_close() {
        let url = parse_rtmp_url("rtmp://127.0.0.1:1935/live/test").unwrap();
        let (transport, state) = SharedTransport::new();
        let mut client = RtmpClient::new(transport);
        preload_publish_responses(&state);
        let sid = client.connect_and_publish(&url).unwrap();
        assert_eq!(sid, 1);

        // Window Acknowledgement Size=64: el propio mensaje ocupa 12+4=16 bytes.
        // 7 User Control Stream Begin (12+6=18 bytes c/u) dan bytes_read:
        // 16, 34, 52, 70 (ACK seq=70), 88, 106, 124, 142 (ACK seq=142).
        let mut ctrl = Vec::new();
        ctrl.extend_from_slice(&server_message(
            2,
            5,
            0,
            0,
            64u32.to_be_bytes().to_vec(),
            128,
        ));
        for _ in 0..7 {
            ctrl.extend_from_slice(&server_message(
                2,
                4,
                0,
                0,
                vec![0, 0, 0, 0, 0, 1],
                128,
            ));
        }
        {
            let (lock, cv) = &*state;
            let mut st = lock.lock().unwrap();
            st.data.extend(ctrl);
            cv.notify_all();
        }
        let mut saw = false;
        for _ in 0..400 {
            client.process_control_events().unwrap();
            let (_, _, acks) = client.control_stats();
            if acks >= 2 {
                saw = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(saw, "stats={:?}", client.control_stats());
        let (msgs, pings, acks) = client.control_stats();
        assert_eq!(msgs, 8);
        assert_eq!(pings, 0);
        assert_eq!(acks, 2);

        // El writer no se bloquea: puede emitir media y cerrar con join limpio.
        client
            .write_tag(FLV_TAG_VIDEO, 0, &[0x17, 0x00, 0x00, 0x00, 0x00])
            .unwrap();
        client.close().unwrap();
        let transport = client.into_transport();
        let out_msgs = decode_output_messages(transport.output);
        let ack_seqs: Vec<u32> = out_msgs
            .iter()
            .filter(|m| m.message_type_id == 3)
            .map(|m| {
                u32::from_be_bytes([
                    m.payload[0],
                    m.payload[1],
                    m.payload[2],
                    m.payload[3],
                ])
            })
            .collect();
        assert_eq!(ack_seqs, vec![70, 142]);
        assert!(out_msgs.iter().any(|m| m.message_type_id == 9));
    }

    #[test]
    fn control_reader_propagates_eof_during_media_and_joins_cleanly() {
        let url = parse_rtmp_url("rtmp://127.0.0.1:1935/live/test").unwrap();
        let (transport, state) = SharedTransport::new();
        let mut client = RtmpClient::new(transport);
        preload_publish_responses(&state);
        client.connect_and_publish(&url).unwrap();
        {
            let (lock, cv) = &*state;
            let mut st = lock.lock().unwrap();
            st.closed = true;
            cv.notify_all();
        }
        let mut err = None;
        for _ in 0..400 {
            match client.process_control_events() {
                Ok(()) => std::thread::sleep(std::time::Duration::from_millis(5)),
                Err(e) => {
                    err = Some(e);
                    break;
                }
            }
        }
        let e = err.expect("debe propagar EOF del lector de control");
        assert!(e.contains("EOF") || e.contains("cerró"), "{e}");
        assert!(client.close().is_err());
    }
}
