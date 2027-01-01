use crate::bitstream::annex_b::parse_annex_b;
use crate::bitstream::pps::Pps;
use crate::bitstream::slice_header::{parse_slice_header, rewrite_slice, validate_pps_compatible, validate_sps_compatible, RewriteParams};
use crate::bitstream::sps::Sps;
use crate::decoder::{self, DecoderBackend, PersistentDecoder, VideoFormat, DATA_FLAG_END_OF_CHUNK};
use crate::encoder::{self, EncoderKind, X264EncodeConfig};
use crate::flv::{extract_sps_pps_nals, video_dts_ms, AudioSource, FlvMuxer, FlvTagSink, FlvWriter};
use crate::manifest::{FrameIdx, Manifest, StripeInfo, StripeRole};
use crate::overlay::{
    measure_text_bitmap, measure_text_fonts, paint_blink, paint_text_bitmap_clipped,
    paint_text_fonts, paint_text_with, FontRenderer, MarqueeState, Rand10Gen, Region, TextBg,
};
use crate::prepare::{extract_sps_pps, vcl_frame_spans};
use crate::rtmp::{connect_tcp, is_rtmp_url, parse_rtmp_url, PacingReport, Pacer};
use crate::Result;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditMode { Noop, Text, Blink }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuxEngine { Ffmpeg, Rust }

impl MuxEngine {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "ffmpeg" => Ok(Self::Ffmpeg),
            "rust" => Ok(Self::Rust),
            other => Err(format!("mux-engine inválido '{other}' (ffmpeg|rust)")),
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::Rust => "rust",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotArg {
    pub idx: u32,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotBoxArg {
    pub idx: u32,
    pub x: usize,
    pub w: usize,
}

/// Parsea `--slot <idx:texto>` dividiendo por el primer ':' (el texto puede contener ':').
pub fn parse_slot_arg(spec: &str) -> Result<SlotArg> {
    let (idx_s, text) = spec
        .split_once(':')
        .ok_or_else(|| format!("--slot inválido '{spec}': se espera idx:texto"))?;
    let idx = idx_s
        .trim()
        .parse::<u32>()
        .map_err(|_| format!("--slot idx inválido '{idx_s}'"))?;
    Ok(SlotArg { idx, text: text.to_string() })
}

/// Parsea `--slot-box <idx:x:w>`.
pub fn parse_slot_box_arg(spec: &str) -> Result<SlotBoxArg> {
    let parts: Vec<&str> = spec.split(':').collect();
    if parts.len() != 3 {
        return Err(format!("--slot-box inválido '{spec}': se espera idx:x:w"));
    }
    let idx = parts[0]
        .trim()
        .parse::<u32>()
        .map_err(|_| format!("--slot-box idx inválido '{}'", parts[0]))?;
    let x = parts[1]
        .trim()
        .parse::<usize>()
        .map_err(|_| format!("--slot-box x inválido '{}'", parts[1]))?;
    let w = parts[2]
        .trim()
        .parse::<usize>()
        .map_err(|_| format!("--slot-box w inválido '{}'", parts[2]))?;
    if w == 0 {
        return Err(format!("--slot-box idx {idx} inválido: w debe ser > 0"));
    }
    if x.checked_add(w).is_none() {
        return Err(format!("--slot-box idx {idx} inválido: x+w desborda"));
    }
    Ok(SlotBoxArg { idx, x, w })
}

/// Valida duplicados/idx inexistentes/caja fuera de rango y resuelve la caja
/// por defecto (`x=0, w=width`) para slots sin `--slot-box`.
pub fn resolve_slot_boxes(
    slots: &[SlotArg],
    boxes: &[SlotBoxArg],
    editable_slots: &[u32],
    width: usize,
) -> Result<Vec<SlotBoxArg>> {
    let mut seen_slots = std::collections::BTreeSet::new();
    for s in slots {
        if !seen_slots.insert(s.idx) {
            return Err(format!("--slot duplicado para idx {}", s.idx));
        }
        if !editable_slots.contains(&s.idx) {
            return Err(format!(
                "--slot idx {} inválido: no existe franja editable con ese slot",
                s.idx
            ));
        }
    }
    let mut box_map = std::collections::BTreeMap::new();
    for b in boxes {
        if box_map.contains_key(&b.idx) {
            return Err(format!("--slot-box duplicado para idx {}", b.idx));
        }
        if !editable_slots.contains(&b.idx) {
            return Err(format!(
                "--slot-box idx {} inválido: no existe franja editable con ese slot",
                b.idx
            ));
        }
        if b.w == 0 {
            return Err(format!("--slot-box idx {} inválido: w debe ser > 0", b.idx));
        }
        let end = b
            .x
            .checked_add(b.w)
            .ok_or_else(|| format!("--slot-box idx {} inválido: x+w desborda", b.idx))?;
        if end > width {
            return Err(format!(
                "--slot-box idx {} inválido: x+w={} fuera de ancho {} (YUV420p)",
                b.idx, end, width
            ));
        }
        box_map.insert(b.idx, *b);
    }
    let mut out = Vec::with_capacity(slots.len());
    for s in slots {
        let b = box_map
            .get(&s.idx)
            .copied()
            .unwrap_or(SlotBoxArg { idx: s.idx, x: 0, w: width });
        out.push(b);
    }
    Ok(out)
}

fn edits_enabled(opts: &SpliceOptions) -> bool {
    opts.mode != EditMode::Noop || !opts.slots.is_empty()
}

struct SlotRuntime {
    text_template: String,
    clip: Region,
    marquee: MarqueeState,
}

#[derive(Debug, Clone)]
pub struct SpliceOptions {
    pub asset_dir: PathBuf,
    pub out: String,
    pub mode: EditMode,
    pub region: Option<Region>,
    pub text: Option<String>,
    pub mux_audio: bool,
    pub mux_format: Option<String>,
    pub mux_engine: MuxEngine,
    pub audio_path: Option<PathBuf>,
    pub repeat_sps_pps_every_idr: bool,
    pub deblock_override: Option<u32>,
    pub chunk_frames: u32,
    pub keep_intermediate: bool,
    pub encoder: Option<EncoderKind>,
    pub x264_bin: Option<PathBuf>,
    pub text_bg: TextBg,
    pub text_outline: bool,
    pub loops: u32,
    pub dynamic_text: bool,
    pub telemetry: bool,
    pub mid_preset: Option<String>,
    pub mid_rc_lookahead: Option<u32>,
    pub decoder_bin: Option<PathBuf>,
    pub pacing: bool,
    pub rand_seed: Option<u64>,
    pub loop_audio: bool,
    pub fonts: Vec<PathBuf>,
    pub slots: Vec<SlotArg>,
    pub slot_boxes: Vec<SlotBoxArg>,
    pub marquee_hold_ms: u32,
    pub marquee_speed_px: u32,
}

impl SpliceOptions {
    pub fn noop(asset_dir: impl Into<PathBuf>, out: impl Into<String>) -> Self {
        SpliceOptions {
            asset_dir: asset_dir.into(), out: out.into(), mode: EditMode::Noop,
            region: None, text: None, mux_audio: false, mux_format: None,
            mux_engine: MuxEngine::Ffmpeg, audio_path: None,
            repeat_sps_pps_every_idr: true, deblock_override: None,
            chunk_frames: 48, keep_intermediate: false,
            encoder: None, x264_bin: None,
            text_bg: TextBg::Opaque, text_outline: false,
            loops: 1, dynamic_text: false, telemetry: false,
            mid_preset: None, mid_rc_lookahead: None, decoder_bin: None,
            pacing: true,
            rand_seed: None, loop_audio: false,
            fonts: Vec::new(), slots: Vec::new(), slot_boxes: Vec::new(),
            marquee_hold_ms: 3000, marquee_speed_px: 2,
        }
    }
}

/// Resuelve el preset y rc-lookahead efectivos para las franjas editables.
/// Sin override usa el preset del manifiesto y RC_LOOKAHEAD (40).
pub fn mid_tuning(m: &Manifest, opts: &SpliceOptions) -> Result<(String, u32)> {
    let preset = match opts.mid_preset.as_deref() {
        Some(p) => {
            encoder::validate_mid_preset(p)?;
            p.to_string()
        }
        None => m.preset.clone(),
    };
    let lookahead = opts.mid_rc_lookahead.unwrap_or(encoder::RC_LOOKAHEAD);
    Ok((preset, lookahead))
}

/// Calcula el valor CLI de `--chroma-qp-offset` para que el PPS que escribe x264
/// (offset CLI + ajuste automático por preset) coincida con el PPS unificado.
pub fn mid_chroma_qp_offset_cli(preset: &str, unified_pps: &Pps) -> Result<i32> {
    if unified_pps.chroma_qp_index_offset != unified_pps.second_chroma_qp_index_offset {
        return Err(format!(
            "PPS unificado incompatible: chroma_qp_index_offset={} != second_chroma_qp_index_offset={} (x264 escribe el mismo valor en ambos)",
            unified_pps.chroma_qp_index_offset, unified_pps.second_chroma_qp_index_offset
        ));
    }
    let target = unified_pps.chroma_qp_index_offset;
    if !(-12..=12).contains(&target) {
        return Err(format!("PPS unificado: chroma_qp_index_offset={target} fuera de rango x264 [-12,12]"));
    }
    let adjust = encoder::x264_preset_chroma_qp_adjust(preset)?;
    let cli = target - adjust;
    if !(-32..=32).contains(&cli) {
        return Err(format!("chroma-qp-offset CLI={cli} fuera de rango x264 [-32,32]"));
    }
    Ok(cli)
}

fn x264_config_for_stripe(
    m: &Manifest,
    opts: &SpliceOptions,
    width: usize,
    height: usize,
    unified_pps: &Pps,
    stripe_bitrate_kbps: Option<u32>,
) -> Result<X264EncodeConfig> {
    let (preset, rc_lookahead) = mid_tuning(m, opts)?;
    let chroma_qp_offset = mid_chroma_qp_offset_cli(&preset, unified_pps)?;
    let bitrate = stripe_bitrate_kbps.or(m.bitrate_kbps);
    Ok(X264EncodeConfig {
        width: width as u32, height: height as u32, fps: m.fps, gop: m.gop,
        level: m.level.clone(), preset,
        crf: if bitrate.is_some() { None } else { m.crf },
        bitrate_kbps: bitrate,
        deblock_idc: m.deblock_idc,
        strict_vertical_bounds: true, rc_lookahead, chroma_qp_offset,
    })
}

#[allow(dead_code)]
fn mid_x264_config(
    m: &Manifest,
    opts: &SpliceOptions,
    width: usize,
    height: usize,
    unified_pps: &Pps,
) -> Result<X264EncodeConfig> {
    x264_config_for_stripe(m, opts, width, height, unified_pps, None)
}

pub fn format_mmss(secs: u64) -> String {
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

pub fn expand_text_template_with_rand(
    template: &str,
    chunk: u64,
    loop_index: u64,
    time_secs: u64,
    rand10: Option<&str>,
) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(pos) = rest.find('{') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        if let Some(tail) = after.strip_prefix("{chunk}") {
            out.push_str(&chunk.to_string());
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("{loop}") {
            out.push_str(&loop_index.to_string());
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("{time}") {
            out.push_str(&format_mmss(time_secs));
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("{rand10}") {
            match rand10 {
                Some(r) => out.push_str(r),
                None => out.push_str("{rand10}"),
            }
            rest = tail;
        } else {
            out.push('{');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    out
}

pub fn expand_text_template(template: &str, chunk: u64, loop_index: u64, time_secs: u64) -> String {
    expand_text_template_with_rand(template, chunk, loop_index, time_secs, None)
}

pub fn render_chunk_text(
    template: &str,
    dynamic_text: bool,
    chunk: u64,
    loop_index: u64,
    time_secs: u64,
    rng: &mut Rand10Gen,
) -> String {
    let has_rand = template.contains("{rand10}");
    if !dynamic_text && !has_rand {
        return template.to_string();
    }
    if has_rand {
        let r = rng.next_rand10();
        expand_text_template_with_rand(template, chunk, loop_index, time_secs, Some(&r))
    } else {
        expand_text_template_with_rand(template, chunk, loop_index, time_secs, None)
    }
}

fn level_number(level: &str) -> Result<u32> {
    match level {
        "3.2" | "32" => Ok(32),
        "4.0" | "40" => Ok(40),
        other => other.parse::<u32>().map_err(|_| format!("level inválido en manifest: {other}")),
    }
}

fn x264_params_from_manifest(m: &Manifest, rc_lookahead: u32, chroma_qp_offset: i32) -> String {
    let mut p = format!(
        "keyint={}:min-keyint={}:scenecut=0:open-gop=0:bframes=0:ref=1:weightp=0:weightb=0:mbtree=0:slices=1:cabac=1:chroma-qp-offset={}:8x8dct=1:rc-lookahead={}",
        m.gop, m.gop, chroma_qp_offset, rc_lookahead
    );
    if m.deblock_idc == 1 { p.push_str(":no-deblock=1"); }
    else { p.push_str(":deblock=0,0"); }
    p
}

fn rate_args_for_stripe(m: &Manifest, stripe_bitrate_kbps: Option<u32>) -> Vec<String> {
    if let Some(kbps) = stripe_bitrate_kbps.or(m.bitrate_kbps) {
        vec!["-b:v".into(), format!("{kbps}k")]
    } else {
        vec!["-crf".into(), m.crf.unwrap_or(18.0).to_string()]
    }
}

fn load_piece_pps(data: &[u8], unified_sps: &Sps, unified_pps: &Pps, name: &str) -> Result<(Sps, Pps)> {
    let (sps, pps) = extract_sps_pps(data).map_err(|e| format!("{name}: {e}"))?;
    validate_sps_compatible(&sps, unified_sps).map_err(|e| format!("{name}: {e}"))?;
    validate_pps_compatible(&pps, unified_pps).map_err(|e| format!("{name}: {e}"))?;
    Ok((sps, pps))
}

fn slice_from_span(data: &[u8], idx: &FrameIdx) -> Result<Vec<u8>> {
    let start = idx.offset as usize;
    let len = idx.length as usize;
    let end = start.checked_add(len).ok_or("frame span overflow")?;
    if end > data.len() {
        return Err(format!("frame span {start}..{end} fuera de archivo ({})", data.len()));
    }
    let slice = &data[start..end];
    let nals = parse_annex_b(slice)?;
    for n in &nals {
        let t = n.nal_type(slice);
        if t == 1 || t == 5 {
            return Ok(n.payload(slice).to_vec());
        }
    }
    Err(format!("span sin NAL VCL en offset {start}"))
}

/// Calcula el rango de bytes `[start, end)` de un chunk que cubre exactamente
/// los frames VCL `[start_frame, start_frame + count)` de un archivo de franja.
fn mid_chunk_byte_range(
    frames: &[FrameIdx],
    data_len: usize,
    start_frame: usize,
    count: usize,
) -> Result<(usize, usize)> {
    if count == 0 {
        return Err("chunk de frames vacío".into());
    }
    let end_frame = start_frame
        .checked_add(count)
        .ok_or("mid_chunk_byte_range: overflow de frames")?;
    if end_frame > frames.len() {
        return Err(format!(
            "mid_chunk_byte_range: frames {start_frame}..{end_frame} fuera de {}",
            frames.len()
        ));
    }
    let start = if start_frame == 0 {
        0
    } else {
        let prev = &frames[start_frame - 1];
        let prev_off = prev.offset as usize;
        let prev_len = prev.length as usize;
        prev_off
            .checked_add(prev_len)
            .ok_or("mid_chunk_byte_range: overflow span previo")?
    };
    let last = &frames[end_frame - 1];
    let last_off = last.offset as usize;
    let last_len = last.length as usize;
    let last_end = last_off
        .checked_add(last_len)
        .ok_or("mid_chunk_byte_range: overflow span final")?;
    let end = if end_frame == frames.len() { data_len } else { last_end };
    if start > end || end > data_len || last_end > data_len {
        return Err(format!(
            "mid_chunk_byte_range: rango {start}..{end} inválido para data_len={data_len}"
        ));
    }
    Ok((start, end))
}

/// Fuente por franja que solo lee de disco el rango de bytes del chunk actual.
/// No mantiene el archivo completo en RAM.
struct StripeSource {
    path: PathBuf,
    frames: Vec<FrameIdx>,
    file_len: usize,
    file: File,
    sps: Sps,
    pps: Pps,
}

impl StripeSource {
    fn new(
        asset_dir: &Path,
        m: &Manifest,
        st: &StripeInfo,
        unified_sps: &Sps,
        unified_pps: &Pps,
    ) -> Result<Self> {
        let path = asset_dir.join(&st.file);
        let mut file = File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let file_len_u64 = file.metadata().map_err(|e| format!("{}: {e}", path.display()))?.len();
        let file_len = usize::try_from(file_len_u64).map_err(|_| format!("{}: archivo demasiado grande", path.display()))?;
        let frames = m.frames_for_stripe(&st.id)?;
        if frames.len() != m.frame_count as usize {
            return Err(format!("{}: frames {} != manifest {}", st.id, frames.len(), m.frame_count));
        }
        let mut prev = 0usize;
        for (i, fr) in frames.iter().enumerate() {
            let off = fr.offset as usize;
            let len = fr.length as usize;
            let end = off.checked_add(len).ok_or_else(|| format!("{}: frame span overflow", st.id))?;
            if off < prev || end > file_len {
                return Err(format!("{}: frame {i} span {off}..{end} inválido (len={file_len})", st.id));
            }
            prev = end;
        }
        // Cabecera inicial (SPS/PPS) sin cargar el archivo completo.
        let header_len = file_len.min(1 << 16);
        let mut header = vec![0u8; header_len];
        file.seek(SeekFrom::Start(0)).map_err(|e| format!("{}: seek: {e}", path.display()))?;
        file.read_exact(&mut header).map_err(|e| format!("{}: leyendo cabecera: {e}", path.display()))?;
        let (sps, pps) = load_piece_pps(&header, unified_sps, unified_pps, &st.file)?;
        Ok(StripeSource { path, frames, file_len, file, sps, pps })
    }

    fn read_chunk(&mut self, start_frame: usize, count: usize) -> Result<(Vec<u8>, usize)> {
        let (start, end) = mid_chunk_byte_range(&self.frames, self.file_len, start_frame, count)?;
        let len = end - start;
        let mut buf = vec![0u8; len];
        self.file
            .seek(SeekFrom::Start(start as u64))
            .map_err(|e| format!("{}: seek: {e}", self.path.display()))?;
        self.file
            .read_exact(&mut buf)
            .map_err(|e| format!("{}: leyendo chunk {start}..{end}: {e}", self.path.display()))?;
        Ok((buf, start))
    }
}

/// Decodificador persistente HSD1 de una franja editable. Lee cada chunk de
/// disco y reutiliza el mismo proceso entre chunks y loops.
struct PersistentStripeDec {
    dec: PersistentDecoder,
    src: StripeSource,
    format: VideoFormat,
    next_frame: usize,
}

impl PersistentStripeDec {
    fn new(src: StripeSource, format: VideoFormat, decoder_bin: &Path) -> Result<Self> {
        let mut dec = PersistentDecoder::new(decoder_bin);
        dec.configure(format)?;
        Ok(PersistentStripeDec { dec, src, format, next_frame: 0 })
    }

    fn pid(&self) -> Option<u32> {
        self.dec.pid()
    }

    fn read_chunk(&mut self, count: usize, out: &mut [u8]) -> Result<usize> {
        if self.next_frame >= self.src.frames.len() {
            return Ok(0);
        }
        let start_frame = self.next_frame;
        let count = count.min(self.src.frames.len() - start_frame);
        let frame_size = self.format.frame_size();
        let needed = count * frame_size;
        if out.len() < needed {
            return Err(format!("buffer de chunk insuficiente: {} < {needed}", out.len()));
        }
        let (chunk, _) = self.src.read_chunk(start_frame, count)?;
        let fi = std::cell::Cell::new(0usize);
        let mut sink = |frame: &[u8]| -> Result<()> {
            let idx = fi.get();
            if idx >= count {
                return Err(format!("decoder devolvió frame extra en chunk (esperados {count})"));
            }
            if frame.len() != frame_size {
                return Err(format!("frame decodificado {} bytes != {frame_size}", frame.len()));
            }
            out[idx * frame_size..(idx + 1) * frame_size].copy_from_slice(frame);
            fi.set(idx + 1);
            Ok(())
        };
        let got = self.dec.decode_data(&chunk, DATA_FLAG_END_OF_CHUNK, &mut sink)?;
        if got != count || fi.get() != count {
            return Err(format!(
                "decoder devolvió {got}/{} frames en chunk, esperados {count} (bf=0 sin flush por chunk)",
                fi.get()
            ));
        }
        self.next_frame += count;
        Ok(needed)
    }

    fn rewind_loop(&mut self) {
        self.next_frame = 0;
    }

    fn finish_track(&mut self) -> Result<()> {
        self.dec
            .flush(|_frame| Err("decoder devolvió frame extra en FLUSH de fin de pista".to_string()))?;
        self.next_frame = 0;
        Ok(())
    }

    fn close(&mut self) -> Result<()> {
        self.dec.close()
    }
}

/// Fallback legacy FFmpeg por franja editable (solo si el binario resuelto es
/// `ffmpeg`). Un proceso por editable y loop, lectura secuencial por stdout.
struct FfmpegStripeDec {
    child: Child,
    out: ChildStdout,
}

impl FfmpegStripeDec {
    fn spawn(path: &Path) -> Result<Self> {
        let mut child = Command::new("ffmpeg")
            .args(["-v", "error", "-i", path.to_str().ok_or("editable path no UTF-8")?,
                   "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"])
            .stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()
            .map_err(|e| format!("ffmpeg decode {}: {e}", path.display()))?;
        let out = child.stdout.take().ok_or("ffmpeg decode sin stdout")?;
        Ok(FfmpegStripeDec { child, out })
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn read_exact_chunk(&mut self, buf: &mut [u8]) -> Result<()> {
        let mut got = 0usize;
        while got < buf.len() {
            let n = self.out.read(&mut buf[got..]).map_err(|e| format!("leyendo raw editable: {e}"))?;
            if n == 0 { break; }
            got += n;
        }
        if got != buf.len() {
            return Err(format!("raw editable incompleto: {got} != {}", buf.len()));
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        let mut extra = [0u8; 1];
        let n = self.out.read(&mut extra).map_err(|e| format!("leyendo fin raw editable: {e}"))?;
        if n != 0 {
            return Err("decoder editable devolvió frames extra".into());
        }
        let st = self.child.wait().map_err(|e| format!("esperando decoder editable: {e}"))?;
        if !st.success() {
            return Err(format!("decoder editable falló: {:?}", st.code()));
        }
        Ok(())
    }
}

impl Drop for FfmpegStripeDec {
    fn drop(&mut self) {
        match self.child.try_wait() {
            Ok(Some(_)) => {}
            _ => {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }
}

struct ChunkPiece {
    id: String,
    first_mb: u32,
    data: Vec<u8>,
    sps: Sps,
    pps: Pps,
    spans: Vec<(usize, usize, bool)>,
}

fn validate_chunk_spans(id: &str, spans: &[(usize, usize, bool)], asset_frame_start: usize, count: usize, gop: u32) -> Result<()> {
    if spans.len() != count {
        return Err(format!("{id}: chunk con {} frames VCL != {count} esperados", spans.len()));
    }
    for (i, (_, _, key)) in spans.iter().enumerate() {
        let global = asset_frame_start + i;
        let expect = global % gop as usize == 0;
        if *key != expect {
            return Err(format!("{id}: frame {global} key={key} esperado {expect}"));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn assemble_stream_chunk(
    pieces: &[ChunkPiece],
    m: &Manifest,
    unified_sps: &Sps,
    unified_pps: &Pps,
    uni_data: &[u8],
    repeat_sps_pps: bool,
    header_written: &mut bool,
    deblock_idc: u32,
    max_frame_num: u32,
    asset_frame_start: usize,
    chunk_count: usize,
    loop_idx: u64,
    gops_per_asset: u64,
) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    for local in 0..chunk_count {
        let global = asset_frame_start + local;
        let expect_idr = global % m.gop as usize == 0;
        for p in pieces {
            let key = p.spans[local].2;
            if key != expect_idr {
                return Err(format!("frame {global}: patrón key inconsistente ({} key={key} esperado {expect_idr})", p.id));
            }
        }
        struct Prep { piece_idx: usize, parsed: crate::bitstream::slice_header::ParsedSlice }
        let mut preps = Vec::new();
        for (pi, p) in pieces.iter().enumerate() {
            let (off, len, _key) = p.spans[local];
            let fidx = FrameIdx { offset: off as u64, length: len as u64, key: false };
            let nal = slice_from_span(&p.data, &fidx)?;
            let parsed = parse_slice_header(&nal, &p.sps, &p.pps)
                .map_err(|e| format!("{} frame {global}: {e}", p.id))?;
            if parsed.is_idr != expect_idr {
                return Err(format!("{} frame {global}: IDR={} esperado {}", p.id, parsed.is_idr, expect_idr));
            }
            if parsed.header.first_mb_in_slice != 0 {
                return Err(format!("{} frame {global}: first_mb pieza {} != 0", p.id, parsed.header.first_mb_in_slice));
            }
            preps.push(Prep { piece_idx: pi, parsed });
        }
        let canonical_poc = preps.iter().find_map(|x| x.parsed.header.pic_order_cnt_lsb);
        if let Some(poc) = canonical_poc {
            for x in &preps {
                if let Some(v) = x.parsed.header.pic_order_cnt_lsb {
                    if v != poc {
                        return Err(format!("frame {global}: pic_order_cnt_lsb difiere entre franjas ({v} vs {poc})"));
                    }
                }
            }
        }
        if expect_idr && (repeat_sps_pps || !*header_written) {
            output.extend_from_slice(uni_data);
            *header_written = true;
        }
        let frame_num = (global % m.gop as usize) as u32 % max_frame_num;
        let gop_global = loop_idx * gops_per_asset + (global / m.gop as usize) as u64;
        let idr_pic_id = if expect_idr { Some((gop_global % 65536) as u32) } else { None };
        for prep in preps {
            let p = &pieces[prep.piece_idx];
            let rewritten = rewrite_slice(
                &prep.parsed, &p.sps, &p.pps, unified_sps, unified_pps,
                &RewriteParams {
                    first_mb_in_slice: p.first_mb,
                    frame_num,
                    idr_pic_id,
                    pic_order_cnt_lsb: canonical_poc,
                    deblock_idc,
                },
            ).map_err(|e| format!("{} frame {global}: {e}", p.id))?;
            output.extend_from_slice(&[0, 0, 0, 1]);
            output.extend_from_slice(&rewritten);
        }
    }
    Ok(output)
}

#[allow(clippy::too_many_arguments)]
fn encode_edit_chunk_ffmpeg(
    raw: &[u8],
    m: &Manifest,
    width: usize,
    height: usize,
    out_path: &Path,
    mid_preset: &str,
    mid_rc_lookahead: u32,
    chroma_qp_offset: i32,
    stripe_bitrate_kbps: Option<u32>,
) -> Result<()> {
    let mut enc = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "yuv420p",
               "-s", &format!("{width}x{height}"), "-framerate", &m.fps.to_string(), "-i", "pipe:0",
               "-an", "-c:v", "libx264", "-preset", mid_preset, "-profile:v", "high",
               "-level:v", &level_number(&m.level)?.to_string(), "-threads", "1"])
        .args(rate_args_for_stripe(m, stripe_bitrate_kbps))
        .args(["-pix_fmt", "yuv420p", "-x264-params", &x264_params_from_manifest(m, mid_rc_lookahead, chroma_qp_offset),
               "-f", "h264", out_path.to_str().ok_or("chunk path no UTF-8")?])
        .stdin(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| format!("ffmpeg encode editable: {e}"))?;
    let write_res = {
        let mut sin = enc.stdin.take().ok_or("encoder sin stdin")?;
        sin.write_all(raw)
    };
    let out = enc.wait_with_output().map_err(|e| format!("esperando encoder editable: {e}"))?;
    if !out.status.success() {
        return Err(format!("encoder editable falló: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    if let Err(e) = write_res {
        return Err(format!("escribiendo encoder editable: {e}"));
    }
    Ok(())
}

fn validate_rust_flv_options(opts: &SpliceOptions) -> Result<()> {
    if opts.out == "-" {
        return Err("--mux-engine rust no es compatible con --out -".into());
    }
    if is_rtmp_url(&opts.out) {
        let _url = parse_rtmp_url(&opts.out)?;
        if let Some(fmt) = opts.mux_format.as_deref() {
            if fmt != "flv" {
                return Err(format!("--mux-engine rust con RTMP solo soporta FLV (mux-format '{fmt}' no soportado)"));
            }
        }
    } else if let Some(fmt) = opts.mux_format.as_deref() {
        if fmt != "flv" {
            return Err(format!("--mux-engine rust solo soporta FLV (mux-format '{fmt}' no soportado)"));
        }
    } else {
        let ext = Path::new(&opts.out).extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
        if ext != "flv" {
            return Err("--mux-engine rust requiere salida .flv, URL rtmp:// o --mux-format flv".into());
        }
    }
    if let Some(path) = &opts.audio_path {
        if !path.is_file() {
            return Err(format!("--audio: no existe {}", path.display()));
        }
    } else if opts.mux_audio {
        let audio = opts.asset_dir.join("audio.aac");
        if !audio.is_file() {
            return Err("--mux-audio: falta audio.aac".into());
        }
    } else if opts.loop_audio {
        return Err("--loop-audio requiere --audio <archivo.aac> o --mux-audio".into());
    }
    Ok(())
}

fn mux_ffmpeg_output(video_h264: &Path, audio: Option<&Path>, out: &str, fmt: &str, m: &Manifest) -> Result<()> {
    let p = Path::new(out);
    if let Some(parent) = p.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("creando dir: {e}"))?;
        }
    }
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y", "-framerate", &m.fps.to_string(), "-f", "h264", "-i",
              video_h264.to_str().ok_or("video tmp no UTF-8")?]);
    if let Some(audio) = audio {
        cmd.args(["-i", audio.to_str().ok_or("audio no UTF-8")?]);
        cmd.args(["-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy", "-c:a", "copy"]);
    } else {
        cmd.args(["-map", "0:v:0", "-c:v", "copy"]);
    }
    if fmt == "mp4" { cmd.args(["-movflags", "+faststart"]); }
    cmd.args(["-f", fmt, p.to_str().ok_or("out no UTF-8")?]);
    let res = cmd.output().map_err(|e| format!("ffmpeg mux: {e}"))?;
    if !res.status.success() {
        return Err(format!("ffmpeg mux falló: {}", String::from_utf8_lossy(&res.stderr).trim()));
    }
    Ok(())
}

fn mux_format_for(out: &str, explicit: Option<&str>) -> Option<String> {
    if let Some(fmt) = explicit {
        return Some(fmt.to_string());
    }
    let ext = Path::new(out).extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    match ext.as_str() {
        "mp4" | "m4v" => Some("mp4".into()),
        "flv" => Some("flv".into()),
        "ts" | "mpegts" => Some("mpegts".into()),
        _ => None,
    }
}

fn streaming_splice(
    opts: &SpliceOptions,
    m: &Manifest,
    unified_sps: &Sps,
    unified_pps: &Pps,
    uni_data: &[u8],
    manifest_encoder: EncoderKind,
    x264_bin: Option<&Path>,
    decoder_bin: &Path,
    decoder_backend: DecoderBackend,
) -> Result<()> {
    if opts.loops == 0 { return Err("--loop debe ser > 0".into()); }
    if opts.chunk_frames == 0 || opts.chunk_frames % m.gop != 0 {
        return Err(format!("--chunk-frames={} debe ser múltiplo de GOP {}", opts.chunk_frames, m.gop));
    }
    if m.frame_count == 0 { return Err("manifest sin frames".into()); }
    m.validate_stripes()?;
    let chunk_frames = opts.chunk_frames as usize;
    let deblock_idc = opts.deblock_override.unwrap_or(m.deblock_idc);
    if deblock_idc != 1 && deblock_idc != 2 { return Err("deblock idc debe ser 1 o 2".into()); }
    let max_frame_num = unified_sps.max_frame_num();
    let gops_per_asset = ((m.frame_count + m.gop - 1) / m.gop) as u64;
    let (mid_preset, mid_rc_lookahead) = mid_tuning(m, opts)?;
    let chroma_qp_offset = mid_chroma_qp_offset_cli(&mid_preset, unified_pps)?;

    let stripes_meta: Vec<StripeInfo> = m.stripes.clone();
    let mut sources: Vec<Option<StripeSource>> = Vec::with_capacity(stripes_meta.len());
    for st in &stripes_meta {
        sources.push(Some(StripeSource::new(&opts.asset_dir, m, st, unified_sps, unified_pps)?));
    }
    let edit_stripes: Vec<usize> = stripes_meta.iter().enumerate()
        .filter(|(_, s)| s.role == StripeRole::Editable)
        .map(|(i, _)| i)
        .collect();
    if edits_enabled(opts) && edit_stripes.is_empty() {
        return Err("manifest sin franjas editables para el modo solicitado".into());
    }
    let mut edit_idx_for_stripe: Vec<Option<usize>> = vec![None; stripes_meta.len()];
    for (ei, &si) in edit_stripes.iter().enumerate() {
        edit_idx_for_stripe[si] = Some(ei);
    }
    let width = m.logical_w as usize;
    let edit_geoms: Vec<(usize, usize, usize)> = edit_stripes.iter().map(|&si| {
        let st = &stripes_meta[si];
        let height = st.visible_h as usize;
        if width % 2 != 0 || height % 2 != 0 {
            return Err(format!("editable {} {width}x{height} no es par (YUV420p)", st.id));
        }
        let frame_size = width.checked_mul(height).and_then(|v| v.checked_mul(3)).map(|v| v / 2)
            .ok_or("frame_size editable desborda")?;
        Ok((width, height, frame_size))
    }).collect::<Result<Vec<_>>>()?;
    let slots_mode = !opts.slots.is_empty();
    let legacy_edit = opts.mode != EditMode::Noop && !slots_mode;
    let mut slot_runtimes: Vec<Option<SlotRuntime>> = (0..edit_stripes.len()).map(|_| None).collect();
    let mut active_edits: Vec<bool> = vec![legacy_edit; edit_stripes.len()];
    if slots_mode {
        let mut editable_slots: Vec<u32> = Vec::with_capacity(edit_stripes.len());
        for (ord, &si) in edit_stripes.iter().enumerate() {
            let st = &stripes_meta[si];
            let slot = if m.schema_version >= 2 {
                st.slot.ok_or_else(|| {
                    format!("franja editable {} sin campo slot en manifest v2", st.id)
                })?
            } else {
                ord as u32
            };
            editable_slots.push(slot);
        }
        for i in 0..editable_slots.len() {
            for j in (i + 1)..editable_slots.len() {
                if editable_slots[i] == editable_slots[j] {
                    return Err(format!(
                        "manifest: slot {} duplicado entre franjas editables",
                        editable_slots[i]
                    ));
                }
            }
        }
        let resolved_boxes = resolve_slot_boxes(&opts.slots, &opts.slot_boxes, &editable_slots, width)?;
        for (ei, &slot) in editable_slots.iter().enumerate() {
            let Some(arg) = opts.slots.iter().find(|s| s.idx == slot) else { continue };
            let Some(b) = resolved_boxes.iter().find(|b| b.idx == slot).copied() else { continue };
            let (w, h, _) = edit_geoms[ei];
            let clip = Region { x: b.x, y: 0, w: b.w, h };
            clip.validate(w, h).map_err(|e| {
                format!("--slot-box idx {slot}: {e} (geometría YUV420p {w}x{h})")
            })?;
            slot_runtimes[ei] = Some(SlotRuntime {
                text_template: arg.text.clone(),
                clip,
                marquee: MarqueeState::from_ms(opts.marquee_hold_ms, opts.marquee_speed_px, m.fps),
            });
            active_edits[ei] = true;
        }
    }
    let region = if legacy_edit {
        let r = opts.region.ok_or("modo de edición requiere --region")?;
        for (ei, &si) in edit_stripes.iter().enumerate() {
            let (w, h, _) = edit_geoms[ei];
            r.validate(w, h).map_err(|e| format!("editable {}: {e}", stripes_meta[si].id))?;
        }
        Some(r)
    } else { None };
    let max_raw_bytes = edit_geoms.iter().map(|(_, _, fs)| *fs).max().unwrap_or(0) * chunk_frames;
    let mut raw_buf = vec![0u8; max_raw_bytes];

    let template = opts.text.clone().unwrap_or_else(|| "h264-stripe".into());
    let template_has_rand = template.contains("{rand10}");
    let legacy_marquee = MarqueeState::from_ms(opts.marquee_hold_ms, opts.marquee_speed_px, m.fps);
    let mut font_renderer: Option<FontRenderer> = if opts.fonts.is_empty() {
        None
    } else {
        Some(FontRenderer::from_paths(&opts.fonts)?)
    };
    let mut rand_rng = match opts.rand_seed {
        Some(seed) => Rand10Gen::new(seed),
        None => Rand10Gen::from_clock_and_pid(),
    };

    let tmp = std::env::temp_dir().join(format!("h264-stripe-stream-{}-{}", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| format!("tmp streaming: {e}"))?;

    let rust_flv = opts.mux_engine == MuxEngine::Rust;
    let rust_rtmp = rust_flv && is_rtmp_url(&opts.out);
    let mut flv_muxer: Option<FlvMuxer<Box<dyn FlvTagSink>>> = None;
    let mut sink: Option<Box<dyn Write>> = None;
    let mut container_fmt: Option<String> = None;
    let mut container_audio: Option<PathBuf> = None;
    let mut tmp_video_path: Option<PathBuf> = None;
    if rust_flv {
        let audio_path = opts.audio_path.clone().or_else(|| {
            if opts.mux_audio { Some(opts.asset_dir.join("audio.aac")) } else { None }
        });
        let audio_reader: Option<Box<dyn AudioSource>> = match audio_path {
            Some(path) => {
                let f = fs::File::open(&path).map_err(|e| format!("audio {}: {e}", path.display()))?;
                Some(Box::new(std::io::BufReader::new(f)))
            }
            None => None,
        };
        let (sps_nal, pps_nal) = extract_sps_pps_nals(uni_data)?;
        let out_sink: Box<dyn FlvTagSink> = if rust_rtmp {
            let url = parse_rtmp_url(&opts.out)?;
            let client = connect_tcp(&url)?;
            Box::new(client)
        } else {
            let p = Path::new(&opts.out);
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|e| format!("creando dir: {e}"))?;
                }
            }
            let file = fs::File::create(p).map_err(|e| format!("creando {}: {e}", p.display()))?;
            Box::new(FlvWriter::new(Box::new(file) as Box<dyn Write>))
        };
        let muxer = FlvMuxer::with_sink_loop_audio(
            out_sink,
            unified_sps.clone(),
            unified_pps.clone(),
            sps_nal,
            pps_nal,
            m.fps,
            audio_reader,
            opts.loop_audio,
        )?;
        flv_muxer = Some(muxer);
    } else if opts.out == "-" {
        if opts.mux_audio { return Err("--mux-audio no es compatible con --out -".into()); }
        if opts.audio_path.is_some() { return Err("--audio no es compatible con --out -".into()); }
        sink = Some(Box::new(std::io::stdout()));
    } else {
        let fmt = mux_format_for(&opts.out, opts.mux_format.as_deref());
        let audio_requested = opts.mux_audio || opts.audio_path.is_some();
        let audio = if audio_requested {
            let p = opts.audio_path.clone().unwrap_or_else(|| opts.asset_dir.join("audio.aac"));
            if !p.is_file() {
                let _ = fs::remove_dir_all(&tmp);
                if opts.mux_audio && opts.audio_path.is_none() {
                    return Err("--mux-audio: falta audio.aac".into());
                }
                return Err(format!("--audio: no existe {}", p.display()));
            }
            Some(p)
        } else { None };
        if let Some(fmt) = fmt {
            let vp = tmp.join("video_stream.h264");
            let file = fs::File::create(&vp).map_err(|e| format!("creando {}: {e}", vp.display()))?;
            sink = Some(Box::new(file));
            container_fmt = Some(fmt);
            container_audio = audio;
            tmp_video_path = Some(vp);
        } else {
            let p = Path::new(&opts.out);
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|e| format!("creando dir: {e}"))?;
                }
            }
            let file = fs::File::create(p).map_err(|e| format!("creando {}: {e}", p.display()))?;
            sink = Some(Box::new(file));
        }
    }
    let pacer_opt = if rust_rtmp {
        Some(Pacer::new(opts.pacing, m.fps, opts.chunk_frames)?)
    } else {
        None
    };

    let chunks: Vec<(usize, usize)> = {
        let mut v = Vec::new();
        let mut start = 0usize;
        while start < m.frame_count as usize {
            let count = chunk_frames.min(m.frame_count as usize - start);
            v.push((start, count));
            start += count;
        }
        v
    };

    // Un proceso persistente HSD1 independiente por cada franja editable.
    let mut persistent_decs: Vec<Option<PersistentStripeDec>> = Vec::with_capacity(edit_stripes.len());
    for (ei, &si) in edit_stripes.iter().enumerate() {
        if active_edits[ei] && decoder_backend == DecoderBackend::Persistent {
            let src = sources[si].take().ok_or_else(|| format!("fuente editable {} no disponible", stripes_meta[si].id))?;
            let (w, h, _) = edit_geoms[ei];
            let format = VideoFormat::yuv420p(w as u32, h as u32)?;
            persistent_decs.push(Some(PersistentStripeDec::new(src, format, decoder_bin)?));
        } else {
            persistent_decs.push(None);
        }
    }

    let mut first_sps_by_stripe: Vec<Option<Sps>> = vec![None; stripes_meta.len()];
    let mut first_pps_by_stripe: Vec<Option<Pps>> = vec![None; stripes_meta.len()];
    let mut header_written = false;
    let mut global_chunk_index = 0u64;
    let loops = opts.loops as u64;
    let mut stopped_early = false;

    for loop_idx in 0..loops {
        let mut ffmpeg_decs: Vec<Option<FfmpegStripeDec>> = Vec::with_capacity(edit_stripes.len());
        for (ei, &si) in edit_stripes.iter().enumerate() {
            if active_edits[ei] && decoder_backend == DecoderBackend::Ffmpeg {
                let path = opts.asset_dir.join(&stripes_meta[si].file);
                ffmpeg_decs.push(Some(FfmpegStripeDec::spawn(&path)?));
            } else {
                ffmpeg_decs.push(None);
            }
        }
        let mut frames_read_per_edit = vec![0usize; edit_stripes.len()];

        for &(asset_frame_start, chunk_count) in &chunks {
            let t_chunk = Instant::now();
            let mut x264_rss_kb = 0u64;
            let text = if legacy_edit {
                if opts.dynamic_text || template_has_rand {
                    let time_secs = (global_chunk_index * chunk_frames as u64) / m.fps.max(1) as u64;
                    render_chunk_text(
                        &template,
                        opts.dynamic_text,
                        global_chunk_index + 1,
                        loop_idx + 1,
                        time_secs,
                        &mut rand_rng,
                    )
                } else {
                    template.clone()
                }
            } else {
                String::new()
            };
            let slot_texts: Vec<String> = if slots_mode {
                let time_secs = (global_chunk_index * chunk_frames as u64) / m.fps.max(1) as u64;
                slot_runtimes
                    .iter()
                    .map(|rt| {
                        let Some(rt) = rt.as_ref() else { return String::new() };
                        let tmpl = &rt.text_template;
                        if opts.dynamic_text || tmpl.contains("{rand10}") {
                            render_chunk_text(
                                tmpl,
                                opts.dynamic_text,
                                global_chunk_index + 1,
                                loop_idx + 1,
                                time_secs,
                                &mut rand_rng,
                            )
                        } else {
                            tmpl.clone()
                        }
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let mut chunk_pieces: Vec<ChunkPiece> = Vec::with_capacity(stripes_meta.len());
            for (si, st) in stripes_meta.iter().enumerate() {
                let is_edited_editable = if st.role == StripeRole::Editable {
                    let ei = edit_idx_for_stripe[si]
                        .ok_or_else(|| format!("franja editable {} sin índice", st.id))?;
                    active_edits[ei]
                } else {
                    false
                };
                if !is_edited_editable {
                    // Buffer (o editable en noop): lectura por chunk desde disco,
                    // sin decodificar ni cargar el archivo completo en RAM.
                    let src = sources[si].as_mut()
                        .ok_or_else(|| format!("fuente {} no disponible", st.id))?;
                    let (data, _start) = src.read_chunk(asset_frame_start, chunk_count)?;
                    let spans = vcl_frame_spans(&data)?;
                    validate_chunk_spans(&st.id, &spans, asset_frame_start, chunk_count, m.gop)?;
                    chunk_pieces.push(ChunkPiece {
                        id: st.id.clone(), first_mb: (st.y / 16) * m.mb_w, data,
                        sps: src.sps.clone(), pps: src.pps.clone(), spans,
                    });
                    continue;
                }
                let ei = edit_idx_for_stripe[si].ok_or_else(|| format!("franja editable {} sin índice", st.id))?;
                let (w, h, frame_size) = edit_geoms[ei];
                let needed = frame_size * chunk_count;
                if raw_buf.len() < needed {
                    return Err(format!("buffer raw insuficiente: {} < {needed}", raw_buf.len()));
                }
                if let Some(dec) = persistent_decs[ei].as_mut() {
                    let got = dec.read_chunk(chunk_count, &mut raw_buf[..needed])?;
                    if got != needed {
                        return Err(format!("raw editable {} incompleto: {got} != {needed}", st.id));
                    }
                } else if let Some(dec) = ffmpeg_decs[ei].as_mut() {
                    dec.read_exact_chunk(&mut raw_buf[..needed])?;
                } else {
                    return Err(format!("decoder editable {} no disponible", st.id));
                }
                frames_read_per_edit[ei] += chunk_count;
                for fi in 0..chunk_count {
                    let frame = &mut raw_buf[fi * frame_size..(fi + 1) * frame_size];
                    let global_frame = loop_idx * m.frame_count as u64
                        + asset_frame_start as u64
                        + fi as u64;
                    if slots_mode {
                        if let Some(rt) = slot_runtimes[ei].as_ref() {
                            let text = &slot_texts[ei];
                            let clip = rt.clip;
                            let offset = if let Some(fr) = font_renderer.as_mut() {
                                let text_w = measure_text_fonts(fr, text, clip.h, opts.text_outline);
                                rt.marquee.offset_at(global_frame, text_w, clip.w)
                            } else {
                                let text_w = measure_text_bitmap(text, clip.h);
                                rt.marquee.offset_at(global_frame, text_w, clip.w)
                            };
                            if let Some(fr) = font_renderer.as_mut() {
                                paint_text_fonts(
                                    frame, w, h, clip, text, opts.text_bg,
                                    opts.text_outline, offset, fr,
                                )?;
                            } else {
                                paint_text_bitmap_clipped(
                                    frame, w, h, clip, text, opts.text_bg,
                                    opts.text_outline, offset,
                                )?;
                            }
                        }
                    } else {
                        let region = region.unwrap();
                        match opts.mode {
                            EditMode::Blink => paint_blink(frame, w, h, region, (asset_frame_start + fi) as u64)?,
                            EditMode::Text => {
                                if let Some(fr) = font_renderer.as_mut() {
                                    let text_w = measure_text_fonts(fr, &text, region.h, opts.text_outline);
                                    let offset = if text_w <= region.w {
                                        ((region.w - text_w) / 2) as i32
                                    } else {
                                        legacy_marquee.offset_at(global_frame, text_w, region.w)
                                    };
                                    paint_text_fonts(
                                        frame, w, h, region, &text, opts.text_bg,
                                        opts.text_outline, offset, fr,
                                    )?;
                                } else {
                                    paint_text_with(
                                        frame, w, h, region, &text, opts.text_bg, opts.text_outline,
                                    )?;
                                }
                            }
                            EditMode::Noop => {}
                        }
                    }
                }
                let chunk_path = tmp.join(format!("edit{}_l{}_c{}.h264", si, loop_idx, global_chunk_index));
                let tag = format!("edit{}_l{}_c{}", si, loop_idx, global_chunk_index);
                match manifest_encoder {
                    EncoderKind::X264Patched => {
                        let bin = x264_bin.ok_or("streaming x264-patched sin binario")?;
                        let cfg = x264_config_for_stripe(
                            m, opts, w, h, unified_pps, st.bitrate_kbps,
                        )?;
                        let args = cfg.args(&chunk_path);
                        let stats = encoder::encode_raw_with_x264_stats(
                            &raw_buf[..needed], bin, &args, &tmp, &tag,
                        )?;
                        x264_rss_kb = x264_rss_kb.max(stats.peak_rss_kb);
                    }
                    EncoderKind::Ffmpeg => {
                        encode_edit_chunk_ffmpeg(
                            &raw_buf[..needed], m, w, h, &chunk_path,
                            &mid_preset, mid_rc_lookahead, chroma_qp_offset, st.bitrate_kbps,
                        )?;
                    }
                }
                let chunk_data = fs::read(&chunk_path).map_err(|e| format!("leyendo chunk: {e}"))?;
                let _ = fs::remove_file(&chunk_path);
                let (csps, cpps) = extract_sps_pps(&chunk_data)?;
                validate_sps_compatible(&csps, unified_sps)?;
                validate_pps_compatible(&cpps, unified_pps)?;
                let exp_mb_h = st.h / 16;
                if csps.mb_height() != exp_mb_h {
                    return Err(format!(
                        "{}: SPS mb_height {} != esperado {}",
                        st.id, csps.mb_height(), exp_mb_h
                    ));
                }
                let exp_crop = (exp_mb_h * 16 - st.visible_h) / 2;
                if csps.frame_crop_bottom_offset != exp_crop
                    || csps.frame_crop_left_offset != 0
                    || csps.frame_crop_right_offset != 0
                    || csps.frame_crop_top_offset != 0
                {
                    return Err(format!(
                        "{}: SPS crop inesperado (bottom={} esperado {exp_crop})",
                        st.id, csps.frame_crop_bottom_offset
                    ));
                }
                if let Some(ref fsps) = first_sps_by_stripe[si] {
                    if *fsps != csps { return Err(format!("SPS cambió entre chunks de {}", st.id)); }
                } else { first_sps_by_stripe[si] = Some(csps.clone()); }
                if let Some(ref fpps) = first_pps_by_stripe[si] {
                    if *fpps != cpps { return Err(format!("PPS cambió entre chunks de {}", st.id)); }
                } else { first_pps_by_stripe[si] = Some(cpps.clone()); }
                let spans = vcl_frame_spans(&chunk_data)?;
                validate_chunk_spans(&st.id, &spans, asset_frame_start, chunk_count, m.gop)?;
                chunk_pieces.push(ChunkPiece {
                    id: st.id.clone(), first_mb: (st.y / 16) * m.mb_w, data: chunk_data,
                    sps: csps, pps: cpps, spans,
                });
            }

            let chunk_out = assemble_stream_chunk(
                &chunk_pieces, m, unified_sps, unified_pps, uni_data,
                opts.repeat_sps_pps_every_idr, &mut header_written,
                deblock_idc, max_frame_num, asset_frame_start, chunk_count,
                loop_idx, gops_per_asset,
            )?;
            let encode_ms = t_chunk.elapsed().as_secs_f64() * 1000.0;
            let bytes = chunk_out.len();
            let chunk_duration_s = chunk_count as f64 / m.fps.max(1) as f64;
            let chunk_kbps = bytes as f64 * 8.0 / chunk_duration_s.max(1e-9) / 1000.0;
            let mut flv_chunk_bytes = 0u64;
            let global_frame_start = loop_idx * m.frame_count as u64 + asset_frame_start as u64;
            let mut pacing_report = PacingReport::default();
            if let Some(muxer) = flv_muxer.as_mut() {
                if let Some(pacer) = pacer_opt.as_ref() {
                    pacing_report = pacer.wait_for_chunk(global_frame_start)?;
                }
                let before = muxer.bytes_written();
                muxer.write_video_chunk(&chunk_out, global_frame_start, chunk_count)?;
                flv_chunk_bytes = muxer.bytes_written().saturating_sub(before);
            } else if let Some(sink_writer) = sink.as_mut() {
                match sink_writer.write_all(&chunk_out).and_then(|_| sink_writer.flush()) {
                    Ok(()) => {}
                    Err(e) if e.kind() == ErrorKind::BrokenPipe => { stopped_early = true; break; }
                    Err(e) => return Err(format!("escribiendo salida streaming: {e}")),
                }
            }
            if opts.telemetry {
                let rss_rust_kb = crate::encoder::proc_rss_kb(std::process::id());
                let rss_rust_mb = rss_rust_kb as f64 / 1024.0;
                let rss_x264_mb = x264_rss_kb as f64 / 1024.0;
                let mut dec_rss_total_kb = 0u64;
                for dec in persistent_decs.iter_mut().flatten() {
                    if let Some(pid) = dec.pid() {
                        dec_rss_total_kb = dec_rss_total_kb.saturating_add(crate::encoder::proc_rss_kb(pid));
                    }
                }
                for dec in ffmpeg_decs.iter_mut().flatten() {
                    dec_rss_total_kb = dec_rss_total_kb.saturating_add(crate::encoder::proc_rss_kb(dec.pid()));
                }
                let rss_dec_total_mb = dec_rss_total_kb as f64 / 1024.0;
                let rss_dec_mb = rss_dec_total_mb;
                let n_edit = if slots_mode {
                    active_edits.iter().filter(|b| **b).count()
                } else if opts.mode != EditMode::Noop {
                    edit_stripes.len()
                } else {
                    0
                };
                eprintln!(
                    "[telemetry] chunk={} encode_ms={:.1} bytes={} chunk_kbps={:.1} rss_rust_mb={:.1} rss_x264_mb={:.1} rss_dec_mb={:.1} n_edit={} rss_dec_total_mb={:.1}",
                    global_chunk_index + 1, encode_ms, bytes, chunk_kbps, rss_rust_mb, rss_x264_mb, rss_dec_mb,
                    n_edit, rss_dec_total_mb
                );
                if let Some(muxer) = flv_muxer.as_ref() {
                    let pss_str = match crate::encoder::proc_pss_kb(std::process::id()) {
                        Some(kb) => format!("{:.1}", kb as f64 / 1024.0),
                        None => "na".to_string(),
                    };
                    let tree_kb = rss_rust_kb.saturating_add(x264_rss_kb).saturating_add(dec_rss_total_kb);
                    let output_kind = if rust_rtmp { "rtmp" } else { "flv" };
                    let pacing_on = if rust_rtmp && opts.pacing { "on" } else { "off" };
                    let (control_msgs, ping_responses, acks_sent) = muxer.control_stats();
                    eprintln!(
                        "[telemetry-mux] chunk={} engine=rust output={} mux_mem=in_process rss_self_mb={:.1} pss_self_mb={} rss_tree_sum_mb={:.1} flv_bytes={} flv_total_bytes={} pacing={} pace_deadline_ms={} pace_slept_ms={} pace_lag_ms={} control_msgs={} ping_responses={} acks_sent={}",
                        global_chunk_index + 1, output_kind, rss_rust_mb, pss_str, tree_kb as f64 / 1024.0,
                        flv_chunk_bytes, muxer.bytes_written(), pacing_on,
                        pacing_report.deadline_ms, pacing_report.slept_ms, pacing_report.lag_ms,
                        control_msgs, ping_responses, acks_sent
                    );
                }
            }
            global_chunk_index += 1;
        }
        if stopped_early {
            for dec in ffmpeg_decs.iter_mut().flatten() {
                let _ = dec.child.kill();
                let _ = dec.child.wait();
            }
            break;
        }
        for (ei, dec) in persistent_decs.iter_mut().enumerate() {
            if let Some(dec) = dec.as_mut() {
                dec.rewind_loop();
                if frames_read_per_edit[ei] != m.frame_count as usize {
                    return Err(format!(
                        "editable edit{}: frames {} != manifest {} en loop {}",
                        ei, frames_read_per_edit[ei], m.frame_count, loop_idx + 1
                    ));
                }
            }
        }
        for (ei, dec) in ffmpeg_decs.into_iter().enumerate() {
            if let Some(dec) = dec {
                dec.finish().map_err(|e| format!("editable edit{ei}: {e}"))?;
                if frames_read_per_edit[ei] != m.frame_count as usize {
                    return Err(format!(
                        "editable edit{}: frames {} != manifest {} en loop {}",
                        ei, frames_read_per_edit[ei], m.frame_count, loop_idx + 1
                    ));
                }
            }
        }
    }
    for dec in persistent_decs.iter_mut().flatten() {
        if !stopped_early {
            dec.finish_track()?;
        }
        dec.close()?;
    }
    if let Some(muxer) = flv_muxer.as_mut() {
        let total_frames = loops * m.frame_count as u64;
        let total_duration_ms = video_dts_ms(total_frames, m.fps)?;
        if let Some(pacer) = pacer_opt.as_ref() {
            let pr = pacer.wait_until_total(total_frames)?;
            if opts.telemetry {
                eprintln!(
                    "[telemetry-pace] final target_ms={} slept_ms={} lag_ms={} total_frames={} pacing={}",
                    pr.deadline_ms, pr.slept_ms, pr.lag_ms, total_frames,
                    if opts.pacing { "on" } else { "off" }
                );
            }
        }
        muxer.finish(total_duration_ms)?;
        if opts.telemetry && rust_rtmp {
            let (control_msgs, ping_responses, acks_sent) = muxer.control_stats();
            eprintln!(
                "[telemetry-control] final control_msgs={} ping_responses={} acks_sent={} bytes_written={}",
                control_msgs, ping_responses, acks_sent, muxer.bytes_written()
            );
        }
    } else {
        drop(sink);
        if let (Some(fmt), Some(vp)) = (container_fmt.as_deref(), tmp_video_path.as_ref()) {
            mux_ffmpeg_output(vp, container_audio.as_deref(), &opts.out, fmt, m)?;
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    Ok(())
}

pub fn splice(opts: &SpliceOptions) -> Result<()> {
    if opts.loop_audio && opts.mux_engine != MuxEngine::Rust {
        return Err("--loop-audio solo es compatible con --mux-engine rust".into());
    }
    if opts.marquee_speed_px == 0 {
        return Err("--marquee-speed-px inválido: debe ser > 0".into());
    }
    if !opts.slot_boxes.is_empty() && opts.slots.is_empty() {
        return Err("--slot-box requiere al menos un --slot".into());
    }
    if !opts.slots.is_empty() {
        if opts.mode == EditMode::Blink {
            return Err("--slot no es compatible con --mode blink".into());
        }
        if opts.text.is_some() {
            return Err("--slot no es compatible con --text (use solo --slot en modo slots)".into());
        }
        if opts.region.is_some() {
            return Err("--slot no es compatible con --region (use --slot-box)".into());
        }
    }
    if let Some(p) = opts.mid_preset.as_deref() {
        encoder::validate_mid_preset(p)?;
    }
    let m = Manifest::load_file(&opts.asset_dir.join("manifest.json"))?;
    if opts.mux_engine == MuxEngine::Rust {
        validate_rust_flv_options(opts)?;
    }
    let manifest_encoder = EncoderKind::parse(&m.encoder)?;
    if let Some(requested) = opts.encoder {
        if requested != manifest_encoder {
            return Err(format!("encoder solicitado {} contradice manifest {}", requested.as_str(), manifest_encoder.as_str()));
        }
    }
    if manifest_encoder == EncoderKind::X264Patched && !m.strict_vertical_bounds {
        return Err("manifest x264-patched sin strict_vertical_bounds=true".into());
    }
    let effective_encoder = manifest_encoder;
    let x264_bin = if edits_enabled(opts) && effective_encoder == EncoderKind::X264Patched {
        let bin = encoder::resolve_x264_bin(opts.x264_bin.as_deref());
        if !bin.is_file() { return Err(format!("x264 binario no existe: {}", bin.display())); }
        Some(bin)
    } else { None };
    let decoder_bin = decoder::resolve_decoder_bin(opts.decoder_bin.as_deref());
    let decoder_backend = decoder::backend_for_path(&decoder_bin);
    let uni_data = fs::read(opts.asset_dir.join("sps_pps.h264")).map_err(|e| format!("sps_pps.h264: {e}"))?;
    let (unified_sps, unified_pps) = extract_sps_pps(&uni_data)?;
    streaming_splice(
        opts, &m, &unified_sps, &unified_pps, &uni_data, effective_encoder,
        x264_bin.as_deref(), &decoder_bin, decoder_backend,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{AudioInfo, GopInfo, GopStripe};

    #[test]
    fn dynamic_text_template_replaces_all_placeholders() {
        assert_eq!(
            expand_text_template("EN VIVO · #{chunk} · {time}", 1, 1, 0),
            "EN VIVO · #1 · 00:00"
        );
        assert_eq!(
            expand_text_template("EN VIVO · #{chunk} · {time}", 60, 12, 118),
            "EN VIVO · #60 · 01:58"
        );
        assert_eq!(
            expand_text_template("L{loop}/C{chunk}/{chunk}/{time}", 7, 2, 65),
            "L2/C7/7/01:05"
        );
    }

    #[test]
    fn dynamic_text_template_leaves_unknown_braces() {
        assert_eq!(expand_text_template("A {foo} {chunk}", 3, 1, 4), "A {foo} 3");
        assert_eq!(
            expand_text_template("A {rand10} {foo} {chunk}", 3, 1, 4),
            "A {rand10} {foo} 3"
        );
        assert_eq!(
            expand_text_template_with_rand("A {rand10} {chunk}", 3, 1, 4, Some("ABC1234567")),
            "A ABC1234567 3"
        );
        assert_eq!(format_mmss(0), "00:00");
        assert_eq!(format_mmss(125), "02:05");
    }

    #[test]
    fn rand10_expands_new_value_each_chunk_and_loop_without_dynamic_text() {
        let mut rng = Rand10Gen::new(42);
        let mut seen = Vec::new();
        for loop_idx in 1..=2u64 {
            for chunk_in_loop in 1..=3u64 {
                let global_chunk = (loop_idx - 1) * 3 + chunk_in_loop;
                let text = render_chunk_text(
                    "L{loop} C{chunk} {rand10}",
                    false,
                    global_chunk,
                    loop_idx,
                    (global_chunk - 1) * 2,
                    &mut rng,
                );
                seen.push(text);
            }
        }
        let mut ref_rng = Rand10Gen::new(42);
        let mut i = 0usize;
        for loop_idx in 1..=2u64 {
            for _chunk_in_loop in 1..=3u64 {
                let global_chunk = i as u64 + 1;
                let expected = format!(
                    "L{loop_idx} C{global_chunk} {}",
                    ref_rng.next_rand10()
                );
                assert_eq!(seen[i], expected);
                i += 1;
            }
        }
        assert_eq!(i, seen.len());
        assert_eq!(seen[0], "L1 C1 BTSA8GB6BC");
        assert_eq!(seen[1], "L1 C2 98OTICFJPA");
        assert_eq!(seen[3], "L2 C4 ZWFWBH3F22");
        assert_ne!(seen[0], seen[3]);
        for i in 0..seen.len() {
            for j in i + 1..seen.len() {
                assert_ne!(seen[i], seen[j], "cadena repetida entre chunks {i} y {j}");
            }
        }

        let mut rng2 = Rand10Gen::new(42);
        assert_eq!(
            render_chunk_text("L{loop} C{chunk}", false, 1, 1, 0, &mut rng2),
            "L{loop} C{chunk}"
        );
        assert_eq!(
            render_chunk_text("C{chunk} {time}", true, 2, 1, 65, &mut rng2),
            "C2 01:05"
        );
        assert_eq!(rng2.next_rand10(), "BTSA8GB6BC");
    }

    #[test]
    fn loop_audio_is_rejected_outside_rust_muxer_and_without_audio() {
        let mut o = SpliceOptions::noop("/tmp/noexiste", "/tmp/out.flv");
        o.loop_audio = true;
        let err = splice(&o).unwrap_err();
        assert!(err.contains("--loop-audio") && err.contains("--mux-engine rust"), "{err}");

        let mut r = SpliceOptions::noop("/tmp/noexiste", "/tmp/out.flv");
        r.mux_engine = MuxEngine::Rust;
        r.loop_audio = true;
        let err = validate_rust_flv_options(&r).unwrap_err();
        assert!(err.contains("--loop-audio") && err.contains("--audio"), "{err}");
    }

    fn sample_manifest() -> Manifest {
        Manifest {
            schema_version: 2, version: 2, source: "fixtures/norm_720p_10s.mp4".into(),
            logical_w: 1280, logical_h: 720, coded_w: 1280, coded_h: 720,
            mb_w: 80, mb_h: 45, crop_left: 0, crop_right: 0, crop_top: 0, crop_bottom: 0,
            fps: 24, gop: 48, stripe_y: 128, stripe_h: 64, deblock_idc: 2,
            preset: "medium".into(), crf: Some(18.0), bitrate_kbps: Some(980),
            level: "3.2".into(), profile: "high".into(),
            encoder: "x264-patched".into(), strict_vertical_bounds: true,
            encoder_binary_sha256: None, encoder_patch_sha256: None, x264_commit: None,
            frame_count: 48, total_video_kbps: Some(980), editable_weight: Some(1.0),
            audio: Some(AudioInfo { file: "audio.aac".into(), codec: "aac-lc".into(),
                sample_rate: 44100, channels: 2, bitrate_kbps: 160 }),
            stripes: vec![
                StripeInfo { id: "00_buf_0_128".into(), name: "00_buf_0_128".into(), role: StripeRole::Buffer,
                    file: "stripes/00_buf_0_128.h264".into(), y: 0, h: 128, visible_h: 128,
                    mb_y: 0, mb_h: 8, first_mb: 0, bitrate_kbps: Some(280), slot: None },
                StripeInfo { id: "01_edit_128_64".into(), name: "01_edit_128_64".into(), role: StripeRole::Editable,
                    file: "stripes/01_edit_128_64.h264".into(), y: 128, h: 64, visible_h: 64,
                    mb_y: 8, mb_h: 4, first_mb: 640, bitrate_kbps: Some(140), slot: Some(0) },
                StripeInfo { id: "02_buf_192_528".into(), name: "02_buf_192_528".into(), role: StripeRole::Buffer,
                    file: "stripes/02_buf_192_528.h264".into(), y: 192, h: 528, visible_h: 528,
                    mb_y: 12, mb_h: 33, first_mb: 960, bitrate_kbps: Some(560), slot: None },
            ],
            gops: vec![GopInfo { index: 0, start_frame: 0, frame_count: 48, stripes: vec![
                GopStripe { name: "00_buf_0_128".into(), frames: vec![FrameIdx { offset: 4, length: 10, key: true }; 48] },
                GopStripe { name: "01_edit_128_64".into(), frames: vec![FrameIdx { offset: 24, length: 20, key: true }; 48] },
                GopStripe { name: "02_buf_192_528".into(), frames: vec![FrameIdx { offset: 44, length: 30, key: true }; 48] },
            ]}],
            checksums: Vec::new(),
        }
    }

    #[test]
    fn mid_tuning_defaults_and_overrides() {
        let m = sample_manifest();
        let mut o = SpliceOptions::noop("/tmp/asset", "/tmp/out.h264");
        assert_eq!(mid_tuning(&m, &o).unwrap(), ("medium".to_string(), encoder::RC_LOOKAHEAD));
        o.mid_preset = Some("veryfast".into());
        o.mid_rc_lookahead = Some(0);
        assert_eq!(mid_tuning(&m, &o).unwrap(), ("veryfast".to_string(), 0));
        o.mid_preset = Some("slow".into());
        assert!(mid_tuning(&m, &o).is_err());
    }

    fn sample_pps(chroma_qp: i32, second_chroma_qp: i32) -> Pps {
        Pps {
            pps_id: 0, sps_id: 0, entropy_coding_mode_flag: true,
            bottom_field_pic_order_in_frame_present_flag: false, num_slice_groups_minus1: 0,
            num_ref_idx_l0_default_active_minus1: 0, num_ref_idx_l1_default_active_minus1: 0,
            weighted_pred_flag: false, weighted_bipred_idc: 0, pic_init_qp_minus26: 0,
            pic_init_qs_minus26: 0, chroma_qp_index_offset: chroma_qp,
            deblocking_filter_control_present_flag: true, constrained_intra_pred_flag: false,
            redundant_pic_cnt_present_flag: false, transform_8x8_mode_flag: true,
            pic_scaling_matrix_present_flag: false, second_chroma_qp_index_offset: second_chroma_qp,
        }
    }

    #[test]
    fn mid_x264_config_preserves_deblock_and_tuning() {
        let m = sample_manifest();
        let pps_u = sample_pps(-2, -2);
        let mut o = SpliceOptions::noop("/tmp/asset", "/tmp/out.h264");
        o.mid_preset = Some("superfast".into());
        o.mid_rc_lookahead = Some(0);
        let cfg = mid_x264_config(&m, &o, 1280, 64, &pps_u).unwrap();
        assert_eq!(cfg.preset, "superfast");
        assert_eq!(cfg.rc_lookahead, 0);
        assert_eq!(cfg.deblock_idc, 2);
        let args = cfg.args(Path::new("/tmp/mid.h264"));
        assert!(args.windows(2).any(|w| w == ["--preset", "superfast"]));
        assert!(args.windows(2).any(|w| w == ["--deblock", "0:0"]));
        assert!(!args.iter().any(|a| a == "--no-deblock"));

        let mut m1 = sample_manifest();
        m1.deblock_idc = 1;
        let cfg1 = mid_x264_config(&m1, &o, 1280, 64, &pps_u).unwrap();
        let args1 = cfg1.args(Path::new("/tmp/mid.h264"));
        assert!(args1.iter().any(|a| a == "--no-deblock"));
        assert!(!args1.iter().any(|a| a == "--deblock"));
    }

    #[test]
    fn x264_config_for_stripe_uses_stripe_bitrate() {
        let m = sample_manifest();
        let pps_u = sample_pps(0, 0);
        let o = SpliceOptions::noop("/tmp/asset", "/tmp/out.h264");
        let cfg = x264_config_for_stripe(&m, &o, 1280, 64, &pps_u, Some(333)).unwrap();
        assert_eq!(cfg.bitrate_kbps, Some(333));
        assert!(cfg.crf.is_none());
        let args = cfg.args(Path::new("/tmp/e.h264"));
        assert!(args.windows(2).any(|w| w == ["--bitrate", "333"]));
    }

    #[test]
    fn mid_x264_config_compensates_chroma_qp_for_all_presets() {
        let m = sample_manifest();
        let pps_u = sample_pps(-2, -2);
        for preset in encoder::MID_PRESETS {
            let mut o = SpliceOptions::noop("/tmp/asset", "/tmp/out.h264");
            o.mid_preset = Some(preset.into());
            let cfg = mid_x264_config(&m, &o, 1280, 64, &pps_u).unwrap();
            let expected_cli = match preset {
                "medium" => 0,
                "faster" | "veryfast" | "superfast" => -2,
                other => panic!("preset inesperado {other}"),
            };
            assert_eq!(cfg.chroma_qp_offset, expected_cli, "preset {preset}");
            let args = cfg.args(Path::new("/tmp/mid.h264"));
            let expected_cli_s = expected_cli.to_string();
            assert!(args.windows(2).any(|w| w[0] == "--chroma-qp-offset" && w[1] == expected_cli_s),
                "args sin offset CLI esperado para {preset}: {args:?}");
            let final_pps_offset = cfg.chroma_qp_offset
                + encoder::x264_preset_chroma_qp_adjust(preset).unwrap();
            assert_eq!(final_pps_offset, pps_u.chroma_qp_index_offset,
                "PPS final no coincide con unificado para {preset}");
        }
    }

    #[test]
    fn mid_chroma_qp_offset_rejects_incompatible_unified_pps() {
        let mismatched = sample_pps(-2, 0);
        assert!(mid_chroma_qp_offset_cli("medium", &mismatched).is_err());
        let out_of_range = sample_pps(13, 13);
        assert!(mid_chroma_qp_offset_cli("medium", &out_of_range).is_err());
        let ok = sample_pps(0, 0);
        assert_eq!(mid_chroma_qp_offset_cli("medium", &ok).unwrap(), 2);
        assert_eq!(mid_chroma_qp_offset_cli("faster", &ok).unwrap(), 0);
    }

    #[test]
    fn ffmpeg_mid_params_preserve_deblock_and_rc_lookahead() {
        let m = sample_manifest();
        let p = x264_params_from_manifest(&m, 10, -2);
        assert!(p.contains("rc-lookahead=10"));
        assert!(p.contains("chroma-qp-offset=-2"));
        assert!(p.contains("deblock=0,0"));
        assert!(!p.contains("no-deblock=1"));

        let mut m1 = sample_manifest();
        m1.deblock_idc = 1;
        let p1 = x264_params_from_manifest(&m1, 0, 0);
        assert!(p1.contains("rc-lookahead=0"));
        assert!(p1.contains("chroma-qp-offset=0"));
        assert!(p1.contains("no-deblock=1"));
        assert!(!p1.contains("deblock=0,0"));
    }

    fn test_frame(offset: usize, length: usize) -> FrameIdx {
        FrameIdx { offset: offset as u64, length: length as u64, key: false }
    }

    #[test]
    fn mid_chunk_ranges_partition_at_vcl_ends_and_keep_prefixes_in_next_chunk() {
        let frames = vec![
            test_frame(10, 10),
            test_frame(20, 10),
            test_frame(35, 10),
            test_frame(45, 10),
            test_frame(60, 10),
        ];
        let data_len = 75;
        let r0 = mid_chunk_byte_range(&frames, data_len, 0, 2).unwrap();
        let r1 = mid_chunk_byte_range(&frames, data_len, 2, 2).unwrap();
        let r2 = mid_chunk_byte_range(&frames, data_len, 4, 1).unwrap();
        assert_eq!(r0, (0, 30));
        assert_eq!(r1, (30, 55));
        assert_eq!(r2, (55, 75));
        assert_eq!(r0.1, r1.0);
        assert_eq!(r1.1, r2.0);
        assert_eq!(r0.0, 0);
        assert_eq!(r2.1, data_len);
    }

    #[test]
    fn mid_chunk_ranges_240_frames_48_are_contiguous_and_cover_file() {
        let mut frames = Vec::new();
        let mut pos = 4usize;
        for i in 0..240usize {
            if i % 48 == 0 && i > 0 {
                pos += 35;
            }
            let len = 7 + (i % 5);
            frames.push(test_frame(pos, len));
            pos += len;
        }
        let data_len = pos + 9;
        let mut prev_end = 0usize;
        let mut total_frames = 0usize;
        for start in (0..240).step_by(48) {
            let count = 48.min(240 - start);
            let (s, e) = mid_chunk_byte_range(&frames, data_len, start, count).unwrap();
            assert_eq!(s, prev_end);
            let last = &frames[start + count - 1];
            let last_end = last.offset as usize + last.length as usize;
            if start + count == frames.len() {
                assert_eq!(e, data_len);
            } else {
                assert_eq!(e, last_end);
            }
            prev_end = e;
            total_frames += count;
        }
        assert_eq!(total_frames, 240);
        assert_eq!(prev_end, data_len);
    }

    #[test]
    fn mid_chunk_range_rejects_invalid_requests() {
        let frames = vec![test_frame(10, 10), test_frame(20, 10)];
        assert!(mid_chunk_byte_range(&frames, 30, 0, 0).is_err());
        assert!(mid_chunk_byte_range(&frames, 30, 1, 2).is_err());
        assert!(mid_chunk_byte_range(&frames, 25, 0, 2).is_err());
        assert_eq!(mid_chunk_byte_range(&frames, 30, 0, 2).unwrap(), (0, 30));
        assert_eq!(mid_chunk_byte_range(&frames, 34, 0, 2).unwrap(), (0, 34));
    }

    #[test]
    fn mux_engine_defaults_to_ffmpeg_and_parses_rust() {
        let opts = SpliceOptions::noop("/tmp/a", "out.flv");
        assert_eq!(opts.mux_engine, MuxEngine::Ffmpeg);
        assert_eq!(opts.mux_engine.as_str(), "ffmpeg");
        assert!(opts.pacing);
        assert_eq!(opts.rand_seed, None);
        assert!(!opts.loop_audio);
        assert_eq!(opts.marquee_hold_ms, 3000);
        assert_eq!(opts.marquee_speed_px, 2);
        assert!(opts.fonts.is_empty());
        assert!(opts.slots.is_empty());
        assert_eq!(MuxEngine::parse("ffmpeg").unwrap(), MuxEngine::Ffmpeg);
        assert_eq!(MuxEngine::parse("rust").unwrap(), MuxEngine::Rust);
        assert!(MuxEngine::parse("otro").is_err());
    }

    #[test]
    fn slot_arg_parse_splits_first_colon_and_rejects_invalid() {
        let s = parse_slot_arg("2:hola: mundo").unwrap();
        assert_eq!(s.idx, 2);
        assert_eq!(s.text, "hola: mundo");
        let empty = parse_slot_arg("0:").unwrap();
        assert_eq!(empty.idx, 0);
        assert_eq!(empty.text, "");
        assert!(parse_slot_arg("sin-dos-puntos").is_err());
        assert!(parse_slot_arg("x:texto").is_err());
        assert!(parse_slot_arg(":texto").is_err());
    }

    #[test]
    fn slot_box_parse_and_validation_reject_duplicates_invalid_and_out_of_range() {
        let b = parse_slot_box_arg("1:10:200").unwrap();
        assert_eq!(b, SlotBoxArg { idx: 1, x: 10, w: 200 });
        assert!(parse_slot_box_arg("1:10:0").is_err());
        assert!(parse_slot_box_arg("1:10").is_err());
        assert!(parse_slot_box_arg("1:10:20:30").is_err());
        assert!(parse_slot_box_arg("a:1:2").is_err());
        assert!(parse_slot_box_arg("1:x:2").is_err());

        let editable = [0u32, 1, 2, 3];
        let slots = vec![
            parse_slot_arg("0:A").unwrap(),
            parse_slot_arg("2:C").unwrap(),
        ];
        let boxes = vec![parse_slot_box_arg("2:100:300").unwrap()];
        let resolved = resolve_slot_boxes(&slots, &boxes, &editable, 1280).unwrap();
        assert_eq!(resolved.len(), 2);
        assert_eq!(resolved[0], SlotBoxArg { idx: 0, x: 0, w: 1280 });
        assert_eq!(resolved[1], SlotBoxArg { idx: 2, x: 100, w: 300 });

        let dup_slots = vec![
            parse_slot_arg("1:A").unwrap(),
            parse_slot_arg("1:B").unwrap(),
        ];
        assert!(resolve_slot_boxes(&dup_slots, &[], &editable, 1280).is_err());
        let dup_boxes = vec![
            parse_slot_box_arg("1:0:10").unwrap(),
            parse_slot_box_arg("1:10:10").unwrap(),
        ];
        assert!(resolve_slot_boxes(&slots, &dup_boxes, &editable, 1280).is_err());
        let unknown_slot = vec![parse_slot_arg("9:A").unwrap()];
        assert!(resolve_slot_boxes(&unknown_slot, &[], &editable, 1280).is_err());
        let unknown_box = vec![parse_slot_box_arg("9:0:10").unwrap()];
        assert!(resolve_slot_boxes(&slots, &unknown_box, &editable, 1280).is_err());
        let out_of_range = vec![parse_slot_box_arg("2:1200:200").unwrap()];
        assert!(resolve_slot_boxes(&slots, &out_of_range, &editable, 1280).is_err());
    }
}
