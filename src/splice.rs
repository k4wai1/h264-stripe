use crate::bitstream::annex_b::parse_annex_b;
use crate::bitstream::pps::Pps;
use crate::bitstream::slice_header::{parse_slice_header, rewrite_slice, validate_pps_compatible, validate_sps_compatible, RewriteParams};
use crate::bitstream::sps::Sps;
use crate::encoder::{self, EncoderKind, X264EncodeConfig};
use crate::flv::{extract_sps_pps_nals, video_dts_ms, FlvMuxer, FlvTagSink, FlvWriter};
use crate::manifest::{FrameIdx, Manifest};
use crate::overlay::{paint_blink, paint_text_with, Region, TextBg};
use crate::prepare::{extract_sps_pps, vcl_frame_spans};
use crate::rtmp::{connect_tcp, is_rtmp_url, parse_rtmp_url, PacingReport, Pacer};
use crate::Result;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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
    pub pacing: bool,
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
            pacing: true,
        }
    }
}

pub fn format_mmss(secs: u64) -> String {
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

/// Expande `{chunk}` (1-based global), `{loop}` (1-based) y `{time}` (MM:SS).
pub fn expand_text_template(template: &str, chunk: u64, loop_index: u64, time_secs: u64) -> String {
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
        } else {
            out.push('{');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    out
}

fn level_number(level: &str) -> Result<u32> {
    match level {
        "3.2" | "32" => Ok(32),
        "4.0" | "40" => Ok(40),
        other => other.parse::<u32>().map_err(|_| format!("level inválido en manifest: {other}")),
    }
}

fn x264_params_from_manifest(m: &Manifest) -> String {
    let mut p = format!(
        "keyint={}:min-keyint={}:scenecut=0:open-gop=0:bframes=0:ref=1:weightp=0:weightb=0:mbtree=0:slices=1:cabac=1:chroma-qp-offset=0:8x8dct=1",
        m.gop, m.gop
    );
    if m.deblock_idc == 1 { p.push_str(":no-deblock=1"); }
    p
}

fn rate_args_from_manifest(m: &Manifest) -> Vec<String> {
    if let Some(kbps) = m.bitrate_kbps {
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

struct Piece {
    name: String,
    info_first_mb: u32,
    data: Vec<u8>,
    sps: Sps,
    pps: Pps,
    frames: Vec<FrameIdx>,
}

struct MidChunk {
    data: Vec<u8>,
    sps: Sps,
    pps: Pps,
    spans: Vec<(usize, usize, bool)>,
}

fn edited_mid(asset_dir: &Path, m: &Manifest, opts: &SpliceOptions, encoder_kind: EncoderKind, x264_bin: Option<&Path>) -> Result<(Vec<u8>, Sps, Pps)> {
    let mid_info = m.stripe("mid").ok_or("manifest sin franja mid")?;
    let width = m.logical_w as usize;
    let height = mid_info.visible_h as usize;
    if width % 2 != 0 || height % 2 != 0 {
        return Err(format!("mid {width}x{height} no es par (YUV420p)"));
    }
    let frame_size = width * height * 3 / 2;
    if opts.chunk_frames == 0 || opts.chunk_frames % m.gop != 0 {
        return Err(format!("--chunk-frames={} debe ser múltiplo de GOP {}", opts.chunk_frames, m.gop));
    }
    let region = opts.region.ok_or("modo de edición requiere --region")?;
    region.validate(width, height)?;
    let text = opts.text.clone().unwrap_or_else(|| "h264-stripe".into());

    let mid_path = asset_dir.join(&mid_info.file);
    let tmp = std::env::temp_dir().join(format!("h264-stripe-splice-{}-{:?}", std::process::id(), opts.mode));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| format!("tmp: {e}"))?;

    let mut dec = Command::new("ffmpeg")
        .args(["-v", "error", "-i", mid_path.to_str().ok_or("mid path no UTF-8")?,
               "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"])
        .stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()
        .map_err(|e| format!("ffmpeg decode mid: {e}"))?;
    let mut dec_out = dec.stdout.take().ok_or("ffmpeg decode sin stdout")?;
    let chunk_bytes_max = frame_size * opts.chunk_frames as usize;
    let mut chunk_buf = vec![0u8; chunk_bytes_max];
    let mut edited = Vec::new();
    let mut chunk_idx = 0usize;
    let mut global_frame = 0u64;
    let mut first_sps: Option<Sps> = None;
    let mut first_pps: Option<Pps> = None;
    loop {
        let mut got = 0usize;
        while got < chunk_bytes_max {
            let n = dec_out.read(&mut chunk_buf[got..]).map_err(|e| format!("leyendo raw mid: {e}"))?;
            if n == 0 { break; }
            got += n;
        }
        if got == 0 { break; }
        if got % frame_size != 0 {
            return Err(format!("raw mid incompleto: {got} bytes no múltiplo de frame {frame_size}"));
        }
        let frames_this = got / frame_size;
        for fi in 0..frames_this {
            let frame = &mut chunk_buf[fi * frame_size..(fi + 1) * frame_size];
            match opts.mode {
                EditMode::Blink => paint_blink(frame, width, height, region, global_frame)?,
                EditMode::Text => paint_text_with(frame, width, height, region, &text, opts.text_bg, opts.text_outline)?,
                EditMode::Noop => {}
            }
            global_frame += 1;
        }
        let chunk_path = tmp.join(format!("mid_edit_{chunk_idx}.h264"));
        match encoder_kind {
            EncoderKind::Ffmpeg => {
                let mut enc = Command::new("ffmpeg")
                    .args(["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "yuv420p",
                           "-s", &format!("{width}x{height}"), "-framerate", &m.fps.to_string(), "-i", "pipe:0",
                           "-an", "-c:v", "libx264", "-preset", &m.preset, "-profile:v", "high",
                           "-level:v", &level_number(&m.level)?.to_string(), "-threads", "1"])
                    .args(rate_args_from_manifest(m))
                    .args(["-pix_fmt", "yuv420p", "-x264-params", &x264_params_from_manifest(m),
                           "-f", "h264", chunk_path.to_str().ok_or("chunk path no UTF-8")?])
                    .stdin(Stdio::piped()).stderr(Stdio::piped())
                    .spawn().map_err(|e| format!("ffmpeg encode mid: {e}"))?;
                {
                    let mut sin = enc.stdin.take().ok_or("encoder sin stdin")?;
                    sin.write_all(&chunk_buf[..got]).map_err(|e| format!("escribiendo encoder mid: {e}"))?;
                }
                let out = enc.wait_with_output().map_err(|e| format!("esperando encoder mid: {e}"))?;
                if !out.status.success() {
                    return Err(format!("encoder mid falló: {}", String::from_utf8_lossy(&out.stderr).trim()));
                }
            }
            EncoderKind::X264Patched => {
                let bin = x264_bin.ok_or("splice x264-patched sin binario")?;
                let cfg = X264EncodeConfig {
                    width: width as u32, height: height as u32, fps: m.fps, gop: m.gop,
                    level: m.level.clone(), preset: m.preset.clone(), crf: m.crf,
                    bitrate_kbps: m.bitrate_kbps, deblock_idc: m.deblock_idc,
                    strict_vertical_bounds: true, rc_lookahead: encoder::RC_LOOKAHEAD,
                };
                let args = cfg.args(&chunk_path);
                encoder::encode_raw_with_x264(&chunk_buf[..got], bin, &args, &tmp, &format!("mid_edit_{chunk_idx}"))?;
            }
        }
        let chunk_data = fs::read(&chunk_path).map_err(|e| format!("leyendo chunk: {e}"))?;
        let (csps, cpps) = extract_sps_pps(&chunk_data)?;
        if let Some(ref fsps) = first_sps {
            if *fsps != csps { return Err("SPS cambió entre chunks de mid".into()); }
        } else { first_sps = Some(csps); }
        if let Some(ref fpps) = first_pps {
            if *fpps != cpps { return Err("PPS cambió entre chunks de mid".into()); }
        } else { first_pps = Some(cpps); }
        edited.extend_from_slice(&chunk_data);
        chunk_idx += 1;
        if got < chunk_bytes_max { break; }
    }
    let dec_status = dec.wait().map_err(|e| format!("esperando decoder mid: {e}"))?;
    if !dec_status.success() { return Err("decoder mid falló".into()); }
    if global_frame != m.frame_count as u64 {
        return Err(format!("mid editado: frames {} != manifest {}", global_frame, m.frame_count));
    }
    let spans = vcl_frame_spans(&edited)?;
    if spans.len() != m.frame_count as usize {
        return Err(format!("mid editado: VCL {} != manifest {}", spans.len(), m.frame_count));
    }
    for (i, (_, _, key)) in spans.iter().enumerate() {
        let expect = i as u32 % m.gop == 0;
        if *key != expect {
            return Err(format!("mid editado: frame {i} key={key} esperado {expect}"));
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    Ok((edited, first_sps.unwrap(), first_pps.unwrap()))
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
    }
    Ok(())
}

fn write_annex_output(out: &str, data: &[u8], opts: &SpliceOptions, m: &Manifest) -> Result<()> {
    if out == "-" {
        if opts.mux_audio { return Err("--mux-audio no es compatible con --out -".into()); }
        if opts.audio_path.is_some() { return Err("--audio no es compatible con --out -".into()); }
        let mut so = std::io::stdout();
        so.write_all(data).map_err(|e| format!("stdout: {e}"))?;
        return Ok(());
    }
    let p = Path::new(out);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let mux_fmt = opts.mux_format.clone().or_else(|| match ext.as_str() {
        "mp4" | "m4v" => Some("mp4".into()),
        "flv" => Some("flv".into()),
        "ts" | "mpegts" => Some("mpegts".into()),
        _ => None,
    });
    if mux_fmt.is_none() {
        if let Some(parent) = p.parent() { if !parent.as_os_str().is_empty() { let _ = fs::create_dir_all(parent); } }
        fs::write(p, data).map_err(|e| format!("escribiendo {}: {e}", p.display()))?;
        return Ok(());
    }
    let fmt = mux_fmt.unwrap();
    if let Some(parent) = p.parent() { if !parent.as_os_str().is_empty() { fs::create_dir_all(parent).map_err(|e| format!("creando dir: {e}"))?; } }
    let tmp = std::env::temp_dir().join(format!("h264-stripe-out-{}.h264", std::process::id()));
    fs::write(&tmp, data).map_err(|e| format!("tmp h264: {e}"))?;
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y", "-framerate", &m.fps.to_string(), "-f", "h264", "-i",
              tmp.to_str().ok_or("tmp no UTF-8")?]);
    let audio_requested = opts.mux_audio || opts.audio_path.is_some();
    if audio_requested {
        let audio = opts.audio_path.clone().unwrap_or_else(|| opts.asset_dir.join("audio.aac"));
        if !audio.is_file() {
            let _ = fs::remove_file(&tmp);
            if opts.mux_audio && opts.audio_path.is_none() {
                return Err("--mux-audio: falta audio.aac".into());
            }
            return Err(format!("--audio: no existe {}", audio.display()));
        }
        cmd.args(["-i", audio.to_str().ok_or("audio no UTF-8")?]);
        cmd.args(["-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy", "-c:a", "copy"]);
    } else {
        cmd.args(["-map", "0:v:0", "-c:v", "copy"]);
    }
    if fmt == "mp4" { cmd.args(["-movflags", "+faststart"]); }
    cmd.args(["-f", &fmt, p.to_str().ok_or("out no UTF-8")?]);
    let res = cmd.output().map_err(|e| format!("ffmpeg mux: {e}"))?;
    let _ = fs::remove_file(&tmp);
    if !res.status.success() {
        return Err(format!("ffmpeg mux falló: {}", String::from_utf8_lossy(&res.stderr).trim()));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn assemble_stream_chunk(
    pieces: &[Piece],
    m: &Manifest,
    unified_sps: &Sps,
    unified_pps: &Pps,
    uni_data: &[u8],
    repeat_sps_pps: bool,
    header_written: &mut bool,
    deblock_idc: u32,
    max_frame_num: u32,
    asset_frame_start: usize,
    chunk_frames: usize,
    loop_idx: u64,
    gops_per_asset: u64,
    mid_chunk: Option<&MidChunk>,
) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    for local in 0..chunk_frames {
        let global = asset_frame_start + local;
        let local_in_gop = local % m.gop as usize;
        let expect_idr = local_in_gop == 0;
        for p in pieces {
            let key = if p.name == "mid" {
                if let Some(mc) = mid_chunk {
                    mc.spans[local].2
                } else {
                    p.frames[global].key
                }
            } else {
                p.frames[global].key
            };
            if key != expect_idr {
                return Err(format!("frame {global}: patrón key inconsistente ({} key={key} esperado {expect_idr})", p.name));
            }
        }
        struct Prep { piece_idx: usize, parsed: crate::bitstream::slice_header::ParsedSlice }
        let mut preps = Vec::new();
        for (pi, p) in pieces.iter().enumerate() {
            let edited_mid = p.name == "mid" && mid_chunk.is_some();
            let (nal, psps, ppps) = if edited_mid {
                let mc = mid_chunk.unwrap();
                let (off, len, _key) = mc.spans[local];
                let fidx = FrameIdx { offset: off as u64, length: len as u64, key: false };
                let nal = slice_from_span(&mc.data, &fidx)?;
                (nal, &mc.sps, &mc.pps)
            } else {
                let nal = slice_from_span(&p.data, &p.frames[global])?;
                (nal, &p.sps, &p.pps)
            };
            let parsed = parse_slice_header(&nal, psps, ppps)
                .map_err(|e| format!("{} frame {global}: {e}", p.name))?;
            if parsed.is_idr != expect_idr {
                return Err(format!("{} frame {global}: IDR={} esperado {}", p.name, parsed.is_idr, expect_idr));
            }
            if parsed.header.first_mb_in_slice != 0 {
                return Err(format!("{} frame {global}: first_mb pieza {} != 0", p.name, parsed.header.first_mb_in_slice));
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
        let frame_num = (local_in_gop as u32) % max_frame_num;
        let gop_global = loop_idx * gops_per_asset + (global / m.gop as usize) as u64;
        let idr_pic_id = if expect_idr { Some((gop_global % 65536) as u32) } else { None };
        for prep in preps {
            let p = &pieces[prep.piece_idx];
            let edited_mid = p.name == "mid" && mid_chunk.is_some();
            let (psps, ppps) = if edited_mid {
                let mc = mid_chunk.unwrap();
                (&mc.sps, &mc.pps)
            } else {
                (&p.sps, &p.pps)
            };
            let rewritten = rewrite_slice(
                &prep.parsed, psps, ppps, unified_sps, unified_pps,
                &RewriteParams {
                    first_mb_in_slice: p.info_first_mb,
                    frame_num,
                    idr_pic_id,
                    pic_order_cnt_lsb: canonical_poc,
                    deblock_idc,
                },
            ).map_err(|e| format!("{} frame {global}: {e}", p.name))?;
            output.extend_from_slice(&[0, 0, 0, 1]);
            output.extend_from_slice(&rewritten);
        }
    }
    Ok(output)
}

fn encode_mid_chunk_ffmpeg(
    raw: &[u8],
    m: &Manifest,
    width: usize,
    height: usize,
    out_path: &Path,
) -> Result<()> {
    let mut enc = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "yuv420p",
               "-s", &format!("{width}x{height}"), "-framerate", &m.fps.to_string(), "-i", "pipe:0",
               "-an", "-c:v", "libx264", "-preset", &m.preset, "-profile:v", "high",
               "-level:v", &level_number(&m.level)?.to_string(), "-threads", "1"])
        .args(rate_args_from_manifest(m))
        .args(["-pix_fmt", "yuv420p", "-x264-params", &x264_params_from_manifest(m),
               "-f", "h264", out_path.to_str().ok_or("chunk path no UTF-8")?])
        .stdin(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| format!("ffmpeg encode mid: {e}"))?;
    let write_res = {
        let mut sin = enc.stdin.take().ok_or("encoder sin stdin")?;
        sin.write_all(raw)
    };
    let out = enc.wait_with_output().map_err(|e| format!("esperando encoder mid: {e}"))?;
    if !out.status.success() {
        return Err(format!("encoder mid falló: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    if let Err(e) = write_res {
        return Err(format!("escribiendo encoder mid: {e}"));
    }
    Ok(())
}

fn streaming_splice(
    opts: &SpliceOptions,
    m: &Manifest,
    unified_sps: &Sps,
    unified_pps: &Pps,
    uni_data: &[u8],
    manifest_encoder: EncoderKind,
    x264_bin: Option<&Path>,
) -> Result<()> {
    if opts.loops == 0 { return Err("--loop debe ser > 0".into()); }
    if opts.chunk_frames == 0 || opts.chunk_frames % m.gop != 0 {
        return Err(format!("--chunk-frames={} debe ser múltiplo de GOP {}", opts.chunk_frames, m.gop));
    }
    let chunk_frames = opts.chunk_frames as usize;
    if m.frame_count as usize % chunk_frames != 0 {
        return Err(format!("streaming: frame_count {} no es múltiplo de chunk_frames {}", m.frame_count, chunk_frames));
    }
    if m.frame_count % m.gop != 0 {
        return Err(format!("streaming: frame_count {} no es múltiplo de GOP {}", m.frame_count, m.gop));
    }
    let chunks_per_asset = m.frame_count as usize / chunk_frames;
    let gops_per_asset = (m.frame_count / m.gop) as u64;
    let deblock_idc = opts.deblock_override.unwrap_or(m.deblock_idc);
    if deblock_idc != 1 && deblock_idc != 2 { return Err("deblock idc debe ser 1 o 2".into()); }
    let max_frame_num = unified_sps.max_frame_num();

    let mut stripe_names: Vec<&str> = m.stripes.iter().map(|s| s.name.as_str()).collect();
    let order = ["top", "mid", "bot"];
    stripe_names.sort_by_key(|n| order.iter().position(|o| o == n).unwrap_or(99));
    if !stripe_names.contains(&"mid") { return Err("manifest sin franja mid".into()); }

    let mut pieces: Vec<Piece> = Vec::new();
    for name in &stripe_names {
        let st = m.stripe(name).ok_or_else(|| format!("manifest sin stripe {name}"))?;
        let d = fs::read(opts.asset_dir.join(&st.file)).map_err(|e| format!("{}: {e}", st.file))?;
        let (sps, pps) = load_piece_pps(&d, unified_sps, unified_pps, &st.file)?;
        let frames = m.frames_for_stripe(name)?;
        if frames.len() != m.frame_count as usize {
            return Err(format!("{}: frames {} != manifest {}", name, frames.len(), m.frame_count));
        }
        pieces.push(Piece { name: (*name).to_string(), info_first_mb: st.first_mb, data: d, sps, pps, frames });
    }

    let mid_info = m.stripe("mid").ok_or("manifest sin franja mid")?;
    let width = m.logical_w as usize;
    let height = mid_info.visible_h as usize;
    let region = if opts.mode != EditMode::Noop {
        let r = opts.region.ok_or("modo de edición requiere --region")?;
        if width % 2 != 0 || height % 2 != 0 {
            return Err(format!("mid {width}x{height} no es par (YUV420p)"));
        }
        r.validate(width, height)?;
        Some(r)
    } else { None };
    let frame_size = width * height * 3 / 2;
    let template = opts.text.clone().unwrap_or_else(|| "h264-stripe".into());
    let mid_path = opts.asset_dir.join(&mid_info.file);

    let rust_flv = opts.mux_engine == MuxEngine::Rust;
    let rust_rtmp = rust_flv && is_rtmp_url(&opts.out);
    let mut flv_muxer: Option<FlvMuxer<Box<dyn FlvTagSink>>> = None;
    let mut sink: Option<Box<dyn Write>> = None;
    if rust_flv {
        let audio_path = opts.audio_path.clone().or_else(|| {
            if opts.mux_audio { Some(opts.asset_dir.join("audio.aac")) } else { None }
        });
        let audio_reader: Option<Box<dyn Read>> = match audio_path {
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
        let muxer = FlvMuxer::with_sink(
            out_sink,
            unified_sps.clone(),
            unified_pps.clone(),
            sps_nal,
            pps_nal,
            m.fps,
            audio_reader,
        )?;
        flv_muxer = Some(muxer);
    } else if opts.out == "-" {
        if opts.mux_audio { return Err("--mux-audio no es compatible con --out -".into()); }
        if opts.audio_path.is_some() { return Err("--audio no es compatible con --out -".into()); }
        sink = Some(Box::new(std::io::stdout()));
    } else {
        if opts.mux_audio { return Err("--mux-audio no es compatible con streaming".into()); }
        if opts.audio_path.is_some() { return Err("--audio no es compatible con streaming".into()); }
        let p = Path::new(&opts.out);
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| format!("creando dir: {e}"))?;
            }
        }
        sink = Some(Box::new(fs::File::create(p).map_err(|e| format!("creando {}: {e}", p.display()))?));
    }
    let pacer_opt = if rust_rtmp {
        Some(Pacer::new(opts.pacing, m.fps, opts.chunk_frames)?)
    } else {
        None
    };

    let tmp = std::env::temp_dir().join(format!("h264-stripe-stream-{}-{}", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| format!("tmp streaming: {e}"))?;

    let mut header_written = false;
    let mut first_mid_sps: Option<Sps> = None;
    let mut first_mid_pps: Option<Pps> = None;
    let mut global_chunk_index = 0u64;
    let loops = opts.loops as u64;
    let mut stopped_early = false;

    for loop_idx in 0..loops {
        let mut dec_opt = if opts.mode != EditMode::Noop {
            let mut cmd = Command::new("ffmpeg");
            cmd.args(["-v", "error", "-i", mid_path.to_str().ok_or("mid path no UTF-8")?,
                      "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"])
                .stdout(Stdio::piped()).stderr(Stdio::inherit());
            Some(cmd.spawn().map_err(|e| format!("ffmpeg decode mid: {e}"))?)
        } else { None };
        let mut dec_out = match dec_opt.as_mut() {
            Some(child) => Some(child.stdout.take().ok_or("ffmpeg decode sin stdout")?),
            None => None,
        };
        let mut frames_read_loop = 0usize;
        for chunk_in_asset in 0..chunks_per_asset {
            let t_chunk = Instant::now();
            let asset_frame_start = chunk_in_asset * chunk_frames;
            let mut x264_rss_kb = 0u64;
            let mut dec_rss_kb = 0u64;
            let mut mid_chunk_opt: Option<MidChunk> = None;
            if let Some(dec_child) = dec_opt.as_ref() {
                let chunk_bytes = frame_size * chunk_frames;
                let mut raw = vec![0u8; chunk_bytes];
                let mut got = 0usize;
                {
                    let out = dec_out.as_mut().ok_or("decoder mid sin stdout")?;
                    while got < chunk_bytes {
                        let n = out.read(&mut raw[got..]).map_err(|e| format!("leyendo raw mid: {e}"))?;
                        if n == 0 { break; }
                        got += n;
                    }
                }
                if got != chunk_bytes {
                    return Err(format!("raw mid incompleto en loop {} chunk {}: {got} != {chunk_bytes}",
                        loop_idx + 1, chunk_in_asset + 1));
                }
                frames_read_loop += chunk_frames;
                dec_rss_kb = crate::encoder::proc_rss_kb(dec_child.id());
                let text = if opts.dynamic_text {
                    let time_secs = (global_chunk_index * chunk_frames as u64) / m.fps.max(1) as u64;
                    expand_text_template(&template, global_chunk_index + 1, loop_idx + 1, time_secs)
                } else {
                    template.clone()
                };
                let region = region.unwrap();
                for fi in 0..chunk_frames {
                    let frame = &mut raw[fi * frame_size..(fi + 1) * frame_size];
                    match opts.mode {
                        EditMode::Blink => paint_blink(frame, width, height, region, (asset_frame_start + fi) as u64)?,
                        EditMode::Text => paint_text_with(frame, width, height, region, &text, opts.text_bg, opts.text_outline)?,
                        EditMode::Noop => {}
                    }
                }
                let chunk_path = tmp.join(format!("mid_l{}_c{}.h264", loop_idx, chunk_in_asset));
                let tag = format!("mid_l{}_c{}", loop_idx, chunk_in_asset);
                match manifest_encoder {
                    EncoderKind::X264Patched => {
                        let bin = x264_bin.ok_or("streaming x264-patched sin binario")?;
                        let cfg = X264EncodeConfig {
                            width: width as u32, height: height as u32, fps: m.fps, gop: m.gop,
                            level: m.level.clone(), preset: m.preset.clone(), crf: m.crf,
                            bitrate_kbps: m.bitrate_kbps, deblock_idc: m.deblock_idc,
                            strict_vertical_bounds: true, rc_lookahead: encoder::RC_LOOKAHEAD,
                        };
                        let args = cfg.args(&chunk_path);
                        let stats = encoder::encode_raw_with_x264_stats(&raw, bin, &args, &tmp, &tag)?;
                        x264_rss_kb = stats.peak_rss_kb;
                    }
                    EncoderKind::Ffmpeg => {
                        encode_mid_chunk_ffmpeg(&raw, m, width, height, &chunk_path)?;
                    }
                }
                let chunk_data = fs::read(&chunk_path).map_err(|e| format!("leyendo chunk: {e}"))?;
                let _ = fs::remove_file(&chunk_path);
                let (csps, cpps) = extract_sps_pps(&chunk_data)?;
                validate_sps_compatible(&csps, unified_sps)?;
                validate_pps_compatible(&cpps, unified_pps)?;
                if let Some(ref fsps) = first_mid_sps {
                    if *fsps != csps { return Err("SPS cambió entre chunks de mid".into()); }
                } else { first_mid_sps = Some(csps.clone()); }
                if let Some(ref fpps) = first_mid_pps {
                    if *fpps != cpps { return Err("PPS cambió entre chunks de mid".into()); }
                } else { first_mid_pps = Some(cpps.clone()); }
                let spans = vcl_frame_spans(&chunk_data)?;
                if spans.len() != chunk_frames {
                    return Err(format!("mid editado: frames {} != chunk {}", spans.len(), chunk_frames));
                }
                for (i, (_, _, key)) in spans.iter().enumerate() {
                    let expect = (asset_frame_start + i) % m.gop as usize == 0;
                    if *key != expect {
                        return Err(format!("mid editado: frame {} key={key} esperado {expect}", asset_frame_start + i));
                    }
                }
                mid_chunk_opt = Some(MidChunk { data: chunk_data, sps: csps, pps: cpps, spans });
            }

            let chunk_out = assemble_stream_chunk(
                &pieces, m, unified_sps, unified_pps, uni_data,
                opts.repeat_sps_pps_every_idr, &mut header_written,
                deblock_idc, max_frame_num, asset_frame_start, chunk_frames,
                loop_idx, gops_per_asset, mid_chunk_opt.as_ref(),
            )?;
            let encode_ms = t_chunk.elapsed().as_secs_f64() * 1000.0;
            let bytes = chunk_out.len();
            let chunk_duration_s = chunk_frames as f64 / m.fps.max(1) as f64;
            let chunk_kbps = bytes as f64 * 8.0 / chunk_duration_s.max(1e-9) / 1000.0;
            let mut flv_chunk_bytes = 0u64;
            let global_frame_start = loop_idx * m.frame_count as u64 + asset_frame_start as u64;
            let mut pacing_report = PacingReport::default();
            if let Some(muxer) = flv_muxer.as_mut() {
                if let Some(pacer) = pacer_opt.as_ref() {
                    pacing_report = pacer.wait_for_chunk(global_frame_start)?;
                }
                let before = muxer.bytes_written();
                muxer.write_video_chunk(&chunk_out, global_frame_start, chunk_frames)?;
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
                let rss_dec_mb = dec_rss_kb as f64 / 1024.0;
                eprintln!(
                    "[telemetry] chunk={} encode_ms={:.1} bytes={} chunk_kbps={:.1} rss_rust_mb={:.1} rss_x264_mb={:.1} rss_dec_mb={:.1}",
                    global_chunk_index + 1, encode_ms, bytes, chunk_kbps, rss_rust_mb, rss_x264_mb, rss_dec_mb
                );
                if let Some(muxer) = flv_muxer.as_ref() {
                    let pss_str = match crate::encoder::proc_pss_kb(std::process::id()) {
                        Some(kb) => format!("{:.1}", kb as f64 / 1024.0),
                        None => "na".to_string(),
                    };
                    let tree_kb = rss_rust_kb.saturating_add(x264_rss_kb).saturating_add(dec_rss_kb);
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
            drop(dec_out);
            if let Some(mut child) = dec_opt.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            break;
        }
        if let Some(mut out) = dec_out.take() {
            let mut extra = [0u8; 1];
            let n = out.read(&mut extra).map_err(|e| format!("leyendo fin raw mid: {e}"))?;
            if n != 0 {
                return Err(format!("mid decode devolvió frames extra en loop {}", loop_idx + 1));
            }
        }
        if let Some(mut child) = dec_opt.take() {
            let st = child.wait().map_err(|e| format!("esperando decoder mid: {e}"))?;
            if !st.success() { return Err(format!("decoder mid falló en loop {}: {:?}", loop_idx + 1, st.code())); }
            if frames_read_loop != m.frame_count as usize {
                return Err(format!("mid editado: frames {} != manifest {} en loop {}", frames_read_loop, m.frame_count, loop_idx + 1));
            }
        }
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
    }
    let _ = fs::remove_dir_all(&tmp);
    Ok(())
}

pub fn splice(opts: &SpliceOptions) -> Result<()> {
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
    let x264_bin = if opts.mode != EditMode::Noop && effective_encoder == EncoderKind::X264Patched {
        let bin = encoder::resolve_x264_bin(opts.x264_bin.as_deref());
        if !bin.is_file() { return Err(format!("x264 binario no existe: {}", bin.display())); }
        Some(bin)
    } else { None };
    let uni_data = fs::read(opts.asset_dir.join("sps_pps.h264")).map_err(|e| format!("sps_pps.h264: {e}"))?;
    let (unified_sps, unified_pps) = extract_sps_pps(&uni_data)?;
    if opts.mux_engine == MuxEngine::Rust || opts.out == "-" || opts.loops > 1 || opts.dynamic_text || opts.telemetry {
        return streaming_splice(opts, &m, &unified_sps, &unified_pps, &uni_data, effective_encoder, x264_bin.as_deref());
    }

    let mut stripe_names: Vec<&str> = m.stripes.iter().map(|s| s.name.as_str()).collect();
    // Orden canónico de barrido.
    let order = ["top", "mid", "bot"];
    stripe_names.sort_by_key(|n| order.iter().position(|o| o == n).unwrap_or(99));
    if !stripe_names.contains(&"mid") { return Err("manifest sin franja mid".into()); }

    let mut pieces: Vec<Piece> = Vec::new();
    let mut edited_mid_data: Option<(Vec<u8>, Sps, Pps)> = None;
    if opts.mode != EditMode::Noop {
        edited_mid_data = Some(edited_mid(&opts.asset_dir, &m, opts, effective_encoder, x264_bin.as_deref())?);
    }
    for name in &stripe_names {
        let st = m.stripe(name).ok_or_else(|| format!("manifest sin stripe {name}"))?;
        let (data, sps, pps) = if *name == "mid" {
            if let Some((ref d, ref sps, ref pps)) = edited_mid_data {
                validate_sps_compatible(sps, &unified_sps)?;
                validate_pps_compatible(pps, &unified_pps)?;
                (d.clone(), sps.clone(), pps.clone())
            } else {
                let d = fs::read(opts.asset_dir.join(&st.file)).map_err(|e| format!("{}: {e}", st.file))?;
                let (sps, pps) = load_piece_pps(&d, &unified_sps, &unified_pps, &st.file)?;
                (d, sps, pps)
            }
        } else {
            let d = fs::read(opts.asset_dir.join(&st.file)).map_err(|e| format!("{}: {e}", st.file))?;
            let (sps, pps) = load_piece_pps(&d, &unified_sps, &unified_pps, &st.file)?;
            (d, sps, pps)
        };
        let frames = if *name == "mid" && edited_mid_data.is_some() {
            let spans = vcl_frame_spans(&data)?;
            if spans.len() != m.frame_count as usize {
                return Err(format!("mid editado frames {} != {}", spans.len(), m.frame_count));
            }
            spans.into_iter().map(|(off, len, key)| FrameIdx { offset: off as u64, length: len as u64, key }).collect()
        } else {
            m.frames_for_stripe(name)?
        };
        pieces.push(Piece { name: (*name).to_string(), info_first_mb: st.first_mb, data, sps, pps, frames });
    }

    // Verificar que el número de frames coincide entre piezas.
    for p in &pieces {
        if p.frames.len() != m.frame_count as usize {
            return Err(format!("{}: frames {} != manifest {}", p.name, p.frames.len(), m.frame_count));
        }
    }

    let mut output = Vec::new();
    let mut header_written = false;
    let repeat = opts.repeat_sps_pps_every_idr;
    let deblock_idc = opts.deblock_override.unwrap_or(m.deblock_idc);
    if deblock_idc != 1 && deblock_idc != 2 { return Err("deblock idc debe ser 1 o 2".into()); }
    let max_frame_num = unified_sps.max_frame_num();

    for gop in &m.gops {
        let gcount = gop.frame_count as usize;
        for local in 0..gcount {
            let global = gop.start_frame as usize + local;
            let expect_idr = local == 0;
            if pieces.iter().any(|p| p.frames[global].key != expect_idr) {
                return Err(format!("frame {global}: patrón key inconsistente con GOP {}", gop.index));
            }
            // Extraer y parsear todas las slices del frame.
            struct Prep { piece_idx: usize, parsed: crate::bitstream::slice_header::ParsedSlice }
            let mut preps = Vec::new();
            for (pi, p) in pieces.iter().enumerate() {
                let nal = slice_from_span(&p.data, &p.frames[global])?;
                let parsed = parse_slice_header(&nal, &p.sps, &p.pps)
                    .map_err(|e| format!("{} frame {global}: {e}", p.name))?;
                if parsed.is_idr != expect_idr {
                    return Err(format!("{} frame {global}: IDR={} esperado {}", p.name, parsed.is_idr, expect_idr));
                }
                if parsed.header.first_mb_in_slice != 0 {
                    return Err(format!("{} frame {global}: first_mb pieza {} != 0", p.name, parsed.header.first_mb_in_slice));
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
            if expect_idr && (repeat || !header_written) {
                output.extend_from_slice(&uni_data);
                header_written = true;
            }
            let frame_num = (local as u32) % max_frame_num;
            let idr_pic_id = if expect_idr { Some(gop.index % 65536) } else { None };
            for prep in preps {
                let p = &pieces[prep.piece_idx];
                let rewritten = rewrite_slice(
                    &prep.parsed, &p.sps, &p.pps, &unified_sps, &unified_pps,
                    &RewriteParams {
                        first_mb_in_slice: p.info_first_mb,
                        frame_num,
                        idr_pic_id,
                        pic_order_cnt_lsb: canonical_poc,
                        deblock_idc,
                    },
                ).map_err(|e| format!("{} frame {global}: {e}", p.name))?;
                output.extend_from_slice(&[0, 0, 0, 1]);
                output.extend_from_slice(&rewritten);
            }
        }
    }
    write_annex_output(&opts.out, &output, opts, &m)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(format_mmss(0), "00:00");
        assert_eq!(format_mmss(125), "02:05");
    }

    #[test]
    fn mux_engine_defaults_to_ffmpeg_and_parses_rust() {
        let opts = SpliceOptions::noop("/tmp/a", "out.flv");
        assert_eq!(opts.mux_engine, MuxEngine::Ffmpeg);
        assert_eq!(opts.mux_engine.as_str(), "ffmpeg");
        assert!(opts.pacing);
        assert_eq!(MuxEngine::parse("ffmpeg").unwrap(), MuxEngine::Ffmpeg);
        assert_eq!(MuxEngine::parse("rust").unwrap(), MuxEngine::Rust);
        assert!(MuxEngine::parse("otro").is_err());
    }
}
