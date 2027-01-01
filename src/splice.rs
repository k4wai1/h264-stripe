use crate::bitstream::annex_b::parse_annex_b;
use crate::bitstream::pps::Pps;
use crate::bitstream::slice_header::{parse_slice_header, rewrite_slice, validate_pps_compatible, validate_sps_compatible, RewriteParams};
use crate::bitstream::sps::Sps;
use crate::encoder::{self, EncoderKind, X264EncodeConfig};
use crate::manifest::{FrameIdx, Manifest};
use crate::overlay::{paint_blink, paint_text, Region};
use crate::prepare::{extract_sps_pps, vcl_frame_spans};
use crate::Result;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditMode { Noop, Text, Blink }

#[derive(Debug, Clone)]
pub struct SpliceOptions {
    pub asset_dir: PathBuf,
    pub out: String,
    pub mode: EditMode,
    pub region: Option<Region>,
    pub text: Option<String>,
    pub mux_audio: bool,
    pub mux_format: Option<String>,
    pub repeat_sps_pps_every_idr: bool,
    pub deblock_override: Option<u32>,
    pub chunk_frames: u32,
    pub keep_intermediate: bool,
    pub encoder: Option<EncoderKind>,
    pub x264_bin: Option<PathBuf>,
}

impl SpliceOptions {
    pub fn noop(asset_dir: impl Into<PathBuf>, out: impl Into<String>) -> Self {
        SpliceOptions {
            asset_dir: asset_dir.into(), out: out.into(), mode: EditMode::Noop,
            region: None, text: None, mux_audio: false, mux_format: None,
            repeat_sps_pps_every_idr: true, deblock_override: None,
            chunk_frames: 48, keep_intermediate: false,
            encoder: None, x264_bin: None,
        }
    }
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
                EditMode::Text => paint_text(frame, width, height, region, &text)?,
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

fn write_annex_output(out: &str, data: &[u8], opts: &SpliceOptions, m: &Manifest) -> Result<()> {
    if out == "-" {
        if opts.mux_audio { return Err("--mux-audio no es compatible con --out -".into()); }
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
    if opts.mux_audio {
        let audio = opts.asset_dir.join("audio.aac");
        if !audio.exists() { let _ = fs::remove_file(&tmp); return Err("--mux-audio: falta audio.aac".into()); }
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

pub fn splice(opts: &SpliceOptions) -> Result<()> {
    let m = Manifest::load_file(&opts.asset_dir.join("manifest.json"))?;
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

    let mut stripe_names: Vec<&str> = m.stripes.iter().map(|s| s.name.as_str()).collect();
    // Orden canónico de barrido.
    let order = ["top", "mid", "bot"];
    stripe_names.sort_by_key(|n| order.iter().position(|o| o == n).unwrap_or(99));
    if !stripe_names.contains(&"mid") { return Err("manifest sin franja mid".into()); }

    struct Piece { name: String, info_first_mb: u32, data: Vec<u8>, sps: Sps, pps: Pps, frames: Vec<FrameIdx> }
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
