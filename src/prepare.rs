use crate::bitstream::annex_b::{parse_access_units, parse_annex_b};
use crate::encoder::{self, EncoderKind, X264EncodeConfig};
use crate::bitstream::pps::Pps;
use crate::bitstream::slice_header::{validate_pps_compatible, validate_sps_compatible};
use crate::bitstream::sps::Sps;
use crate::manifest::{FrameIdx, GopInfo, GopStripe, Manifest, StripeInfo};
use crate::sha256::sha256_file_hex;
use crate::Result;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct PrepareOptions {
    pub input: PathBuf,
    pub asset_dir: PathBuf,
    pub stripe_y: u32,
    pub stripe_h: u32,
    pub fps: u32,
    pub gop: u32,
    pub audio_bitrate: String,
    pub audio_sample_rate: u32,
    pub audio_channels: u32,
    pub level: String,
    pub crf: Option<f64>,
    pub bitrate_kbps: Option<u32>,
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
            stripe_y, stripe_h, fps: 24, gop: 48,
            audio_bitrate: "160k".into(), audio_sample_rate: 44100, audio_channels: 2,
            level: "auto".into(), crf: Some(18.0), bitrate_kbps: None,
            preset: "medium".into(), deblock_idc: 2, overwrite: false,
            encoder: EncoderKind::Ffmpeg, x264_bin: None,
        }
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

pub fn probe_video(input: &Path) -> Result<(u32, u32, u32, String)> {
    let out = run_checked(
        Command::new("ffprobe").args([
            "-v", "error", "-select_streams", "v:0",
            "-show_entries", "stream=width,height,nb_frames,r_frame_rate",
            "-of", "default=noprint_wrappers=1", input.to_str().ok_or("ruta input no UTF-8")?,
        ]),
        "ffprobe",
    )?;
    let text = String::from_utf8_lossy(&out);
    let mut w = None; let mut h = None; let mut nb = None; let mut fr = None;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("width=") { w = v.parse::<u32>().ok(); }
        else if let Some(v) = line.strip_prefix("height=") { h = v.parse::<u32>().ok(); }
        else if let Some(v) = line.strip_prefix("nb_frames=") { nb = v.parse::<u32>().ok(); }
        else if let Some(v) = line.strip_prefix("r_frame_rate=") { fr = Some(v.to_string()); }
    }
    Ok((w.ok_or("ffprobe: sin width")?, h.ok_or("ffprobe: sin height")?, nb.ok_or("ffprobe: sin nb_frames")?, fr.unwrap_or_default()))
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

fn rate_args(opts: &PrepareOptions) -> Vec<String> {
    if let Some(kbps) = opts.bitrate_kbps {
        vec!["-b:v".into(), format!("{kbps}k")]
    } else {
        vec!["-crf".into(), opts.crf.unwrap_or(18.0).to_string()]
    }
}

fn x264_config(opts: &PrepareOptions, width: u32, height: u32, level: &str) -> X264EncodeConfig {
    X264EncodeConfig {
        width, height, fps: opts.fps, gop: opts.gop, level: level.to_string(),
        preset: opts.preset.clone(), crf: opts.crf, bitrate_kbps: opts.bitrate_kbps,
        deblock_idc: opts.deblock_idc,
        strict_vertical_bounds: opts.encoder.strict_vertical_bounds(),
        rc_lookahead: encoder::RC_LOOKAHEAD,
        chroma_qp_offset: 0,
    }
}

fn encode_full_reference(opts: &PrepareOptions, logical_w: u32, logical_h: u32, level_str: &str, level_num: u32, tmp: &Path) -> Result<(Sps, Pps, Vec<u8>)> {
    let out = tmp.join("unified_ref.h264");
    let vf = format!("fps={},format=yuv420p", opts.fps);
    match opts.encoder {
        EncoderKind::Ffmpeg => {
            let mut cmd = Command::new("ffmpeg");
            cmd.args(["-v", "error", "-y", "-i", opts.input.to_str().ok_or("input no UTF-8")?]);
            cmd.args(["-vf", &vf, "-an", "-frames:v", "1", "-c:v", "libx264", "-preset", &opts.preset, "-profile:v", "high"]);
            cmd.args(["-level:v", &level_num.to_string(), "-threads", "1"]);
            for a in rate_args(opts) { cmd.arg(a); }
            cmd.args(["-pix_fmt", "yuv420p", "-x264-params", &x264_params(opts), "-f", "h264", out.to_str().ok_or("out no UTF-8")?]);
            run_checked(&mut cmd, "ffmpeg (SPS/PPS unificado)")?;
        }
        EncoderKind::X264Patched => {
            let bin = encoder::resolve_x264_bin(opts.x264_bin.as_deref());
            let ff_args: Vec<String> = vec![
                "-v".into(), "error".into(), "-y".into(),
                "-i".into(), opts.input.to_string_lossy().to_string(),
                "-vf".into(), vf, "-frames:v".into(), "1".into(), "-an".into(),
                "-f".into(), "rawvideo".into(), "-pix_fmt".into(), "yuv420p".into(), "pipe:1".into(),
            ];
            let cfg = x264_config(opts, logical_w, logical_h, level_str);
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

fn write_audio(opts: &PrepareOptions, frame_count: u32, out: &Path) -> Result<()> {
    let input = opts.input.to_str().ok_or("input no UTF-8")?;
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y", "-i", input, "-vn", "-c:a", "aac", "-b:a", &opts.audio_bitrate,
        "-ar", &opts.audio_sample_rate.to_string(), "-ac", &opts.audio_channels.to_string(), "-f", "adts",
        out.to_str().ok_or("audio out no UTF-8")?]);
    let res = cmd.output().map_err(|e| format!("ffmpeg audio: {e}"))?;
    if res.status.success() { return Ok(()); }
    // Si la entrada no tiene audio, generar silencio de la duración del vídeo.
    let dur = (frame_count as f64) / (opts.fps.max(1) as f64);
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y", "-f", "lavfi", "-i",
        &format!("anullsrc=r={}:cl={}", opts.audio_sample_rate, if opts.audio_channels == 1 { "mono" } else { "stereo" }),
        "-t", &format!("{dur:.6}"), "-c:a", "aac", "-b:a", &opts.audio_bitrate, "-f", "adts",
        out.to_str().ok_or("audio out no UTF-8")?]);
    run_checked(&mut cmd, "ffmpeg (silencio audio)")?;
    Ok(())
}

pub fn prepare(opts: &PrepareOptions) -> Result<Manifest> {
    validate_prepare(opts)?;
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

    // Probe y validación geométrica.
    let (w, h, probe_frames, _fr) = probe_video(&opts.input)?;
    let mb_w = (w + 15) / 16;
    let mb_h = (h + 15) / 16;
    if opts.stripe_y % 16 != 0 || opts.stripe_h % 16 != 0 {
        return Err("stripe-y y stripe-h deben ser múltiplos de 16".into());
    }
    if opts.stripe_y >= h || opts.stripe_y + opts.stripe_h > h {
        return Err(format!("franja editable fuera de la imagen lógica (y={} h={} H={})", opts.stripe_y, opts.stripe_h, h));
    }
    let (level_str, level_num) = parse_level(opts, h);
    let x264_bin = if opts.encoder == EncoderKind::X264Patched {
        let bin = encoder::resolve_x264_bin(opts.x264_bin.as_deref());
        if !bin.is_file() { return Err(format!("x264 binario no existe: {}", bin.display())); }
        Some(bin)
    } else { None };
    let (bin_hash, patch_hash, x264_commit) = encoder::encoder_metadata(opts.encoder, x264_bin.as_deref())?;

    // SPS/PPS unificado desde una codificación de referencia de un frame.
    let (uni_sps, uni_pps, uni_annex) = encode_full_reference(opts, w, h, &level_str, level_num, &tmp)?;
    let sps_pps_path = opts.asset_dir.join("sps_pps.h264");
    fs::write(&sps_pps_path, &uni_annex).map_err(|e| format!("escribiendo sps_pps.h264: {e}"))?;

    let mut stripe_defs: Vec<(&str, String, u32, u32, u32, u32)> = Vec::new(); // name,file,y,visible_h,mb_y,mb_h
    if opts.stripe_y > 0 {
        let vis = opts.stripe_y;
        stripe_defs.push(("top", "top.h264".into(), 0, vis, 0, (vis + 15) / 16));
    }
    let mid_vis = opts.stripe_h.min(h - opts.stripe_y);
    let mid_mb_y = opts.stripe_y / 16;
    stripe_defs.push(("mid", "mid.h264".into(), opts.stripe_y, mid_vis, mid_mb_y, (mid_vis + 15) / 16));
    let bot_y = opts.stripe_y + opts.stripe_h;
    if bot_y < h {
        let vis = h - bot_y;
        stripe_defs.push(("bot", "bot.h264".into(), bot_y, vis, bot_y / 16, (vis + 15) / 16));
    }

    let mut stripes = Vec::new();
    let mut stripe_datas: Vec<(String, Vec<u8>, Vec<(usize, usize, bool)>, Sps, Pps)> = Vec::new();
    for (name, file, y, vis_h, mb_y, mb_h) in &stripe_defs {
        let out = opts.asset_dir.join(file);
        // encode_stripe usa opts.logical_w_helper(): set temporalmente vía wrapper local.
        encode_stripe_raw(opts, w, *y, *vis_h, &level_str, level_num, &out, &tmp)?;
        let data = fs::read(&out).map_err(|e| format!("leyendo {}: {e}", out.display()))?;
        let (psps, ppps) = extract_sps_pps(&data)?;
        validate_sps_compatible(&psps, &uni_sps).map_err(|e| format!("{name}: {e}"))?;
        validate_pps_compatible(&ppps, &uni_pps).map_err(|e| format!("{name}: {e}"))?;
        if psps.mb_height() != *mb_h {
            return Err(format!("{name}: SPS mb_height {} != esperado {}", psps.mb_height(), mb_h));
        }
        let exp_crop = (*mb_h * 16 - *vis_h) / 2;
        if psps.frame_crop_bottom_offset != exp_crop || psps.frame_crop_left_offset != 0
            || psps.frame_crop_right_offset != 0 || psps.frame_crop_top_offset != 0 {
            return Err(format!("{name}: SPS crop inesperado (bottom={} esperado {exp_crop})", psps.frame_crop_bottom_offset));
        }
        let spans = vcl_frame_spans(&data)?;
        stripes.push(StripeInfo {
            name: (*name).into(), file: file.clone(), y: *y, visible_h: *vis_h,
            mb_y: *mb_y, mb_h: *mb_h, first_mb: *mb_y * mb_w,
        });
        stripe_datas.push((( *name).into(), data, spans, psps, ppps));
    }

    // Verificar que todas las piezas tienen el mismo número de frames y patrón IDR.
    let frame_count = probe_frames;
    for (name, _, spans, _, _) in &stripe_datas {
        if spans.len() != frame_count as usize {
            return Err(format!("{name}: frames VCL {} != frame_count {}", spans.len(), frame_count));
        }
        for (i, (_, _, key)) in spans.iter().enumerate() {
            let expect_key = i as u32 % opts.gop == 0;
            if *key != expect_key {
                return Err(format!("{name}: frame {i} key={key} pero se esperaba {expect_key} (GOP={})", opts.gop));
            }
        }
    }
    if stripe_datas.is_empty() { return Err("no se generó ninguna franja".into()); }

    // Construir GOPs.
    let mut gops = Vec::new();
    let mut gindex = 0u32;
    let mut start = 0usize;
    while start < frame_count as usize {
        let count = (opts.gop as usize).min(frame_count as usize - start);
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

    // Audio.
    let audio_path = opts.asset_dir.join("audio.aac");
    write_audio(opts, frame_count, &audio_path)?;

    // Checksums y manifest.
    let mut checksums = Vec::new();
    for (_, file, _, _, _, _) in &stripe_defs {
        let hsh = sha256_file_hex(&opts.asset_dir.join(file))?;
        checksums.push((file.clone(), format!("sha256:{hsh}")));
    }
    checksums.push(("sps_pps.h264".into(), format!("sha256:{}", sha256_file_hex(&sps_pps_path)?)));
    checksums.push(("audio.aac".into(), format!("sha256:{}", sha256_file_hex(&audio_path)?)));

    let manifest = Manifest {
        version: 2,
        source: opts.input.to_string_lossy().to_string(),
        logical_w: w, logical_h: h,
        coded_w: mb_w * 16, coded_h: mb_h * 16,
        mb_w, mb_h,
        crop_left: 0, crop_right: 0, crop_top: 0,
        crop_bottom: uni_sps.frame_crop_bottom_offset,
        fps: opts.fps, gop: opts.gop,
        stripe_y: opts.stripe_y, stripe_h: opts.stripe_h,
        deblock_idc: opts.deblock_idc,
        preset: opts.preset.clone(),
        crf: if opts.bitrate_kbps.is_some() { None } else { Some(opts.crf.unwrap_or(18.0)) },
        bitrate_kbps: opts.bitrate_kbps,
        level: level_str, profile: "high".into(),
        encoder: opts.encoder.as_str().into(),
        strict_vertical_bounds: opts.encoder.strict_vertical_bounds(),
        encoder_binary_sha256: bin_hash,
        encoder_patch_sha256: patch_hash,
        x264_commit,
        frame_count, stripes, gops, checksums,
    };
    manifest.save_file(&opts.asset_dir.join("manifest.json"))?;
    let _ = fs::remove_dir_all(&tmp);
    Ok(manifest)
}

fn encode_stripe_raw(opts: &PrepareOptions, w: u32, y: u32, h: u32, level_str: &str, level_num: u32, out: &Path, tmp: &Path) -> Result<()> {
    let vf = format!("crop={}:{}:0:{},fps={},format=yuv420p", w, h, y, opts.fps);
    match opts.encoder {
        EncoderKind::Ffmpeg => {
            let mut cmd = Command::new("ffmpeg");
            cmd.args(["-v", "error", "-y", "-i", opts.input.to_str().ok_or("input no UTF-8")?]);
            cmd.args(["-vf", &vf, "-an", "-c:v", "libx264", "-preset", &opts.preset, "-profile:v", "high"]);
            cmd.args(["-level:v", &level_num.to_string(), "-threads", "1"]);
            for a in rate_args(opts) { cmd.arg(a); }
            cmd.args(["-pix_fmt", "yuv420p", "-x264-params", &x264_params(opts), "-f", "h264", out.to_str().ok_or("out no UTF-8")?]);
            let status = cmd.status().map_err(|e| format!("ffmpeg encode: {e}"))?;
            if !status.success() { return Err(format!("ffmpeg encode franja falló: {status:?}")); }
        }
        EncoderKind::X264Patched => {
            let bin = encoder::resolve_x264_bin(opts.x264_bin.as_deref());
            let ff_args: Vec<String> = vec![
                "-v".into(), "error".into(), "-y".into(),
                "-i".into(), opts.input.to_string_lossy().to_string(),
                "-vf".into(), vf, "-an".into(),
                "-f".into(), "rawvideo".into(), "-pix_fmt".into(), "yuv420p".into(), "pipe:1".into(),
            ];
            let cfg = x264_config(opts, w, h, level_str);
            encoder::pipe_ffmpeg_to_x264(&ff_args, &bin, &cfg.args(out), tmp, &format!("stripe_{}_{}", y, h))?;
        }
    }
    Ok(())
}

pub fn validate_prepare(opts: &PrepareOptions) -> Result<()> {
    if opts.fps == 0 { return Err("fps debe ser > 0".into()); }
    if opts.gop == 0 { return Err("gop debe ser > 0".into()); }
    if opts.stripe_h == 0 { return Err("stripe-h debe ser > 0".into()); }
    if opts.stripe_y % 16 != 0 || opts.stripe_h % 16 != 0 {
        return Err("stripe-y y stripe-h deben ser múltiplos de 16".into());
    }
    if opts.deblock_idc != 1 && opts.deblock_idc != 2 {
        return Err("deblock idc debe ser 1 o 2".into());
    }
    Ok(())
}
