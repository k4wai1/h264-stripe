use crate::bitstream::annex_b::{parse_access_units, parse_annex_b};
use crate::bitstream::pps::Pps;
use crate::bitstream::slice_header::{validate_pps_compatible, validate_sps_compatible};
use crate::bitstream::sps::Sps;
use crate::encoder::{self, EncoderKind, X264EncodeConfig};
use crate::manifest::{
    AudioInfo, FrameIdx, GopInfo, GopStripe, Manifest, StripeInfo, StripeRole,
};
use crate::sha256::sha256_file_hex;
use crate::Result;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Bitrate total por defecto del asset v2 si no se indica `--total-bitrate-kbps`
/// ni el antiguo `--bitrate`.
pub const DEFAULT_TOTAL_VIDEO_KBPS: u32 = 2000;

/// Escala fija (unidades por fila) para convertir `--editable-weight` a entero.
/// Todo el reparto final se hace en aritmética entera u128; el único punto con
/// float es la conversión inicial del flag f32 a estas unidades.
pub const WEIGHT_SCALE: u64 = 1_000_000;

#[derive(Debug, Clone)]
pub struct PrepareOptions {
    pub input: PathBuf,
    pub asset_dir: PathBuf,
    pub stripe_y: u32,
    pub stripe_h: u32,
    /// Lista explícita de rangos editables `(y, h)` en píxeles codificados.
    /// Si es `None`, se usa `stripe_y:stripe_h` (o `128:64` si ambos son 0).
    pub editable: Option<Vec<(u32, u32)>>,
    pub fps: u32,
    pub gop: u32,
    pub audio_bitrate: String,
    pub audio_sample_rate: u32,
    pub audio_channels: u32,
    pub level: String,
    pub crf: Option<f64>,
    pub bitrate_kbps: Option<u32>,
    pub total_bitrate_kbps: Option<u32>,
    pub editable_weight: f32,
    pub preset: String,
    pub deblock_idc: u32,
    pub overwrite: bool,
    pub encoder: EncoderKind,
    pub x264_bin: Option<PathBuf>,
}

impl PrepareOptions {
    pub fn default_for(input: impl Into<PathBuf>, asset_dir: impl Into<PathBuf>, stripe_y: u32, stripe_h: u32) -> Self {
        PrepareOptions {
            input: input.into(), asset_dir: asset_dir.into(),
            stripe_y, stripe_h, editable: None, fps: 24, gop: 48,
            audio_bitrate: "160k".into(), audio_sample_rate: 44100, audio_channels: 2,
            level: "auto".into(), crf: Some(18.0), bitrate_kbps: None,
            total_bitrate_kbps: None, editable_weight: 1.0,
            preset: "medium".into(), deblock_idc: 2, overwrite: false,
            encoder: EncoderKind::Ffmpeg, x264_bin: None,
        }
    }

    pub fn effective_total_kbps(&self) -> u32 {
        self.total_bitrate_kbps
            .or(self.bitrate_kbps)
            .unwrap_or(DEFAULT_TOTAL_VIDEO_KBPS)
    }

    pub fn effective_editable_ranges(&self) -> Result<Vec<(u32, u32)>> {
        let ranges = if let Some(ref v) = self.editable {
            if v.is_empty() {
                return Err("--editable requiere al menos un rango y:h".into());
            }
            v.clone()
        } else if self.stripe_y != 0 || self.stripe_h != 0 {
            vec![(self.stripe_y, self.stripe_h)]
        } else {
            vec![(128, 64)]
        };
        validate_editable_ranges(&ranges)?;
        Ok(ranges)
    }
}

pub fn run_checked(cmd: &mut Command, what: &str) -> Result<Vec<u8>> {
    let out = cmd.output().map_err(|e| format!("{what}: no se pudo ejecutar: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{what} falló (código {:?}): {}", out.status.code(), err.trim()));
    }
    Ok(out.stdout)
}

#[derive(Debug, Clone)]
pub struct VideoProbeInfo {
    pub width: u32,
    pub height: u32,
    pub nb_frames: Option<u32>,
    pub r_frame_rate: String,
    pub avg_frame_rate: String,
    pub pix_fmt: String,
}

#[derive(Debug, Clone)]
pub struct AudioProbeInfo {
    pub codec_name: String,
    pub profile: Option<String>,
    pub sample_rate: u32,
    pub channels: u32,
    pub bit_rate: Option<u64>,
}

pub fn probe_video_info(input: &Path) -> Result<VideoProbeInfo> {
    let out = run_checked(
        Command::new("ffprobe").args([
            "-v", "error", "-select_streams", "v:0",
            "-show_entries", "stream=width,height,nb_frames,r_frame_rate,avg_frame_rate,pix_fmt",
            "-of", "default=noprint_wrappers=1", input.to_str().ok_or("ruta input no UTF-8")?,
        ]),
        "ffprobe",
    )?;
    let text = String::from_utf8_lossy(&out);
    let mut w = None; let mut h = None; let mut nb = None; let mut fr = None;
    let mut avg = None; let mut pix = None;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("width=") { w = v.parse::<u32>().ok(); }
        else if let Some(v) = line.strip_prefix("height=") { h = v.parse::<u32>().ok(); }
        else if let Some(v) = line.strip_prefix("nb_frames=") { nb = v.parse::<u32>().ok(); }
        else if let Some(v) = line.strip_prefix("r_frame_rate=") { fr = Some(v.to_string()); }
        else if let Some(v) = line.strip_prefix("avg_frame_rate=") { avg = Some(v.to_string()); }
        else if let Some(v) = line.strip_prefix("pix_fmt=") { pix = Some(v.to_string()); }
    }
    Ok(VideoProbeInfo {
        width: w.ok_or("ffprobe: sin width")?,
        height: h.ok_or("ffprobe: sin height")?,
        nb_frames: nb,
        r_frame_rate: fr.unwrap_or_default(),
        avg_frame_rate: avg.unwrap_or_default(),
        pix_fmt: pix.unwrap_or_default(),
    })
}

pub fn probe_video(input: &Path) -> Result<(u32, u32, u32, String)> {
    let info = probe_video_info(input)?;
    let nb = info.nb_frames.ok_or("ffprobe: sin nb_frames")?;
    Ok((info.width, info.height, nb, info.r_frame_rate))
}

pub fn probe_audio_info(input: &Path) -> Result<Option<AudioProbeInfo>> {
    let out = run_checked(
        Command::new("ffprobe").args([
            "-v", "error", "-select_streams", "a:0",
            "-show_entries", "stream=codec_name,profile,sample_rate,channels,bit_rate",
            "-of", "default=noprint_wrappers=1", input.to_str().ok_or("ruta input no UTF-8")?,
        ]),
        "ffprobe (audio)",
    )?;
    let text = String::from_utf8_lossy(&out);
    let mut codec = None; let mut profile = None; let mut sr = None; let mut ch = None; let mut br = None;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("codec_name=") { codec = Some(v.to_string()); }
        else if let Some(v) = line.strip_prefix("profile=") {
            if v != "unknown" && !v.is_empty() { profile = Some(v.to_string()); }
        }
        else if let Some(v) = line.strip_prefix("sample_rate=") { sr = v.parse::<u32>().ok(); }
        else if let Some(v) = line.strip_prefix("channels=") { ch = v.parse::<u32>().ok(); }
        else if let Some(v) = line.strip_prefix("bit_rate=") { br = v.parse::<u64>().ok(); }
    }
    match codec {
        None => Ok(None),
        Some(codec_name) => Ok(Some(AudioProbeInfo {
            codec_name,
            profile,
            sample_rate: sr.ok_or("ffprobe audio: sin sample_rate")?,
            channels: ch.ok_or("ffprobe audio: sin channels")?,
            bit_rate: br,
        })),
    }
}

fn parse_fps_rational(s: &str) -> Option<(u64, u64)> {
    let (num, den) = s.split_once('/')?;
    let n = num.parse::<u64>().ok()?;
    let d = den.parse::<u64>().ok()?;
    if d == 0 { return None; }
    Some((n, d))
}

pub fn fps_matches(rational: &str, target: u32) -> bool {
    match parse_fps_rational(rational) {
        Some((n, d)) => n == target as u64 * d,
        None => false,
    }
}

fn video_fps_matches(info: &VideoProbeInfo, target: u32) -> bool {
    if parse_fps_rational(&info.r_frame_rate).is_some() {
        fps_matches(&info.r_frame_rate, target)
    } else {
        fps_matches(&info.avg_frame_rate, target)
    }
}

fn audio_matches(a: &AudioProbeInfo, opts: &PrepareOptions) -> bool {
    a.codec_name.eq_ignore_ascii_case("aac")
        && a.profile.as_deref().map(|p| p.eq_ignore_ascii_case("LC")).unwrap_or(false)
        && a.sample_rate == opts.audio_sample_rate
        && a.channels == opts.audio_channels
}

fn parse_level(opts: &PrepareOptions, logical_h: u32) -> (String, u32) {
    match opts.level.as_str() {
        "auto" => {
            if logical_h >= 1080 { ("4.0".into(), 40) } else { ("3.2".into(), 32) }
        }
        "32" | "3.2" => ("3.2".into(), 32),
        "40" | "4.0" => ("4.0".into(), 40),
        other => (other.to_string(), other.parse::<u32>().unwrap_or(if logical_h >= 1080 { 40 } else { 32 })),
    }
}

fn x264_params(opts: &PrepareOptions) -> String {
    let mut p = format!(
        "keyint={}:min-keyint={}:scenecut=0:open-gop=0:bframes=0:ref=1:weightp=0:weightb=0:mbtree=0:slices=1:cabac=1:chroma-qp-offset=0:8x8dct=1",
        opts.gop, opts.gop
    );
    if opts.deblock_idc == 1 { p.push_str(":no-deblock=1"); }
    p
}

fn x264_config(opts: &PrepareOptions, width: u32, height: u32, level: &str, bitrate_kbps: u32) -> X264EncodeConfig {
    X264EncodeConfig {
        width, height, fps: opts.fps, gop: opts.gop, level: level.to_string(),
        preset: opts.preset.clone(), crf: None, bitrate_kbps: Some(bitrate_kbps),
        deblock_idc: opts.deblock_idc,
        strict_vertical_bounds: opts.encoder.strict_vertical_bounds(),
        rc_lookahead: encoder::RC_LOOKAHEAD,
        chroma_qp_offset: 0,
    }
}

fn encode_full_reference(
    opts: &PrepareOptions, source: &Path, logical_w: u32, logical_h: u32,
    level_str: &str, level_num: u32, total_kbps: u32, tmp: &Path,
) -> Result<(Sps, Pps, Vec<u8>)> {
    let out = tmp.join("unified_ref.h264");
    match opts.encoder {
        EncoderKind::Ffmpeg => {
            let mut cmd = Command::new("ffmpeg");
            cmd.args(["-v", "error", "-y", "-i", source.to_str().ok_or("input no UTF-8")?]);
            cmd.args(["-an", "-frames:v", "1", "-c:v", "libx264", "-preset", &opts.preset, "-profile:v", "high"]);
            cmd.args(["-level:v", &level_num.to_string(), "-threads", "1"]);
            cmd.args(["-b:v", &format!("{total_kbps}k")]);
            cmd.args(["-pix_fmt", "yuv420p", "-x264-params", &x264_params(opts), "-f", "h264", out.to_str().ok_or("out no UTF-8")?]);
            run_checked(&mut cmd, "ffmpeg (SPS/PPS unificado)")?;
        }
        EncoderKind::X264Patched => {
            let bin = encoder::resolve_x264_bin(opts.x264_bin.as_deref());
            let ff_args: Vec<String> = vec![
                "-v".into(), "error".into(), "-y".into(),
                "-i".into(), source.to_string_lossy().to_string(),
                "-frames:v".into(), "1".into(), "-an".into(),
                "-f".into(), "rawvideo".into(), "-pix_fmt".into(), "yuv420p".into(), "pipe:1".into(),
            ];
            let cfg = x264_config(opts, logical_w, logical_h, level_str, total_kbps);
            encoder::pipe_ffmpeg_to_x264(&ff_args, &bin, &cfg.args(&out), tmp, "full_ref")?;
        }
    }
    let data = fs::read(&out).map_err(|e| format!("leyendo {}: {e}", out.display()))?;
    let nals = parse_annex_b(&data)?;
    let mut sps_nal: Option<Vec<u8>> = None;
    let mut pps_nal: Option<Vec<u8>> = None;
    for n in &nals {
        match n.nal_type(&data) {
            7 if sps_nal.is_none() => sps_nal = Some(n.payload(&data).to_vec()),
            8 if pps_nal.is_none() => pps_nal = Some(n.payload(&data).to_vec()),
            _ => {}
        }
    }
    let sps_bytes = sps_nal.ok_or("referencia sin SPS")?;
    let pps_bytes = pps_nal.ok_or("referencia sin PPS")?;
    let sps = Sps::parse_nal(&sps_bytes)?;
    let pps = Pps::parse_nal(&pps_bytes, &sps)?;
    let exp_mb_w = (logical_w + 15) / 16;
    let exp_mb_h = (logical_h + 15) / 16;
    if sps.mb_width() != exp_mb_w {
        return Err(format!("SPS unificado mb_width {} != esperado {}", sps.mb_width(), exp_mb_w));
    }
    if sps.mb_height() != exp_mb_h {
        return Err(format!("SPS unificado mb_height {} != esperado {}", sps.mb_height(), exp_mb_h));
    }
    let exp_crop_bottom = (exp_mb_h * 16 - logical_h) / 2;
    if sps.frame_crop_bottom_offset != exp_crop_bottom || sps.frame_crop_left_offset != 0
        || sps.frame_crop_right_offset != 0 || sps.frame_crop_top_offset != 0 {
        return Err(format!(
            "SPS unificado crop inesperado: left={} right={} top={} bottom={} (esperado bottom={})",
            sps.frame_crop_left_offset, sps.frame_crop_right_offset, sps.frame_crop_top_offset,
            sps.frame_crop_bottom_offset, exp_crop_bottom));
    }
    if sps.profile_idc != 100 {
        return Err(format!("SPS unificado profile_idc={} != High(100)", sps.profile_idc));
    }
    if sps.level_idc != level_num as u8 {
        return Err(format!("SPS unificado level_idc={} != esperado {}", sps.level_idc, level_num));
    }
    if !pps.deblocking_filter_control_present_flag {
        return Err("PPS unificado sin deblocking_filter_control_present_flag".into());
    }
    let mut annex = Vec::new();
    annex.extend_from_slice(&[0, 0, 0, 1]); annex.extend_from_slice(&sps_bytes);
    annex.extend_from_slice(&[0, 0, 0, 1]); annex.extend_from_slice(&pps_bytes);
    Ok((sps, pps, annex))
}

pub fn extract_sps_pps(data: &[u8]) -> Result<(Sps, Pps)> {
    let nals = parse_annex_b(data)?;
    let sps_nal = nals.iter().find(|n| n.nal_type(data) == 7).ok_or("flujo sin SPS")?;
    let pps_nal = nals.iter().find(|n| n.nal_type(data) == 8).ok_or("flujo sin PPS")?;
    let sps = Sps::parse_nal(sps_nal.payload(data))?;
    let pps = Pps::parse_nal(pps_nal.payload(data), &sps)?;
    Ok((sps, pps))
}

pub fn vcl_frame_spans(data: &[u8]) -> Result<Vec<(usize, usize, bool)>> {
    let nals = parse_annex_b(data)?;
    let aus = parse_access_units(data, &nals)?;
    let mut out = Vec::new();
    for au in aus {
        if let Some(idx) = au.vcl_nal {
            let n = &nals[idx];
            out.push((n.start_code_start, n.end - n.start_code_start, au.is_idr));
        }
    }
    Ok(out)
}

pub fn parse_audio_bitrate_kbps(s: &str) -> Result<u32> {
    let t = s.trim();
    let digits = t.trim_end_matches('k').trim_end_matches('K');
    let v = digits.parse::<u32>().map_err(|_| format!("audio-bitrate inválido '{s}'"))?;
    if v == 0 { return Err("audio-bitrate debe ser > 0".into()); }
    Ok(v)
}

/// Convierte el peso relativo editable/buffer a unidades enteras fijas.
/// Se valida que sea finito y positivo; el resto del reparto no usa floats.
pub fn editable_weight_units(weight: f32) -> Result<u64> {
    if !weight.is_finite() || weight <= 0.0 {
        return Err(format!("editable-weight debe ser finito > 0 (recibido {weight})"));
    }
    let scaled = (weight as f64) * (WEIGHT_SCALE as f64);
    if !scaled.is_finite() || scaled < 1.0 || scaled > 1.0e12 {
        return Err(format!("editable-weight fuera de rango útil: {weight}"));
    }
    Ok(scaled.round() as u64)
}

pub fn validate_editable_ranges(ranges: &[(u32, u32)]) -> Result<()> {
    if ranges.is_empty() {
        return Err("editable: se requiere al menos un rango y:h".into());
    }
    let mut prev_y: Option<u32> = None;
    let mut prev_end: Option<u32> = None;
    for &(y, h) in ranges {
        if h == 0 {
            return Err(format!("editable {y}:{h}: h debe ser > 0"));
        }
        if y % 16 != 0 || h % 16 != 0 {
            return Err("editable: y y h deben ser múltiplos de 16".into());
        }
        if let Some(py) = prev_y {
            if y <= py {
                return Err(format!("editable: rangos deben estar ordenados y sin solape (y={y} tras y={py})"));
            }
        }
        if let Some(pe) = prev_end {
            if y < pe {
                return Err(format!("editable: rangos solapados (y={y} < fin anterior {pe})"));
            }
        }
        let end = y.checked_add(h).ok_or("editable: y+h desborda")?;
        prev_y = Some(y);
        prev_end = Some(end);
    }
    Ok(())
}

pub fn build_stripe_plans(ranges: &[(u32, u32)], coded_h: u32) -> Result<Vec<(u32, u32, StripeRole)>> {
    validate_editable_ranges(ranges)?;
    if coded_h == 0 || coded_h % 16 != 0 {
        return Err(format!("coded_h={coded_h} debe ser múltiplo de 16 > 0"));
    }
    let mut plans = Vec::new();
    let mut cursor = 0u32;
    for &(y, h) in ranges {
        let end = y.checked_add(h).ok_or("editable: y+h desborda")?;
        if end > coded_h {
            return Err(format!(
                "editable {y}:{h} fuera de la imagen codificada (0..{coded_h})"
            ));
        }
        if y > cursor {
            plans.push((cursor, y - cursor, StripeRole::Buffer));
        }
        plans.push((y, h, StripeRole::Editable));
        cursor = end;
    }
    if cursor < coded_h {
        plans.push((cursor, coded_h - cursor, StripeRole::Buffer));
    }
    Ok(plans)
}

/// Reparto entero determinista de `total_kbps` entre las franjas.
///
/// Fórmula documentada:
///   S = WEIGHT_SCALE (1_000_000)
///   W = round(editable_weight * S) validado en `editable_weight_units`
///   T = rows_buf * S + rows_edit * W
///   per_buf  = floor(total_kbps * S / T)
///   per_edit = floor(total_kbps * W / T)
///   bitrate_i = per_row(role_i) * (h_i / 16)
///   leftover  = total_kbps - sum(bitrate_i)  (siempre >= 0)
/// El leftover de redondeo se suma a la franja más alta (la primera del
/// barrido, la de menor `y`), garantizando suma EXACTA = total_kbps.
/// Se rechaza cualquier reparto que deje alguna fila/franja con 0 kbps.
pub fn allocate_stripe_bitrates(
    total_kbps: u32,
    coded_h: u32,
    plans: &[(u32, u32, StripeRole)],
    weight_units: u64,
) -> Result<Vec<u32>> {
    if total_kbps == 0 {
        return Err("total-video-kbps debe ser > 0".into());
    }
    if coded_h == 0 || coded_h % 16 != 0 {
        return Err(format!("coded_h={coded_h} debe ser múltiplo de 16 > 0"));
    }
    if plans.is_empty() {
        return Err("no hay franjas para repartir bitrate".into());
    }
    if weight_units == 0 {
        return Err("editable-weight inválido: unidades 0".into());
    }
    let total_rows = (coded_h / 16) as u128;
    let mut rows_buf = 0u128;
    let mut rows_edit = 0u128;
    let mut expected_y = 0u32;
    for &(y, h, role) in plans {
        if h == 0 || h % 16 != 0 || y % 16 != 0 {
            return Err(format!("franja {y}:{h}: y/h deben ser múltiplos de 16 > 0"));
        }
        if y != expected_y {
            return Err(format!("franjas no contiguas: y={y} esperado {expected_y}"));
        }
        expected_y = expected_y.checked_add(h).ok_or("franjas: y+h desborda")?;
        let rows = (h / 16) as u128;
        match role {
            StripeRole::Buffer => rows_buf += rows,
            StripeRole::Editable => rows_edit += rows,
        }
    }
    if expected_y != coded_h {
        return Err(format!("franjas cubren 0..{expected_y}, esperado 0..{coded_h}"));
    }
    if rows_buf + rows_edit != total_rows {
        return Err("filas de franjas != coded_h/16".into());
    }
    let s = WEIGHT_SCALE as u128;
    let w = weight_units as u128;
    let t = rows_buf * s + rows_edit * w;
    if t == 0 {
        return Err("peso total de filas es 0".into());
    }
    let total = total_kbps as u128;
    let per_buf = if rows_buf > 0 {
        let v = total * s / t;
        if v == 0 {
            return Err(format!(
                "total-video-kbps={total_kbps} insuficiente: asigna 0 kbps a las filas buffer"
            ));
        }
        v
    } else { 0 };
    let per_edit = if rows_edit > 0 {
        let v = total * w / t;
        if v == 0 {
            return Err(format!(
                "total-video-kbps={total_kbps} insuficiente o editable-weight demasiado bajo: asigna 0 kbps a filas editables"
            ));
        }
        v
    } else { 0 };
    let mut out = Vec::with_capacity(plans.len());
    let mut sum = 0u128;
    for &(_, h, role) in plans {
        let rows = (h / 16) as u128;
        let per = match role { StripeRole::Buffer => per_buf, StripeRole::Editable => per_edit };
        let v = per.checked_mul(rows).ok_or("reparto de bitrate desborda")?;
        if v > u32::MAX as u128 {
            return Err("bitrate de franja desborda u32".into());
        }
        sum += v;
        out.push(v as u32);
    }
    if sum > total {
        return Err("error interno: reparto excede total-video-kbps".into());
    }
    let leftover = total - sum;
    if leftover > 0 {
        let first = out.first_mut().ok_or("reparto sin franjas")?;
        let v = *first as u128 + leftover;
        if v > u32::MAX as u128 {
            return Err("bitrate de franja más alta desborda u32".into());
        }
        *first = v as u32;
    }
    let check: u64 = out.iter().map(|&v| v as u64).sum();
    if check != total_kbps as u64 {
        return Err(format!("error interno: suma de bitrates {check} != {total_kbps}"));
    }
    if out.iter().any(|&v| v == 0) {
        return Err("reparto de bitrate deja alguna franja con 0 kbps".into());
    }
    Ok(out)
}

fn write_silence_audio(opts: &PrepareOptions, frame_count: u32, out: &Path) -> Result<()> {
    let dur = (frame_count as f64) / (opts.fps.max(1) as f64);
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y", "-f", "lavfi", "-i",
        &format!("anullsrc=r={}:cl={}", opts.audio_sample_rate, if opts.audio_channels == 1 { "mono" } else { "stereo" }),
        "-t", &format!("{dur:.6}"), "-c:a", "aac", "-profile:a", "aac_low",
        "-b:a", &opts.audio_bitrate, "-ar", &opts.audio_sample_rate.to_string(),
        "-ac", &opts.audio_channels.to_string(), "-f", "adts",
        out.to_str().ok_or("audio out no UTF-8")?]);
    run_checked(&mut cmd, "ffmpeg (silencio audio)")?;
    Ok(())
}

fn extract_audio_copy(opts: &PrepareOptions, out: &Path) -> Result<()> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y", "-i", opts.input.to_str().ok_or("input no UTF-8")?,
        "-vn", "-map", "0:a:0", "-c:a", "copy", "-f", "adts",
        out.to_str().ok_or("audio out no UTF-8")?]);
    run_checked(&mut cmd, "ffmpeg (copiar audio AAC-LC)")?;
    Ok(())
}

fn normalize_audio_only(opts: &PrepareOptions, out: &Path) -> Result<()> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y", "-i", opts.input.to_str().ok_or("input no UTF-8")?,
        "-vn", "-map", "0:a:0", "-c:a", "aac", "-profile:a", "aac_low",
        "-b:a", &opts.audio_bitrate,
        "-ar", &opts.audio_sample_rate.to_string(),
        "-ac", &opts.audio_channels.to_string(),
        "-f", "adts", out.to_str().ok_or("audio out no UTF-8")?]);
    run_checked(&mut cmd, "ffmpeg (normalizar audio AAC-LC)")?;
    Ok(())
}

/// Normaliza vídeo (fps/yuv420p) y, en la misma pasada, audio si hace falta o
/// lo copia sin recodificar si ya es AAC-LC 44.1 kHz estéreo.
fn normalize_video_with_audio(
    opts: &PrepareOptions, norm_video: &Path, audio_out: &Path,
    audio_probe: Option<&AudioProbeInfo>, audio_ok: bool,
) -> Result<bool> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y", "-i", opts.input.to_str().ok_or("input no UTF-8")?]);
    let vf = format!("fps={},format=yuv420p", opts.fps);
    cmd.args(["-map", "0:v:0", "-vf", &vf, "-c:v", "ffv1", "-pix_fmt", "yuv420p",
        "-f", "matroska", norm_video.to_str().ok_or("norm video no UTF-8")?]);
    let mut audio_done = false;
    if audio_probe.is_some() {
        cmd.args(["-map", "0:a:0"]);
        if audio_ok {
            cmd.args(["-c:a", "copy"]);
        } else {
            cmd.args(["-c:a", "aac", "-profile:a", "aac_low", "-b:a", &opts.audio_bitrate,
                "-ar", &opts.audio_sample_rate.to_string(),
                "-ac", &opts.audio_channels.to_string()]);
        }
        cmd.args(["-f", "adts", audio_out.to_str().ok_or("audio out no UTF-8")?]);
        audio_done = true;
    }
    run_checked(&mut cmd, "ffmpeg (normalizar vídeo en una pasada)")?;
    Ok(audio_done)
}

fn encode_stripe_raw(
    opts: &PrepareOptions, source: &Path, w: u32, y: u32, h: u32,
    bitrate_kbps: u32, level_str: &str, level_num: u32, out: &Path, tmp: &Path,
) -> Result<()> {
    let vf = format!("crop={}:{}:0:{}", w, h, y);
    match opts.encoder {
        EncoderKind::Ffmpeg => {
            let mut cmd = Command::new("ffmpeg");
            cmd.args(["-v", "error", "-y", "-i", source.to_str().ok_or("input no UTF-8")?]);
            cmd.args(["-vf", &vf, "-an", "-c:v", "libx264", "-preset", &opts.preset, "-profile:v", "high"]);
            cmd.args(["-level:v", &level_num.to_string(), "-threads", "1"]);
            cmd.args(["-b:v", &format!("{bitrate_kbps}k")]);
            cmd.args(["-pix_fmt", "yuv420p", "-x264-params", &x264_params(opts), "-f", "h264", out.to_str().ok_or("out no UTF-8")?]);
            let status = cmd.status().map_err(|e| format!("ffmpeg encode: {e}"))?;
            if !status.success() { return Err(format!("ffmpeg encode franja falló: {status:?}")); }
        }
        EncoderKind::X264Patched => {
            let bin = encoder::resolve_x264_bin(opts.x264_bin.as_deref());
            let ff_args: Vec<String> = vec![
                "-v".into(), "error".into(), "-y".into(),
                "-i".into(), source.to_string_lossy().to_string(),
                "-vf".into(), vf, "-an".into(),
                "-f".into(), "rawvideo".into(), "-pix_fmt".into(), "yuv420p".into(), "pipe:1".into(),
            ];
            let cfg = x264_config(opts, w, h, level_str, bitrate_kbps);
            encoder::pipe_ffmpeg_to_x264(&ff_args, &bin, &cfg.args(out), tmp, &format!("stripe_{}_{}", y, h))?;
        }
    }
    Ok(())
}

pub fn prepare(opts: &PrepareOptions) -> Result<Manifest> {
    validate_prepare(opts)?;
    let ranges = opts.effective_editable_ranges()?;
    let total_kbps = opts.effective_total_kbps();
    let weight_units = editable_weight_units(opts.editable_weight)?;
    let requested_audio_kbps = parse_audio_bitrate_kbps(&opts.audio_bitrate)?;

    // Probe y validación geométrica antes de crear/modificar el asset.
    let vinfo = probe_video_info(&opts.input)?;
    let w = vinfo.width;
    let h = vinfo.height;
    if w == 0 || h == 0 || w % 2 != 0 || h % 2 != 0 {
        return Err(format!("input inválido: resolución {w}x{h} debe ser par y > 0"));
    }
    let mb_w = (w + 15) / 16;
    let mb_h = (h + 15) / 16;
    let coded_w = mb_w * 16;
    let coded_h = mb_h * 16;
    let plans = build_stripe_plans(&ranges, coded_h)?;
    let bitrates = allocate_stripe_bitrates(total_kbps, coded_h, &plans, weight_units)?;
    let audio_probe = probe_audio_info(&opts.input)?;

    if opts.asset_dir.exists() {
        if !opts.overwrite {
            return Err(format!("asset_dir {} ya existe (use --overwrite)", opts.asset_dir.display()));
        }
        fs::remove_dir_all(&opts.asset_dir).map_err(|e| format!("limpiando {}: {e}", opts.asset_dir.display()))?;
    }
    fs::create_dir_all(&opts.asset_dir).map_err(|e| format!("creando {}: {e}", opts.asset_dir.display()))?;
    let tmp = opts.asset_dir.join(".prepare-tmp");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| format!("creando tmp: {e}"))?;

    let (level_str, level_num) = parse_level(opts, h);
    let x264_bin = if opts.encoder == EncoderKind::X264Patched {
        let bin = encoder::resolve_x264_bin(opts.x264_bin.as_deref());
        if !bin.is_file() { return Err(format!("x264 binario no existe: {}", bin.display())); }
        Some(bin)
    } else { None };
    let (bin_hash, patch_hash, x264_commit) = encoder::encoder_metadata(opts.encoder, x264_bin.as_deref())?;

    // Normalización mínima: una sola pasada FFmpeg si vídeo o audio no coinciden.
    let video_ok = vinfo.pix_fmt == "yuv420p" && video_fps_matches(&vinfo, opts.fps);
    let audio_ok = audio_probe.as_ref().map(|a| audio_matches(a, opts)).unwrap_or(false);
    let audio_path = opts.asset_dir.join("audio.aac");
    let norm_video = tmp.join("normalized.mkv");
    let mut video_source = opts.input.clone();
    let mut audio_done = false;
    if !video_ok {
        audio_done = normalize_video_with_audio(
            opts, &norm_video, &audio_path, audio_probe.as_ref(), audio_ok,
        )?;
        video_source = norm_video;
    } else if audio_probe.is_some() && !audio_ok {
        normalize_audio_only(opts, &audio_path)?;
        audio_done = true;
    }
    if !audio_done && audio_probe.is_some() {
        // Audio ya coincide (AAC-LC / sample rate / canales): copia sin recodificar.
        extract_audio_copy(opts, &audio_path)?;
        audio_done = true;
    }

    // SPS/PPS unificado desde una codificación de referencia de un frame.
    let (uni_sps, uni_pps, uni_annex) = encode_full_reference(
        opts, &video_source, w, h, &level_str, level_num, total_kbps, &tmp,
    )?;
    let sps_pps_path = opts.asset_dir.join("sps_pps.h264");
    fs::write(&sps_pps_path, &uni_annex).map_err(|e| format!("escribiendo sps_pps.h264: {e}"))?;

    let stripes_dir = opts.asset_dir.join("stripes");
    fs::create_dir_all(&stripes_dir).map_err(|e| format!("creando stripes/: {e}"))?;

    let mut stripes = Vec::new();
    let mut stripe_datas: Vec<(String, Vec<u8>, Vec<(usize, usize, bool)>, Sps, Pps)> = Vec::new();
    let mut edit_slot = 0u32;
    for (idx, (&(y, sh, role), &bitrate_kbps)) in plans.iter().zip(bitrates.iter()).enumerate() {
        let vis_h = (y + sh).min(h).saturating_sub(y);
        if vis_h == 0 {
            return Err(format!("franja {y}:{sh} sin filas visibles"));
        }
        let tag = match role { StripeRole::Buffer => "buf", StripeRole::Editable => "edit" };
        let id = format!("{idx:02}_{tag}_{y}_{sh}");
        let rel_file = format!("stripes/{id}.h264");
        let out = opts.asset_dir.join(&rel_file);
        encode_stripe_raw(opts, &video_source, w, y, vis_h, bitrate_kbps, &level_str, level_num, &out, &tmp)?;
        let data = fs::read(&out).map_err(|e| format!("leyendo {}: {e}", out.display()))?;
        let (psps, ppps) = extract_sps_pps(&data)?;
        validate_sps_compatible(&psps, &uni_sps).map_err(|e| format!("{id}: {e}"))?;
        validate_pps_compatible(&ppps, &uni_pps).map_err(|e| format!("{id}: {e}"))?;
        let exp_mb_h = sh / 16;
        if psps.mb_height() != exp_mb_h {
            return Err(format!("{id}: SPS mb_height {} != esperado {}", psps.mb_height(), exp_mb_h));
        }
        let exp_crop = (exp_mb_h * 16 - vis_h) / 2;
        if psps.frame_crop_bottom_offset != exp_crop || psps.frame_crop_left_offset != 0
            || psps.frame_crop_right_offset != 0 || psps.frame_crop_top_offset != 0 {
            return Err(format!("{id}: SPS crop inesperado (bottom={} esperado {exp_crop})", psps.frame_crop_bottom_offset));
        }
        let spans = vcl_frame_spans(&data)?;
        let slot = match role {
            StripeRole::Editable => { let s = edit_slot; edit_slot += 1; Some(s) }
            StripeRole::Buffer => None,
        };
        stripes.push(StripeInfo {
            id: id.clone(), name: id.clone(), role, file: rel_file,
            y, h: sh, visible_h: vis_h,
            mb_y: y / 16, mb_h: exp_mb_h, first_mb: (y / 16) * mb_w,
            bitrate_kbps: Some(bitrate_kbps), slot,
        });
        stripe_datas.push((id, data, spans, psps, ppps));
    }

    // Verificar que todas las piezas tienen el mismo número de frames y patrón IDR.
    let frame_count = stripe_datas.first().map(|x| x.2.len()).unwrap_or(0);
    if frame_count == 0 {
        return Err("no se generó ninguna franja con frames".into());
    }
    for (name, _, spans, _, _) in &stripe_datas {
        if spans.len() != frame_count {
            return Err(format!("{name}: frames VCL {} != frame_count {}", spans.len(), frame_count));
        }
        for (i, (_, _, key)) in spans.iter().enumerate() {
            let expect_key = i as u32 % opts.gop == 0;
            if *key != expect_key {
                return Err(format!("{name}: frame {i} key={key} pero se esperaba {expect_key} (GOP={})", opts.gop));
            }
        }
    }

    // Construir GOPs.
    let mut gops = Vec::new();
    let mut gindex = 0u32;
    let mut start = 0usize;
    while start < frame_count {
        let count = (opts.gop as usize).min(frame_count - start);
        let mut gstripes = Vec::new();
        for (name, _data, spans, _, _) in &stripe_datas {
            let mut frames = Vec::with_capacity(count);
            for i in start..start + count {
                let (off, len, key) = spans[i];
                frames.push(FrameIdx { offset: off as u64, length: len as u64, key });
            }
            gstripes.push(GopStripe { name: name.clone(), frames });
        }
        gops.push(GopInfo { index: gindex, start_frame: start as u32, frame_count: count as u32, stripes: gstripes });
        start += count;
        gindex += 1;
    }

    if !audio_done {
        write_silence_audio(opts, frame_count as u32, &audio_path)?;
    }

    let audio_bitrate_kbps = if audio_ok {
        audio_probe.as_ref()
            .and_then(|a| a.bit_rate)
            .map(|b| ((b + 500) / 1000) as u32)
            .filter(|v| *v > 0)
            .unwrap_or(requested_audio_kbps)
    } else {
        requested_audio_kbps
    };

    // Checksums y manifest.
    let mut checksums = Vec::new();
    for st in &stripes {
        let hsh = sha256_file_hex(&opts.asset_dir.join(&st.file))?;
        checksums.push((st.file.clone(), format!("sha256:{hsh}")));
    }
    checksums.push(("sps_pps.h264".into(), format!("sha256:{}", sha256_file_hex(&sps_pps_path)?)));
    checksums.push(("audio.aac".into(), format!("sha256:{}", sha256_file_hex(&audio_path)?)));

    let first_edit = stripes.iter().find(|s| s.role == StripeRole::Editable);
    let manifest = Manifest {
        schema_version: 2,
        version: 2,
        source: opts.input.to_string_lossy().to_string(),
        logical_w: w, logical_h: h,
        coded_w, coded_h, mb_w, mb_h,
        crop_left: 0, crop_right: 0, crop_top: 0,
        crop_bottom: uni_sps.frame_crop_bottom_offset,
        fps: opts.fps, gop: opts.gop,
        stripe_y: first_edit.map(|s| s.y).unwrap_or(0),
        stripe_h: first_edit.map(|s| s.h).unwrap_or(0),
        deblock_idc: opts.deblock_idc,
        preset: opts.preset.clone(),
        crf: None,
        bitrate_kbps: Some(total_kbps),
        level: level_str, profile: "high".into(),
        encoder: opts.encoder.as_str().into(),
        strict_vertical_bounds: opts.encoder.strict_vertical_bounds(),
        encoder_binary_sha256: bin_hash,
        encoder_patch_sha256: patch_hash,
        x264_commit,
        frame_count: frame_count as u32,
        total_video_kbps: Some(total_kbps),
        editable_weight: Some(opts.editable_weight),
        audio: Some(AudioInfo {
            file: "audio.aac".into(),
            codec: "aac-lc".into(),
            sample_rate: opts.audio_sample_rate,
            channels: opts.audio_channels,
            bitrate_kbps: audio_bitrate_kbps,
        }),
        stripes, gops, checksums,
    };
    manifest.validate_stripes()?;
    manifest.save_file(&opts.asset_dir.join("manifest.json"))?;
    let _ = fs::remove_dir_all(&tmp);
    Ok(manifest)
}

pub fn validate_prepare(opts: &PrepareOptions) -> Result<()> {
    if opts.fps == 0 { return Err("fps debe ser > 0".into()); }
    if opts.gop == 0 { return Err("gop debe ser > 0".into()); }
    if opts.deblock_idc != 1 && opts.deblock_idc != 2 {
        return Err("deblock idc debe ser 1 o 2".into());
    }
    if opts.audio_sample_rate == 0 { return Err("audio-sample-rate debe ser > 0".into()); }
    if opts.audio_channels != 1 && opts.audio_channels != 2 {
        return Err("audio-channels debe ser 1 o 2".into());
    }
    parse_audio_bitrate_kbps(&opts.audio_bitrate)?;
    let total = opts.effective_total_kbps();
    if total == 0 { return Err("total-video-kbps debe ser > 0".into()); }
    editable_weight_units(opts.editable_weight)?;
    opts.effective_editable_ranges()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plans_720() -> Vec<(u32, u32, StripeRole)> {
        vec![
            (0, 128, StripeRole::Buffer),
            (128, 64, StripeRole::Editable),
            (192, 528, StripeRole::Buffer),
        ]
    }

    fn plans_1080() -> Vec<(u32, u32, StripeRole)> {
        vec![
            (0, 128, StripeRole::Buffer),
            (128, 64, StripeRole::Editable),
            (192, 896, StripeRole::Buffer),
        ]
    }

    #[test]
    fn allocation_720p_exact_and_rows() {
        let plans = plans_720();
        assert_eq!(plans.iter().map(|p| p.1 / 16).sum::<u32>(), 45);
        let b = allocate_stripe_bitrates(1800, 720, &plans, editable_weight_units(1.0).unwrap()).unwrap();
        assert_eq!(b, vec![320, 160, 1320]);
        assert_eq!(b.iter().sum::<u32>(), 1800);
        let b2 = allocate_stripe_bitrates(1000, 720, &plans, editable_weight_units(1.0).unwrap()).unwrap();
        assert_eq!(b2.iter().sum::<u32>(), 1000);
        // 1000/45 = 22 por fila; leftover 10 va a la franja más alta (y=0).
        assert_eq!(b2, vec![8 * 22 + 10, 4 * 22, 33 * 22]);
    }

    #[test]
    fn allocation_1080p_exact_68_rows() {
        let plans = plans_1080();
        assert_eq!(plans.iter().map(|p| p.1 / 16).sum::<u32>(), 68);
        for total in [980u32, 2000, 4000, 7777] {
            let b = allocate_stripe_bitrates(total, 1088, &plans, editable_weight_units(1.0).unwrap()).unwrap();
            assert_eq!(b.iter().sum::<u32>(), total, "total {total}");
            assert_eq!(b.len(), 3);
            assert!(b.iter().all(|&v| v > 0));
        }
        let b = allocate_stripe_bitrates(2000, 1088, &plans, editable_weight_units(1.0).unwrap()).unwrap();
        // 2000/68 = 29 por fila, leftover 28 a la primera franja.
        assert_eq!(b, vec![8 * 29 + 28, 4 * 29, 56 * 29]);
    }

    #[test]
    fn allocation_weight_renormalizes_buffers_and_is_exact() {
        let plans = plans_720();
        let w2 = editable_weight_units(2.0).unwrap();
        let b = allocate_stripe_bitrates(1800, 720, &plans, w2).unwrap();
        assert_eq!(b.iter().sum::<u32>(), 1800);
        // 41 filas buffer + 4 editables*2 = 49 unidades ponderadas.
        let per_buf = 1800u64 * WEIGHT_SCALE / (49 * WEIGHT_SCALE);
        let per_edit = 1800u64 * (2 * WEIGHT_SCALE) / (49 * WEIGHT_SCALE);
        assert_eq!(per_buf, 36);
        assert_eq!(per_edit, 73);
        assert_eq!(b, vec![8 * 36 + 32, 4 * 73, 33 * 36]);
        assert!(b[1] / 4 > b[0] / 8);
        // Peso muy alto con total pequeño deja buffers a 0 => rechazo.
        let huge = editable_weight_units(1_000_000.0).unwrap();
        assert!(allocate_stripe_bitrates(10, 720, &plans, huge).is_err());
    }

    #[test]
    fn allocation_rejects_impossible_inputs() {
        let plans = plans_720();
        let w = editable_weight_units(1.0).unwrap();
        assert!(allocate_stripe_bitrates(0, 720, &plans, w).is_err());
        assert_eq!(allocate_stripe_bitrates(45, 720, &plans, w).unwrap(), vec![8, 4, 33]);
        // 44/45 => per_row=0 -> rechazo.
        assert!(allocate_stripe_bitrates(44, 720, &plans, w).is_err());
        assert!(editable_weight_units(0.0).is_err());
        assert!(editable_weight_units(-1.0).is_err());
        assert!(editable_weight_units(f32::NAN).is_err());
        assert!(allocate_stripe_bitrates(1800, 720, &plans[..2], w).is_err());
    }

    #[test]
    fn editable_ranges_parse_and_validate() {
        assert!(validate_editable_ranges(&[(128, 64)]).is_ok());
        assert!(validate_editable_ranges(&[(0, 32), (64, 16)]).is_ok());
        assert!(validate_editable_ranges(&[(128, 64), (128, 32)]).is_err());
        assert!(validate_editable_ranges(&[(128, 64), (160, 32)]).is_err());
        assert!(validate_editable_ranges(&[(130, 64)]).is_err());
        assert!(validate_editable_ranges(&[(128, 0)]).is_err());
        let plans = build_stripe_plans(&[(128, 64), (256, 32)], 720).unwrap();
        assert_eq!(plans, vec![
            (0, 128, StripeRole::Buffer),
            (128, 64, StripeRole::Editable),
            (192, 64, StripeRole::Buffer),
            (256, 32, StripeRole::Editable),
            (288, 432, StripeRole::Buffer),
        ]);
        assert_eq!(plans.iter().map(|p| p.1).sum::<u32>(), 720);
        assert!(build_stripe_plans(&[(704, 32)], 720).is_err());
        let p1080 = build_stripe_plans(&[(128, 64)], 1088).unwrap();
        assert_eq!(p1080, vec![
            (0, 128, StripeRole::Buffer),
            (128, 64, StripeRole::Editable),
            (192, 896, StripeRole::Buffer),
        ]);
    }

    #[test]
    fn fps_rational_matching() {
        assert!(fps_matches("24/1", 24));
        assert!(fps_matches("48/2", 24));
        assert!(!fps_matches("30/1", 24));
        assert!(!fps_matches("24000/1001", 24));
        assert!(!fps_matches("", 24));
    }
}
