use crate::bitstream::annex_b::{parse_access_units, parse_annex_b};
use crate::bitstream::slice_header::{validate_pps_compatible, validate_sps_compatible};
use crate::manifest::Manifest;
use crate::prepare::{extract_sps_pps, run_checked, vcl_frame_spans};
use crate::sha256::sha256_file_hex;
use crate::Result;
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone)]
pub struct InputInfo {
    pub annex_len: usize,
    pub profile_idc: u8,
    pub level_idc: u8,
    pub mb_w: u32,
    pub mb_h: u32,
    pub coded_w: u32,
    pub coded_h: u32,
    pub visible_w: u32,
    pub visible_h: u32,
    pub crop_bottom: u32,
    pub poc_type: u32,
    pub max_frame_num: u32,
    pub max_num_ref_frames: u32,
    pub cabac: bool,
    pub pic_init_qp_minus26: i32,
    pub chroma_qp_index_offset: i32,
    pub deblock_ctrl: bool,
    pub transform_8x8: bool,
    pub frames: usize,
    pub idr_frames: Vec<usize>,
}

pub fn read_annex_b(input: &Path) -> Result<Vec<u8>> {
    let ext = input.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if matches!(ext.as_str(), "h264" | "264" | "avc" | "annexb") {
        return fs::read(input).map_err(|e| format!("leyendo {}: {e}", input.display()));
    }
    let out = run_checked(
        Command::new("ffmpeg").args([
            "-v", "error", "-i", input.to_str().ok_or("input no UTF-8")?,
            "-map", "0:v:0", "-c:v", "copy", "-bsf:v", "h264_mp4toannexb", "-f", "h264", "-",
        ]),
        "ffmpeg (extraer Annex B)",
    )?;
    if out.is_empty() { return Err("ffmpeg no devolvió flujo H.264".into()); }
    Ok(out)
}

pub fn inspect_annex(data: &[u8]) -> Result<InputInfo> {
    let (sps, pps) = extract_sps_pps(data)?;
    let spans = vcl_frame_spans(data)?;
    let idr_frames = spans.iter().enumerate().filter(|(_, (_, _, k))| *k).map(|(i, _)| i).collect();
    Ok(InputInfo {
        annex_len: data.len(), profile_idc: sps.profile_idc, level_idc: sps.level_idc,
        mb_w: sps.mb_width(), mb_h: sps.mb_height(), coded_w: sps.coded_width(), coded_h: sps.coded_height(),
        visible_w: sps.visible_width(), visible_h: sps.visible_height(),
        crop_bottom: sps.frame_crop_bottom_offset, poc_type: sps.pic_order_cnt_type,
        max_frame_num: sps.max_frame_num(), max_num_ref_frames: sps.max_num_ref_frames,
        cabac: pps.entropy_coding_mode_flag, pic_init_qp_minus26: pps.pic_init_qp_minus26,
        chroma_qp_index_offset: pps.chroma_qp_index_offset,
        deblock_ctrl: pps.deblocking_filter_control_present_flag,
        transform_8x8: pps.transform_8x8_mode_flag,
        frames: spans.len(), idr_frames,
    })
}

pub fn inspect_asset(dir: &Path, json: bool) -> Result<()> {
    let m = Manifest::load_file(&dir.join("manifest.json"))?;
    // Validar checksums.
    for (name, expected) in &m.checksums {
        let path = dir.join(name);
        let actual = format!("sha256:{}", sha256_file_hex(&path)?);
        if &actual != expected {
            return Err(format!("checksum {name} no coincide: {actual} != {expected}"));
        }
    }
    let uni_data = fs::read(dir.join("sps_pps.h264")).map_err(|e| format!("sps_pps.h264: {e}"))?;
    let (usps, upps) = extract_sps_pps(&uni_data)?;
    let mut stripe_checks = Vec::new();
    for st in &m.stripes {
        let d = fs::read(dir.join(&st.file)).map_err(|e| format!("{}: {e}", st.file))?;
        let (sps, pps) = extract_sps_pps(&d)?;
        validate_sps_compatible(&sps, &usps)?;
        validate_pps_compatible(&pps, &upps)?;
        let spans = vcl_frame_spans(&d)?;
        if spans.len() != m.frame_count as usize {
            return Err(format!("{}: VCL {} != manifest {}", st.file, spans.len(), m.frame_count));
        }
        stripe_checks.push((st.name.clone(), spans.len()));
    }
    let nals = parse_annex_b(&uni_data)?;
    let aus = parse_access_units(&uni_data, &nals)?;
    if json {
        let mut s = String::new();
        s.push_str("{\n");
        s.push_str(&format!("  \"source\": \"{}\",\n", m.source.replace('"', "\\\"")));
        s.push_str(&format!("  \"logical\": [{} , {}],\n", m.logical_w, m.logical_h));
        s.push_str(&format!("  \"coded\": [{}, {}],\n", m.coded_w, m.coded_h));
        s.push_str(&format!("  \"mb\": [{}, {}],\n", m.mb_w, m.mb_h));
        s.push_str(&format!("  \"crop_bottom\": {},\n", m.crop_bottom));
        s.push_str(&format!("  \"fps\": {}, \"gop\": {}, \"frame_count\": {},\n", m.fps, m.gop, m.frame_count));
        s.push_str(&format!("  \"profile_idc\": {}, \"level_idc\": {},\n", usps.profile_idc, usps.level_idc));
        s.push_str(&format!("  \"pic_order_cnt_type\": {}, \"cabac\": {},\n", usps.pic_order_cnt_type, upps.entropy_coding_mode_flag));
        s.push_str(&format!("  \"pic_init_qp_minus26\": {}, \"chroma_qp_index_offset\": {},\n", upps.pic_init_qp_minus26, upps.chroma_qp_index_offset));
        s.push_str(&format!("  \"deblock_idc\": {}, \"unified_nals\": {},\n", m.deblock_idc, nals.len()));
        s.push_str("  \"stripes\": [");
        for (i, (n, c)) in stripe_checks.iter().enumerate() {
            if i > 0 { s.push_str(", "); }
            s.push_str(&format!("{{\"name\": \"{n}\", \"frames\": {c}}}"));
        }
        s.push_str("]\n}\n");
        print!("{s}");
    } else {
        println!("asset: {}", dir.display());
        println!("source: {}", m.source);
        println!("resolución lógica: {}x{}  codificada: {}x{}  MB: {}x{}  crop_bottom: {}", m.logical_w, m.logical_h, m.coded_w, m.coded_h, m.mb_w, m.mb_h, m.crop_bottom);
        println!("fps: {}  gop: {}  frames: {}  deblock_idc: {}", m.fps, m.gop, m.frame_count, m.deblock_idc);
        println!("SPS unificado: profile_idc={} level_idc={} poc_type={} max_frame_num={} max_refs={} vui={}", usps.profile_idc, usps.level_idc, usps.pic_order_cnt_type, usps.max_frame_num(), usps.max_num_ref_frames, usps.vui_parameters_present_flag);
        println!("PPS unificado: cabac={} pic_init_qp_minus26={} chroma_qp_offset={} deblock_ctrl={} transform_8x8={} weighted_pred={}", upps.entropy_coding_mode_flag, upps.pic_init_qp_minus26, upps.chroma_qp_index_offset, upps.deblocking_filter_control_present_flag, upps.transform_8x8_mode_flag, upps.weighted_pred_flag);
        println!("NALs sps_pps.h264: {} (AUs {})", nals.len(), aus.len());
        for (n, c) in &stripe_checks { println!("franja {n}: {c} frames VCL OK"); }
        println!("checksums: {} OK", m.checksums.len());
    }
    Ok(())
}

pub fn inspect_input(input: &Path, json: bool) -> Result<()> {
    let data = read_annex_b(input)?;
    let info = inspect_annex(&data)?;
    if json {
        println!("{{\n  \"input\": \"{}\",\n  \"annex_b_bytes\": {},\n  \"profile_idc\": {}, \"level_idc\": {},\n  \"mb\": [{}, {}], \"coded\": [{}, {}], \"visible\": [{}, {}],\n  \"crop_bottom\": {}, \"poc_type\": {}, \"max_frame_num\": {}, \"max_refs\": {},\n  \"cabac\": {}, \"pic_init_qp_minus26\": {}, \"chroma_qp_offset\": {}, \"deblock_ctrl\": {}, \"transform_8x8\": {},\n  \"frames\": {}, \"idr_frames\": {:?}\n}}",
            input.display().to_string().replace('"', "\\\""), info.annex_len, info.profile_idc, info.level_idc,
            info.mb_w, info.mb_h, info.coded_w, info.coded_h, info.visible_w, info.visible_h,
            info.crop_bottom, info.poc_type, info.max_frame_num, info.max_num_ref_frames,
            info.cabac, info.pic_init_qp_minus26, info.chroma_qp_index_offset, info.deblock_ctrl, info.transform_8x8,
            info.frames, info.idr_frames);
    } else {
        println!("input: {}", input.display());
        println!("Annex B extraído: {} bytes", info.annex_len);
        println!("H.264: profile_idc={} level_idc={} ({}x{} MB, coded {}x{}, visible {}x{}) crop_bottom={}",
            info.profile_idc, info.level_idc, info.mb_w, info.mb_h, info.coded_w, info.coded_h, info.visible_w, info.visible_h, info.crop_bottom);
        println!("POC type: {}  max_frame_num: {}  max_refs: {}", info.poc_type, info.max_frame_num, info.max_num_ref_frames);
        println!("PPS: cabac={} pic_init_qp_minus26={} chroma_qp_offset={} deblock_ctrl={} transform_8x8={}",
            info.cabac, info.pic_init_qp_minus26, info.chroma_qp_index_offset, info.deblock_ctrl, info.transform_8x8);
        println!("frames: {}  IDR: {} {:?}", info.frames, info.idr_frames.len(), info.idr_frames);
    }
    Ok(())
}
