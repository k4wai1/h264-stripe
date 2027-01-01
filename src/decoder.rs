//! Decodificador H.264 externo con dos backends:
//!
//! * `ffmpeg` (compatibilidad base): se invoca el CLI de FFmpeg para decodificar
//!   a `rawvideo`/`yuv420p` por stdout, tal como hacía el proyecto antes de esta
//!   fase.
//! * `persistent` (`h264-stripe-dec`, binario estático musl con wrapper C mínimo
//!   sobre libavcodec): proceso persistente con protocolo binario versionado
//!   `HSD1`. Reutiliza el proceso entre chunks y loops de la MISMA geometría y
//!   formato; si cambia resolución o formato, el adaptador mata/reap el proceso
//!   anterior y arranca uno nuevo de forma controlada.
//!
//! # Protocolo `HSD1`
//!
//! Todos los enteros son little-endian. El decodificador escribe `HSD1` (4
//! bytes) por stdout al arrancar. Después, el adaptador envía comandos por
//! stdin y el decodificador responde por stdout con registros `A` (ack), `F`
//! (frame) o `E` (error).
//!
//! Comandos (stdin):
//!
//! * `C` + `u32 width` + `u32 height` + `u8 pix_fmt` + `u8 reserved(0)`:
//!   configura/reinicia el decodificador para `yuv420p` (`pix_fmt = 0`).
//!   Respuesta: `A`.
//! * `D` + `u8 flags` + `u32 len` + `len` bytes Annex B: alimenta un chunk
//!   H.264. Si `flags & 1` (`END_OF_CHUNK`), el decodificador hace flush del
//!   parser al terminar el chunk para emitir el último access unit completo,
//!   sin reiniciar el estado de referencia del códec. Respuesta: cero o más
//!   registros `F` seguidos de `A`.
//! * `F`: flush de parser y decodificador, emite frames pendientes y reinicia
//!   el estado del códec/parser conservando la configuración. Se usa entre
//!   pistas/loops. Respuesta: `F`* + `A`.
//! * `Q`: cierre limpio; el proceso termina con código 0 sin emitir más
//!   registros. EOF en stdin también termina limpiamente.
//!
//! Respuestas (stdout):
//!
//! * `A`: 1 byte, comando completado.
//! * `F` + `u32 width` + `u32 height` + `u8 pix_fmt` + `u8 reserved(0)` +
//!   `u32 len` + `len` bytes: un frame `yuv420p` empaquetado (Y, U, V). El
//!   payload se lee en streaming en un buffer reutilizable del adaptador.
//! * `E` + `u32 len` + `len` bytes UTF-8: error fatal; el proceso sale con
//!   código distinto de cero.
//!
//! Errores/EOF: cualquier respuesta desconocida, EOF prematuro, error del
//! proceso o callback de frame fallido provoca que el adaptador mate y reap el
//! proceso hijo y devuelva un `Err`. Un `E` se reporta con su mensaje. Un
//! cambio de geometría/formato en el SPS distinto de `C` es error fatal del
//! decodificador (no se promete persistencia entre pistas incompatibles).
//!
//! # Precedencia del binario
//!
//! `--decoder-bin` (CLI) > `H264_STRIPE_DEC` > `bin/h264-stripe-dec` si existe
//! > `ffmpeg`. El adaptador nunca escribe en `bin/` ni en el symlink local.

use crate::Result;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub const DECODER_ENV: &str = "H264_STRIPE_DEC";
pub const DEFAULT_DECODER_BIN: &str = "bin/h264-stripe-dec";
pub const FFMPEG_DECODER: &str = "ffmpeg";
pub const PROTOCOL_MAGIC: &[u8; 4] = b"HSD1";

pub const CMD_CONFIG: u8 = b'C';
pub const CMD_DATA: u8 = b'D';
pub const CMD_FLUSH: u8 = b'F';
pub const CMD_QUIT: u8 = b'Q';

pub const RESP_ACK: u8 = b'A';
pub const RESP_FRAME: u8 = b'F';
pub const RESP_ERROR: u8 = b'E';

pub const DATA_FLAG_END_OF_CHUNK: u8 = 0x01;
pub const PIX_FMT_YUV420P: u8 = 0;

/// Tamaño de la cabecera de un registro `F` sin el tag `F` inicial:
/// width(4) + height(4) + pix_fmt(1) + reserved(1) + len(4).
pub const FRAME_HEADER_LEN: usize = 14;
/// Tamaño de la cabecera de `C` sin el tag: width(4)+height(4)+pix(1)+reserved(1).
pub const CONFIG_PAYLOAD_LEN: usize = 10;
/// Tamaño de la cabecera de `D` sin el tag: flags(1)+len(4).
pub const DATA_HEADER_LEN: usize = 5;
const MAX_ERROR_LEN: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecoderBackend {
    /// CLI `ffmpeg` clásico: decodifica a rawvideo por stdout.
    Ffmpeg,
    /// Proceso persistente con protocolo `HSD1`.
    Persistent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoFormat {
    pub width: u32,
    pub height: u32,
    pub pix_fmt: u8,
}

impl VideoFormat {
    pub fn yuv420p(width: u32, height: u32) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(format!("geometría de vídeo inválida: {width}x{height}"));
        }
        if width % 2 != 0 || height % 2 != 0 {
            return Err(format!("geometría {width}x{height} no es par (yuv420p)"));
        }
        if width > 16384 || height > 16384 {
            return Err(format!("geometría {width}x{height} fuera de rango"));
        }
        Ok(VideoFormat { width, height, pix_fmt: PIX_FMT_YUV420P })
    }

    pub fn frame_size(self) -> usize {
        let y = self.width as usize * self.height as usize;
        let c = (self.width as usize / 2) * (self.height as usize / 2);
        y + 2 * c
    }
}

/// Resolución pura de la precedencia CLI > env > bin/h264-stripe-dec > ffmpeg.
pub fn resolve_decoder_bin_with(
    cli: Option<&Path>,
    env_value: Option<&str>,
    default_bin: &Path,
    default_exists: bool,
) -> PathBuf {
    if let Some(p) = cli {
        if !p.as_os_str().is_empty() {
            return p.to_path_buf();
        }
    }
    if let Some(v) = env_value {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    if default_exists {
        return default_bin.to_path_buf();
    }
    PathBuf::from(FFMPEG_DECODER)
}

pub fn resolve_decoder_bin(cli: Option<&Path>) -> PathBuf {
    let env = std::env::var(DECODER_ENV).ok();
    let default_bin = Path::new(DEFAULT_DECODER_BIN);
    resolve_decoder_bin_with(cli, env.as_deref(), default_bin, default_bin.is_file())
}

/// El backend legacy se selecciona solo cuando el binario resuelto es `ffmpeg`.
pub fn backend_for_path(path: &Path) -> DecoderBackend {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if name == FFMPEG_DECODER || name == "ffmpeg.exe" {
        DecoderBackend::Ffmpeg
    } else {
        DecoderBackend::Persistent
    }
}

pub fn encode_config(format: VideoFormat) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + CONFIG_PAYLOAD_LEN);
    out.push(CMD_CONFIG);
    out.extend_from_slice(&format.width.to_le_bytes());
    out.extend_from_slice(&format.height.to_le_bytes());
    out.push(format.pix_fmt);
    out.push(0);
    out
}

pub fn encode_data(flags: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + DATA_HEADER_LEN + payload.len());
    out.push(CMD_DATA);
    out.push(flags);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn encode_flush() -> [u8; 1] {
    [CMD_FLUSH]
}

pub fn encode_quit() -> [u8; 1] {
    [CMD_QUIT]
}

pub fn encode_frame_header(format: VideoFormat, payload_len: usize) -> [u8; FRAME_HEADER_LEN] {
    let mut h = [0u8; FRAME_HEADER_LEN];
    h[0..4].copy_from_slice(&format.width.to_le_bytes());
    h[4..8].copy_from_slice(&format.height.to_le_bytes());
    h[8] = format.pix_fmt;
    h[9] = 0;
    h[10..14].copy_from_slice(&(payload_len as u32).to_le_bytes());
    h
}

pub fn parse_frame_header(bytes: &[u8; FRAME_HEADER_LEN]) -> Result<(VideoFormat, usize)> {
    let width = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let height = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let pix_fmt = bytes[8];
    let reserved = bytes[9];
    let len = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as usize;
    if reserved != 0 {
        return Err(format!("protocolo decoder: reserved={reserved} != 0"));
    }
    let format = VideoFormat::yuv420p(width, height)?;
    if pix_fmt != PIX_FMT_YUV420P {
        return Err(format!("protocolo decoder: pix_fmt {pix_fmt} no soportado"));
    }
    Ok((format, len))
}

pub fn parse_data_header(bytes: &[u8; DATA_HEADER_LEN]) -> Result<(u8, usize)> {
    let flags = bytes[0];
    if flags & !DATA_FLAG_END_OF_CHUNK != 0 {
        return Err(format!("protocolo decoder: flags DATA inválidos 0x{flags:02x}"));
    }
    let len = u32::from_le_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]) as usize;
    Ok((flags, len))
}

pub fn format_change_requires_restart(active: Option<VideoFormat>, requested: VideoFormat) -> bool {
    active != Some(requested)
}

/// Proceso persistente `HSD1`. Mantiene el hijo vivo entre llamadas de la
/// misma geometría/formato; `configure` reinicia el proceso si cambia.
pub struct PersistentDecoder {
    path: PathBuf,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    stdout: Option<BufReader<ChildStdout>>,
    format: Option<VideoFormat>,
    frame_buf: Vec<u8>,
    spawns: u32,
    restarts: u32,
}

impl PersistentDecoder {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        PersistentDecoder {
            path: path.into(),
            child: None,
            stdin: None,
            stdout: None,
            format: None,
            frame_buf: Vec::new(),
            spawns: 0,
            restarts: 0,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn active_format(&self) -> Option<VideoFormat> {
        self.format
    }

    pub fn spawn_count(&self) -> u32 {
        self.spawns
    }

    pub fn restart_count(&self) -> u32 {
        self.restarts
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(|c| c.id())
    }

    /// Configura el formato activo. Si el proceso está vivo con el mismo
    /// formato lo reutiliza; si cambia geometría/formato lo reinicia.
    pub fn configure(&mut self, format: VideoFormat) -> Result<()> {
        if self.child.is_some() && !format_change_requires_restart(self.format, format) {
            return Ok(());
        }
        if self.child.is_some() {
            self.restarts += 1;
            self.abort_process();
        }
        self.start_process()?;
        let res = self.send_config(format);
        if let Err(e) = res {
            self.abort_process();
            return Err(e);
        }
        self.format = Some(format);
        Ok(())
    }

    fn start_process(&mut self) -> Result<()> {
        let mut child = Command::new(&self.path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("no se pudo ejecutar decoder {}: {e}", self.path.display()))?;
        let mut stdin = child.stdin.take().ok_or("decoder sin stdin")?;
        let stdout = child.stdout.take().ok_or("decoder sin stdout")?;
        let mut reader = BufReader::new(stdout);
        let mut magic = [0u8; 4];
        let magic_res = reader.read_exact(&mut magic);
        if let Err(e) = magic_res {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdin.write_all(&encode_quit());
            return Err(format!(
                "decoder {} no habló protocolo HSD1 (leyendo magic: {e})",
                self.path.display()
            ));
        }
        if &magic != PROTOCOL_MAGIC {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "decoder {} no habló protocolo HSD1 (magic {:?})",
                self.path.display(),
                magic
            ));
        }
        self.child = Some(child);
        self.stdin = Some(stdin);
        self.stdout = Some(reader);
        self.spawns += 1;
        Ok(())
    }

    fn send_config(&mut self, format: VideoFormat) -> Result<()> {
        let cmd = encode_config(format);
        self.write_all(&cmd, "config")?;
        self.read_ack("config")
    }

    fn write_all(&mut self, bytes: &[u8], what: &str) -> Result<()> {
        let stdin = self.stdin.as_mut().ok_or("decoder sin stdin")?;
        stdin
            .write_all(bytes)
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("escribiendo {what} a decoder {}: {e}", self.path.display()))
    }

    fn read_tag(&mut self) -> Result<u8> {
        let stdout = self.stdout.as_mut().ok_or("decoder sin stdout")?;
        let mut tag = [0u8; 1];
        match stdout.read_exact(&mut tag) {
            Ok(()) => Ok(tag[0]),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                Err(format!("EOF inesperado del decoder {}", self.path.display()))
            }
            Err(e) => Err(format!("leyendo respuesta del decoder {}: {e}", self.path.display())),
        }
    }

    fn read_error_payload(&mut self, tag: u8) -> Result<String> {
        if tag != RESP_ERROR {
            return Err(format!("respuesta inesperada 0x{tag:02x}"));
        }
        let mut len_buf = [0u8; 4];
        self.stdout
            .as_mut()
            .ok_or("decoder sin stdout")?
            .read_exact(&mut len_buf)
            .map_err(|e| format!("leyendo longitud de error del decoder: {e}"))?;
        let len = u32::from_le_bytes(len_buf) as usize;
        if len > MAX_ERROR_LEN {
            return Err(format!("error del decoder demasiado grande ({len} bytes)"));
        }
        let mut msg = vec![0u8; len];
        if len > 0 {
            self.stdout
                .as_mut()
                .ok_or("decoder sin stdout")?
                .read_exact(&mut msg)
                .map_err(|e| format!("leyendo mensaje de error del decoder: {e}"))?;
        }
        Ok(String::from_utf8_lossy(&msg).trim().to_string())
    }

    fn read_ack(&mut self, what: &str) -> Result<()> {
        let tag = self.read_tag()?;
        match tag {
            RESP_ACK => Ok(()),
            RESP_ERROR => {
                let msg = self.read_error_payload(tag)?;
                let _ = self.reap_after_error();
                Err(format!("decoder {}: {msg} ({what})", self.path.display()))
            }
            other => {
                let _ = self.reap_after_error();
                Err(format!(
                    "protocolo decoder: respuesta inesperada 0x{other:02x} en {what}"
                ))
            }
        }
    }

    fn read_frames_until_ack(
        &mut self,
        expected: VideoFormat,
        mut on_frame: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<usize> {
        let mut frames = 0usize;
        loop {
            let tag = self.read_tag()?;
            match tag {
                RESP_ACK => return Ok(frames),
                RESP_FRAME => {
                    let mut header = [0u8; FRAME_HEADER_LEN];
                    self.stdout
                        .as_mut()
                        .ok_or("decoder sin stdout")?
                        .read_exact(&mut header)
                        .map_err(|e| format!("leyendo cabecera de frame del decoder: {e}"))?;
                    let (format, len) = parse_frame_header(&header)?;
                    if format != expected {
                        return Err(format!(
                            "decoder devolvió frame {}x{} fmt={}, esperado {}x{} fmt={}",
                            format.width, format.height, format.pix_fmt,
                            expected.width, expected.height, expected.pix_fmt
                        ));
                    }
                    if len != expected.frame_size() {
                        return Err(format!(
                            "decoder devolvió payload de frame {len} bytes, esperado {}",
                            expected.frame_size()
                        ));
                    }
                    if self.frame_buf.len() != len {
                        self.frame_buf.resize(len, 0);
                    }
                    self.stdout
                        .as_mut()
                        .ok_or("decoder sin stdout")?
                        .read_exact(&mut self.frame_buf)
                        .map_err(|e| format!("leyendo frame del decoder: {e}"))?;
                    on_frame(&self.frame_buf)?;
                    frames += 1;
                }
                RESP_ERROR => {
                    let msg = self.read_error_payload(tag)?;
                    let _ = self.reap_after_error();
                    return Err(format!("decoder {}: {msg}", self.path.display()));
                }
                other => {
                    let _ = self.reap_after_error();
                    return Err(format!(
                        "protocolo decoder: tag inesperado 0x{other:02x}"
                    ));
                }
            }
        }
    }

    /// Envía un chunk Annex B y consume frames hasta el ACK.
    pub fn decode_data(
        &mut self,
        data: &[u8],
        flags: u8,
        on_frame: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<usize> {
        let format = self.format.ok_or("decoder sin configurar")?;
        if data.len() > u32::MAX as usize {
            return Err("chunk demasiado grande para protocolo decoder".into());
        }
        let mut header = [0u8; 1 + DATA_HEADER_LEN];
        header[0] = CMD_DATA;
        header[1] = flags;
        header[2..6].copy_from_slice(&(data.len() as u32).to_le_bytes());
        if let Err(e) = self.write_all(&header, "cabecera DATA") {
            self.abort_process();
            return Err(e);
        }
        if let Err(e) = self.write_all(data, "payload DATA") {
            self.abort_process();
            return Err(e);
        }
        match self.read_frames_until_ack(format, on_frame) {
            Ok(n) => Ok(n),
            Err(e) => {
                if self.child.is_some() {
                    self.abort_process();
                }
                Err(e)
            }
        }
    }

    /// Flush de pista: drena parser/decoder y reinicia su estado conservando
    /// el proceso y la configuración. Emite por callback cualquier frame
    /// pendiente antes del ACK.
    pub fn flush(&mut self, on_frame: impl FnMut(&[u8]) -> Result<()>) -> Result<usize> {
        let format = self.format.ok_or("decoder sin configurar")?;
        if let Err(e) = self.write_all(&encode_flush(), "FLUSH") {
            self.abort_process();
            return Err(e);
        }
        match self.read_frames_until_ack(format, on_frame) {
            Ok(n) => Ok(n),
            Err(e) => {
                if self.child.is_some() {
                    self.abort_process();
                }
                Err(e)
            }
        }
    }

    /// Cierre limpio: envía `Q`, cierra stdin y espera al hijo.
    pub fn close(&mut self) -> Result<()> {
        if self.child.is_none() {
            return Ok(());
        }
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(&encode_quit());
            let _ = stdin.flush();
        }
        self.stdout.take();
        let mut child = match self.child.take() {
            Some(c) => c,
            None => return Ok(()),
        };
        self.format = None;
        let status = child
            .wait()
            .map_err(|e| format!("esperando cierre del decoder {}: {e}", self.path.display()))?;
        if !status.success() {
            return Err(format!(
                "decoder {} terminó con estado {:?}",
                self.path.display(),
                status.code()
            ));
        }
        Ok(())
    }

    fn reap_after_error(&mut self) -> Result<()> {
        self.abort_process();
        Ok(())
    }

    fn abort_process(&mut self) {
        self.stdin.take();
        self.stdout.take();
        if let Some(mut child) = self.child.take() {
            match child.try_wait() {
                Ok(Some(_)) => {}
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
        self.format = None;
    }
}

impl Drop for PersistentDecoder {
    fn drop(&mut self) {
        self.abort_process();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt_720() -> VideoFormat {
        VideoFormat::yuv420p(1280, 720).unwrap()
    }

    #[test]
    fn resolver_precedence_cli_env_default_ffmpeg() {
        let default = Path::new("bin/h264-stripe-dec");
        let cli = Path::new("/cli/dec");
        assert_eq!(
            resolve_decoder_bin_with(Some(cli), Some("/env/dec"), default, true),
            PathBuf::from("/cli/dec")
        );
        assert_eq!(
            resolve_decoder_bin_with(None, Some("/env/dec"), default, true),
            PathBuf::from("/env/dec")
        );
        assert_eq!(
            resolve_decoder_bin_with(None, Some(""), default, true),
            PathBuf::from("bin/h264-stripe-dec")
        );
        assert_eq!(
            resolve_decoder_bin_with(None, None, default, true),
            PathBuf::from("bin/h264-stripe-dec")
        );
        assert_eq!(
            resolve_decoder_bin_with(None, None, default, false),
            PathBuf::from("ffmpeg")
        );
        assert_eq!(
            resolve_decoder_bin_with(None, Some(""), default, false),
            PathBuf::from("ffmpeg")
        );
    }

    #[test]
    fn backend_detection_keeps_ffmpeg_fallback() {
        assert_eq!(backend_for_path(Path::new("ffmpeg")), DecoderBackend::Ffmpeg);
        assert_eq!(backend_for_path(Path::new("/usr/bin/ffmpeg")), DecoderBackend::Ffmpeg);
        assert_eq!(
            backend_for_path(Path::new("benchmarks/work/exp_slim/ci-bin/h264-stripe-dec")),
            DecoderBackend::Persistent
        );
        assert_eq!(
            backend_for_path(Path::new("bin/h264-stripe-dec")),
            DecoderBackend::Persistent
        );
    }

    #[test]
    fn video_format_validates_even_and_computes_yuv420p_size() {
        let f = fmt_720();
        assert_eq!(f.frame_size(), 1280 * 720 * 3 / 2);
        let mid = VideoFormat::yuv420p(1280, 64).unwrap();
        assert_eq!(mid.frame_size(), 1280 * 64 * 3 / 2);
        assert!(VideoFormat::yuv420p(0, 720).is_err());
        assert!(VideoFormat::yuv420p(1281, 720).is_err());
        assert!(VideoFormat::yuv420p(1280, 721).is_err());
        assert!(VideoFormat::yuv420p(20000, 720).is_err());
    }

    #[test]
    fn config_data_and_frame_headers_are_wire_compatible() {
        let f = fmt_720();
        assert_eq!(
            encode_config(f),
            vec![
                b'C', 0x00, 0x05, 0x00, 0x00, 0xd0, 0x02, 0x00, 0x00, 0x00, 0x00
            ]
        );
        let data = encode_data(DATA_FLAG_END_OF_CHUNK, &[0, 0, 0, 1, 0x65]);
        assert_eq!(&data[..6], &[b'D', 1, 5, 0, 0, 0]);
        assert_eq!(&data[6..], &[0, 0, 0, 1, 0x65]);
        assert_eq!(encode_flush(), [b'F']);
        assert_eq!(encode_quit(), [b'Q']);

        let hdr = encode_frame_header(f, f.frame_size());
        assert_eq!(hdr.len(), FRAME_HEADER_LEN);
        let (parsed, len) = parse_frame_header(&hdr).unwrap();
        assert_eq!(parsed, f);
        assert_eq!(len, f.frame_size());
    }

    #[test]
    fn protocol_header_parsers_reject_invalid_values() {
        let mut hdr = encode_frame_header(fmt_720(), 100);
        hdr[9] = 1;
        assert!(parse_frame_header(&hdr).is_err());
        let mut hdr = encode_frame_header(fmt_720(), 100);
        hdr[8] = 1;
        assert!(parse_frame_header(&hdr).is_err());
        let mut hdr = encode_frame_header(fmt_720(), 100);
        hdr[0] = 1;
        assert!(parse_frame_header(&hdr).is_err());

        assert!(parse_data_header(&[0, 0, 0, 0, 0]).is_ok());
        assert!(parse_data_header(&[1, 4, 0, 0, 0]).is_ok());
        assert!(parse_data_header(&[2, 0, 0, 0, 0]).is_err());
        assert_eq!(parse_data_header(&[1, 0x78, 0x56, 0x34, 0x12]).unwrap(), (1, 0x12345678));
    }

    #[test]
    fn same_format_reuses_process_and_geometry_change_requires_restart() {
        let a = fmt_720();
        let b = VideoFormat::yuv420p(1920, 1080).unwrap();
        assert!(format_change_requires_restart(None, a));
        assert!(!format_change_requires_restart(Some(a), a));
        assert!(format_change_requires_restart(Some(a), b));
        assert!(format_change_requires_restart(Some(a), VideoFormat { pix_fmt: 1, ..a }));
    }
}
