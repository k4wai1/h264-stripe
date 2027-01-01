use crate::Result;
use super::bit::{BitReader, BitWriter};
use super::ebsp::{ebsp_to_rbsp, rbsp_to_ebsp};
use super::pps::Pps;
use super::sps::Sps;

#[derive(Debug, Clone)]
pub struct RefPicListMod {
    pub flag_l0: bool,
    pub ops: Vec<(u32, Option<u32>)>,
}

#[derive(Debug, Clone)]
pub enum DecRefPicMarking {
    Idr { no_output_of_prior_pics_flag: bool, long_term_reference_flag: bool },
    NonIdr { adaptive_ref_pic_marking_mode_flag: bool, ops: Vec<(u32, Option<u32>)> },
}

#[derive(Debug, Clone)]
pub struct SliceHeader {
    pub first_mb_in_slice: u32,
    pub slice_type: u32,
    pub pps_id: u32,
    pub frame_num: u32,
    pub idr_pic_id: Option<u32>,
    pub pic_order_cnt_lsb: Option<u32>,
    pub delta_pic_order_cnt_bottom: Option<i32>,
    pub redundant_pic_cnt: Option<u32>,
    pub num_ref_idx_active_override_flag: Option<bool>,
    pub num_ref_idx_l0_active_minus1: Option<u32>,
    pub ref_pic_list_mod_l0: Option<RefPicListMod>,
    pub dec_ref_pic_marking: Option<DecRefPicMarking>,
    pub cabac_init_idc: Option<u32>,
    pub slice_qp_delta: i32,
    pub disable_deblocking_filter_idc: Option<u32>,
    pub slice_alpha_c0_offset_div2: Option<i32>,
    pub slice_beta_offset_div2: Option<i32>,
}

#[derive(Debug, Clone)]
pub struct ParsedSlice {
    pub nal_header: u8,
    pub nal_type: u8,
    pub nal_ref_idc: u8,
    pub is_idr: bool,
    pub slice_type_mod: u32,
    pub header: SliceHeader,
    pub rbsp: Vec<u8>,
    pub payload_offset: usize,
}

fn validate_syntax_support(sps: &Sps, pps: &Pps) -> Result<()> {
    if sps.chroma_format_idc != 1 {
        return Err(format!("slice: chroma_format_idc={} no soportado (se requiere 4:2:0)", sps.chroma_format_idc));
    }
    if sps.separate_colour_plane_flag {
        return Err("slice: separate_colour_plane_flag=1 no soportado".into());
    }
    if !sps.frame_mbs_only_flag {
        return Err("slice: frame_mbs_only_flag=0 (entrelazado) no soportado".into());
    }
    if sps.pic_order_cnt_type != 0 && sps.pic_order_cnt_type != 2 {
        return Err(format!("slice: pic_order_cnt_type={} no soportado", sps.pic_order_cnt_type));
    }
    if !pps.entropy_coding_mode_flag {
        return Err("slice: se requiere CABAC (entropy_coding_mode_flag=1)".into());
    }
    if pps.num_slice_groups_minus1 != 0 {
        return Err("slice: slice groups (FMO) no soportadas".into());
    }
    Ok(())
}

pub fn parse_slice_header(nal: &[u8], sps: &Sps, pps: &Pps) -> Result<ParsedSlice> {
    if nal.is_empty() {
        return Err("slice: NAL vacío".into());
    }
    let nal_header = nal[0];
    let nal_type = nal_header & 0x1f;
    let nal_ref_idc = (nal_header >> 5) & 0x03;
    if nal_type != 1 && nal_type != 5 {
        return Err(format!("slice: nal_unit_type={nal_type} no soportado (solo 1/5)"));
    }
    validate_syntax_support(sps, pps)?;
    let is_idr = nal_type == 5;
    let rbsp = ebsp_to_rbsp(&nal[1..])?;
    let mut r = BitReader::new(&rbsp);
    let first_mb_in_slice = r.read_ue()?;
    let slice_type = r.read_ue()?;
    let pps_id = r.read_ue()?;
    if pps_id != pps.pps_id {
        return Err(format!("slice: pps_id={pps_id} no coincide con PPS {}", pps.pps_id));
    }
    let slice_type_mod = slice_type % 5;
    if slice_type_mod == 1 {
        return Err("slice: B-slices no soportadas (bframes=0)".into());
    }
    if slice_type_mod == 3 || slice_type_mod == 4 {
        return Err("slice: SP/SI no soportadas".into());
    }
    let frame_num = r.read_bits(sps.log2_max_frame_num())?;
    let idr_pic_id = if is_idr { Some(r.read_ue()?) } else { None };
    let mut pic_order_cnt_lsb = None;
    let mut delta_pic_order_cnt_bottom = None;
    if sps.pic_order_cnt_type == 0 {
        let bits = sps.log2_max_pic_order_cnt_lsb();
        let lsb = r.read_bits(bits)?;
        pic_order_cnt_lsb = Some(lsb);
        if pps.bottom_field_pic_order_in_frame_present_flag {
            delta_pic_order_cnt_bottom = Some(r.read_se()?);
        }
    }
    let redundant_pic_cnt = if pps.redundant_pic_cnt_present_flag { Some(r.read_ue()?) } else { None };
    let mut num_ref_idx_active_override_flag = None;
    let mut num_ref_idx_l0_active_minus1 = None;
    let mut ref_pic_list_mod_l0 = None;
    if slice_type_mod == 0 {
        let flag = r.read_bit()? != 0;
        num_ref_idx_active_override_flag = Some(flag);
        if flag {
            num_ref_idx_l0_active_minus1 = Some(r.read_ue()?);
        }
        let flag_l0 = r.read_bit()? != 0;
        let mut ops = Vec::new();
        if flag_l0 {
            for _ in 0..1024 {
                let idc = r.read_ue()?;
                match idc {
                    0 | 1 | 2 => {
                        let arg = r.read_ue()?;
                        ops.push((idc, Some(arg)));
                    }
                    3 => { ops.push((3, None)); break; }
                    _ => return Err(format!("slice: modification_of_pic_nums_idc={idc} inválido")),
                }
            }
            if ops.last().map(|x| x.0) != Some(3) {
                return Err("slice: ref_pic_list_modification sin terminador idc=3".into());
            }
        }
        ref_pic_list_mod_l0 = Some(RefPicListMod { flag_l0, ops });
        if pps.weighted_pred_flag {
            return Err("slice: weighted_pred_flag activo no soportado (weightp=0 obligatorio)".into());
        }
    }
    let mut dec_ref_pic_marking = None;
    if nal_ref_idc != 0 {
        if is_idr {
            let nop = r.read_bit()? != 0;
            let ltr = r.read_bit()? != 0;
            dec_ref_pic_marking = Some(DecRefPicMarking::Idr {
                no_output_of_prior_pics_flag: nop,
                long_term_reference_flag: ltr,
            });
        } else {
            let adaptive = r.read_bit()? != 0;
            let mut ops = Vec::new();
            if adaptive {
                for _ in 0..1024 {
                    let mmco = r.read_ue()?;
                    let arg = match mmco {
                        0 => None,
                        1 | 2 | 3 | 4 | 6 => Some(r.read_ue()?),
                        5 => None,
                        _ => return Err(format!("slice: mmco={mmco} inválido")),
                    };
                    ops.push((mmco, arg));
                    if mmco == 0 { break; }
                }
                if ops.last().map(|x| x.0) != Some(0) {
                    return Err("slice: dec_ref_pic_marking sin terminador mmco=0".into());
                }
            }
            dec_ref_pic_marking = Some(DecRefPicMarking::NonIdr {
                adaptive_ref_pic_marking_mode_flag: adaptive,
                ops,
            });
        }
    }
    let mut cabac_init_idc = None;
    if pps.entropy_coding_mode_flag && slice_type_mod == 0 {
        let v = r.read_ue()?;
        if v > 2 {
            return Err(format!("slice: cabac_init_idc={v} inválido"));
        }
        cabac_init_idc = Some(v);
    }
    let slice_qp_delta = r.read_se()?;
    let mut disable_deblocking_filter_idc = None;
    let mut slice_alpha_c0_offset_div2 = None;
    let mut slice_beta_offset_div2 = None;
    if pps.deblocking_filter_control_present_flag {
        let idc = r.read_ue()?;
        if idc > 2 {
            return Err(format!("slice: disable_deblocking_filter_idc={idc} inválido"));
        }
        disable_deblocking_filter_idc = Some(idc);
        if idc != 1 {
            slice_alpha_c0_offset_div2 = Some(r.read_se()?);
            slice_beta_offset_div2 = Some(r.read_se()?);
        }
    }
    while !r.byte_aligned() {
        if r.read_bit()? != 1 {
            return Err("slice: cabac_alignment_one_bit distinto de 1".into());
        }
    }
    let payload_offset = r.bit_pos() / 8;
    if payload_offset > rbsp.len() {
        return Err("slice: payload offset fuera de RBSP".into());
    }
    Ok(ParsedSlice {
        nal_header,
        nal_type,
        nal_ref_idc,
        is_idr,
        slice_type_mod,
        header: SliceHeader {
            first_mb_in_slice, slice_type, pps_id, frame_num, idr_pic_id, pic_order_cnt_lsb,
            delta_pic_order_cnt_bottom, redundant_pic_cnt, num_ref_idx_active_override_flag,
            num_ref_idx_l0_active_minus1, ref_pic_list_mod_l0, dec_ref_pic_marking, cabac_init_idc,
            slice_qp_delta, disable_deblocking_filter_idc, slice_alpha_c0_offset_div2,
            slice_beta_offset_div2,
        },
        rbsp,
        payload_offset,
    })
}

pub fn validate_pps_compatible(piece: &Pps, unified: &Pps) -> Result<()> {
    if !piece.entropy_coding_mode_flag || !unified.entropy_coding_mode_flag {
        return Err("PPS: CABAC obligatorio".into());
    }
    if piece.bottom_field_pic_order_in_frame_present_flag != unified.bottom_field_pic_order_in_frame_present_flag {
        return Err("PPS: bottom_field_pic_order_in_frame_present_flag difiere".into());
    }
    if piece.num_slice_groups_minus1 != 0 || unified.num_slice_groups_minus1 != 0 {
        return Err("PPS: slice groups no soportadas".into());
    }
    if piece.num_ref_idx_l0_default_active_minus1 != unified.num_ref_idx_l0_default_active_minus1
        || piece.num_ref_idx_l1_default_active_minus1 != unified.num_ref_idx_l1_default_active_minus1
    {
        return Err("PPS: defaults num_ref_idx difieren entre pieza y PPS unificado".into());
    }
    if piece.weighted_pred_flag || unified.weighted_pred_flag || piece.weighted_bipred_idc != 0 || unified.weighted_bipred_idc != 0 {
        return Err("PPS: weighted prediction activo no soportado".into());
    }
    if piece.chroma_qp_index_offset != unified.chroma_qp_index_offset {
        return Err("PPS: chroma_qp_index_offset difiere".into());
    }
    if !piece.deblocking_filter_control_present_flag || !unified.deblocking_filter_control_present_flag {
        return Err("PPS: deblocking_filter_control_present_flag=0 no soportado".into());
    }
    if piece.constrained_intra_pred_flag != unified.constrained_intra_pred_flag {
        return Err("PPS: constrained_intra_pred_flag difiere".into());
    }
    if piece.redundant_pic_cnt_present_flag != unified.redundant_pic_cnt_present_flag {
        return Err("PPS: redundant_pic_cnt_present_flag difiere".into());
    }
    if piece.transform_8x8_mode_flag != unified.transform_8x8_mode_flag {
        return Err("PPS: transform_8x8_mode_flag difiere".into());
    }
    if piece.pic_scaling_matrix_present_flag != unified.pic_scaling_matrix_present_flag {
        return Err("PPS: pic_scaling_matrix_present_flag difiere".into());
    }
    if piece.second_chroma_qp_index_offset != unified.second_chroma_qp_index_offset {
        return Err("PPS: second_chroma_qp_index_offset difiere".into());
    }
    Ok(())
}

pub fn validate_sps_compatible(piece: &Sps, unified: &Sps) -> Result<()> {
    let same = piece.profile_idc == unified.profile_idc
        && piece.constraint_flags == unified.constraint_flags
        && piece.level_idc == unified.level_idc
        && piece.chroma_format_idc == unified.chroma_format_idc
        && piece.separate_colour_plane_flag == unified.separate_colour_plane_flag
        && piece.bit_depth_luma_minus8 == unified.bit_depth_luma_minus8
        && piece.bit_depth_chroma_minus8 == unified.bit_depth_chroma_minus8
        && piece.log2_max_frame_num_minus4 == unified.log2_max_frame_num_minus4
        && piece.pic_order_cnt_type == unified.pic_order_cnt_type
        && piece.log2_max_pic_order_cnt_lsb_minus4 == unified.log2_max_pic_order_cnt_lsb_minus4
        && piece.max_num_ref_frames == unified.max_num_ref_frames
        && piece.gaps_in_frame_num_value_allowed_flag == unified.gaps_in_frame_num_value_allowed_flag
        && piece.frame_mbs_only_flag == unified.frame_mbs_only_flag
        && piece.mb_adaptive_frame_field_flag == unified.mb_adaptive_frame_field_flag
        && piece.direct_8x8_inference_flag == unified.direct_8x8_inference_flag
        && piece.mb_width() == unified.mb_width();
    if !same {
        return Err(format!(
            "SPS pieza incompatible con SPS unificado: profile {}/{} level {}/{} poc {}/{} frame_num_minus4 {}/{} width_mbs {}/{}",
            piece.profile_idc, unified.profile_idc, piece.level_idc, unified.level_idc,
            piece.pic_order_cnt_type, unified.pic_order_cnt_type,
            piece.log2_max_frame_num_minus4, unified.log2_max_frame_num_minus4,
            piece.mb_width(), unified.mb_width()
        ));
    }
    Ok(())
}

pub struct RewriteParams {
    pub first_mb_in_slice: u32,
    pub frame_num: u32,
    pub idr_pic_id: Option<u32>,
    pub pic_order_cnt_lsb: Option<u32>,
    pub deblock_idc: u32,
}

pub fn rewrite_slice(
    parsed: &ParsedSlice,
    sps_piece: &Sps,
    pps_piece: &Pps,
    sps_unified: &Sps,
    pps_unified: &Pps,
    params: &RewriteParams,
) -> Result<Vec<u8>> {
    validate_sps_compatible(sps_piece, sps_unified)?;
    validate_pps_compatible(pps_piece, pps_unified)?;
    let h = &parsed.header;
    let max_mb = sps_unified.mb_width() * sps_unified.mb_height();
    if params.first_mb_in_slice >= max_mb {
        return Err(format!("slice: first_mb_in_slice={} fuera de rango ({max_mb})", params.first_mb_in_slice));
    }
    if params.deblock_idc > 2 {
        return Err(format!("slice: deblock_idc={} inválido", params.deblock_idc));
    }
    if parsed.is_idr && parsed.slice_type_mod != 2 {
        return Err("slice: NAL IDR con slice_type no-I".into());
    }
    if parsed.slice_type_mod != 0 && parsed.slice_type_mod != 2 {
        return Err("slice: slice_type no soportado al reescribir".into());
    }
    let mut w = BitWriter::new();
    w.write_ue(params.first_mb_in_slice);
    w.write_ue(h.slice_type);
    w.write_ue(pps_unified.pps_id);
    let fn_bits = sps_unified.log2_max_frame_num();
    if params.frame_num >= (1u32 << fn_bits) {
        return Err("slice: frame_num fuera de rango".into());
    }
    w.write_bits(params.frame_num, fn_bits);
    if parsed.is_idr {
        let idr = params.idr_pic_id.or(h.idr_pic_id).unwrap_or(0);
        if idr > 65535 { return Err("slice: idr_pic_id fuera de rango".into()); }
        w.write_ue(idr);
    }
    if sps_unified.pic_order_cnt_type == 0 {
        let poc_bits = sps_unified.log2_max_pic_order_cnt_lsb();
        let poc = params.pic_order_cnt_lsb.or(h.pic_order_cnt_lsb).unwrap_or(0);
        if poc >= (1u32 << poc_bits) { return Err("slice: pic_order_cnt_lsb fuera de rango".into()); }
        w.write_bits(poc, poc_bits);
        if pps_unified.bottom_field_pic_order_in_frame_present_flag {
            w.write_se(h.delta_pic_order_cnt_bottom.unwrap_or(0));
        }
    }
    if pps_unified.redundant_pic_cnt_present_flag {
        w.write_ue(h.redundant_pic_cnt.unwrap_or(0));
    }
    if parsed.slice_type_mod == 0 {
        let ov = h.num_ref_idx_active_override_flag.unwrap_or(false);
        w.write_bit(if ov { 1 } else { 0 });
        if ov { w.write_ue(h.num_ref_idx_l0_active_minus1.unwrap_or(0)); }
        let rpl = h.ref_pic_list_mod_l0.clone().unwrap_or(RefPicListMod { flag_l0: false, ops: Vec::new() });
        w.write_bit(if rpl.flag_l0 { 1 } else { 0 });
        if rpl.flag_l0 {
            for (idc, arg) in rpl.ops {
                w.write_ue(idc);
                if let Some(a) = arg { w.write_ue(a); }
            }
        }
    }
    if parsed.nal_ref_idc != 0 {
        match h.dec_ref_pic_marking {
            Some(DecRefPicMarking::Idr { no_output_of_prior_pics_flag, long_term_reference_flag }) => {
                w.write_bit(if no_output_of_prior_pics_flag { 1 } else { 0 });
                w.write_bit(if long_term_reference_flag { 1 } else { 0 });
            }
            Some(DecRefPicMarking::NonIdr { adaptive_ref_pic_marking_mode_flag, ref ops }) => {
                w.write_bit(if adaptive_ref_pic_marking_mode_flag { 1 } else { 0 });
                if adaptive_ref_pic_marking_mode_flag {
                    for &(mmco, arg) in ops {
                        w.write_ue(mmco);
                        if let Some(a) = arg { w.write_ue(a); }
                    }
                }
            }
            None => return Err("slice: falta dec_ref_pic_marking".into()),
        }
    }
    if pps_unified.entropy_coding_mode_flag && parsed.slice_type_mod == 0 {
        let cabac = h.cabac_init_idc.ok_or_else(|| "slice: falta cabac_init_idc en P-slice".to_string())?;
        w.write_ue(cabac);
    }
    let new_delta = h.slice_qp_delta + pps_piece.pic_init_qp_minus26 - pps_unified.pic_init_qp_minus26;
    let qpy = 26 + pps_unified.pic_init_qp_minus26 + new_delta;
    if !(0..=51).contains(&qpy) {
        return Err(format!("slice: SliceQPY={qpy} fuera de rango 0..51"));
    }
    w.write_se(new_delta);
    if pps_unified.deblocking_filter_control_present_flag {
        w.write_ue(params.deblock_idc);
        if params.deblock_idc != 1 {
            w.write_se(h.slice_alpha_c0_offset_div2.unwrap_or(0));
            w.write_se(h.slice_beta_offset_div2.unwrap_or(0));
        }
    } else {
        return Err("slice: PPS unificado sin deblocking_filter_control_present_flag".into());
    }
    w.write_cabac_alignment();
    w.append_bytes(&parsed.rbsp[parsed.payload_offset..])?;
    let new_rbsp = w.into_bytes();
    let ebsp = rbsp_to_ebsp(&new_rbsp)?;
    let mut out = Vec::with_capacity(1 + ebsp.len());
    out.push(parsed.nal_header);
    out.extend_from_slice(&ebsp);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sps_720() -> Sps {
        Sps {
            profile_idc: 100, constraint_flags: 0, level_idc: 32, sps_id: 0,
            chroma_format_idc: 1, separate_colour_plane_flag: false,
            bit_depth_luma_minus8: 0, bit_depth_chroma_minus8: 0,
            log2_max_frame_num_minus4: 4, pic_order_cnt_type: 2, log2_max_pic_order_cnt_lsb_minus4: 0,
            delta_pic_order_always_zero_flag: false, offset_for_non_ref_pic: 0,
            offset_for_top_to_bottom_field: 0, num_ref_frames_in_pic_order_cnt_cycle: 0,
            offset_for_ref_frame: Vec::new(), max_num_ref_frames: 1, gaps_in_frame_num_value_allowed_flag: false,
            pic_width_in_mbs_minus1: 79, pic_height_in_map_units_minus1: 44, frame_mbs_only_flag: true,
            mb_adaptive_frame_field_flag: false, direct_8x8_inference_flag: true,
            frame_cropping_flag: false, frame_crop_left_offset: 0, frame_crop_right_offset: 0,
            frame_crop_top_offset: 0, frame_crop_bottom_offset: 0, vui_parameters_present_flag: false,
        }
    }

    fn pps(init_qp: i32) -> Pps {
        Pps {
            pps_id: 0, sps_id: 0, entropy_coding_mode_flag: true,
            bottom_field_pic_order_in_frame_present_flag: false, num_slice_groups_minus1: 0,
            num_ref_idx_l0_default_active_minus1: 0, num_ref_idx_l1_default_active_minus1: 0,
            weighted_pred_flag: false, weighted_bipred_idc: 0, pic_init_qp_minus26: init_qp,
            pic_init_qs_minus26: 0, chroma_qp_index_offset: 0, deblocking_filter_control_present_flag: true,
            constrained_intra_pred_flag: false, redundant_pic_cnt_present_flag: false,
            transform_8x8_mode_flag: true, pic_scaling_matrix_present_flag: false,
            second_chroma_qp_index_offset: 0,
        }
    }

    fn make_idr_slice(payload: &[u8]) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.write_ue(0); w.write_ue(2); w.write_ue(0);
        w.write_bits(0, 8);
        w.write_ue(0);
        w.write_bit(0); w.write_bit(0);
        w.write_se(0);
        w.write_ue(0); w.write_se(0); w.write_se(0);
        w.write_cabac_alignment();
        w.append_bytes(payload).unwrap();
        let rbsp = w.into_bytes();
        let mut nal = vec![0x65u8];
        nal.extend(rbsp_to_ebsp(&rbsp).unwrap());
        nal
    }

    fn make_p_slice(payload: &[u8]) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.write_ue(0); w.write_ue(0); w.write_ue(0);
        w.write_bits(1, 8);
        w.write_bit(0); w.write_bit(0); w.write_bit(0);
        w.write_ue(1);
        w.write_se(-1);
        w.write_ue(0); w.write_se(-1); w.write_se(1);
        w.write_cabac_alignment();
        w.append_bytes(payload).unwrap();
        let rbsp = w.into_bytes();
        let mut nal = vec![0x41u8];
        nal.extend(rbsp_to_ebsp(&rbsp).unwrap());
        nal
    }

    #[test]
    fn idr_rewrite_changes_geometry_qp_and_deblock() {
        let sps_piece = sps_720();
        let sps_u = sps_720();
        let pps_piece = pps(-2);
        let pps_u = pps(0);
        let payload = [0x00u8, 0x00, 0x01, 0x03, 0xAA, 0x00, 0x00, 0x00];
        let nal = make_idr_slice(&payload);
        let parsed = parse_slice_header(&nal, &sps_piece, &pps_piece).unwrap();
        assert_eq!(parsed.header.disable_deblocking_filter_idc, Some(0));
        let rewritten = rewrite_slice(
            &parsed, &sps_piece, &pps_piece, &sps_u, &pps_u,
            &RewriteParams { first_mb_in_slice: 640, frame_num: 0, idr_pic_id: Some(7), pic_order_cnt_lsb: None, deblock_idc: 2 },
        ).unwrap();
        let reparsed = parse_slice_header(&rewritten, &sps_u, &pps_u).unwrap();
        assert_eq!(reparsed.header.first_mb_in_slice, 640);
        assert_eq!(reparsed.header.idr_pic_id, Some(7));
        assert_eq!(reparsed.header.slice_qp_delta, -2);
        assert_eq!(reparsed.header.disable_deblocking_filter_idc, Some(2));
        assert_eq!(reparsed.header.slice_alpha_c0_offset_div2, Some(0));
        assert_eq!(reparsed.header.slice_beta_offset_div2, Some(0));
        assert_eq!(&reparsed.rbsp[reparsed.payload_offset..], &payload[..]);
    }

    #[test]
    fn pps_validator_rejects_chroma_qp_offset_mismatch() {
        let piece = pps(0);
        let mut unified = pps(0);
        unified.chroma_qp_index_offset = -2;
        unified.second_chroma_qp_index_offset = -2;
        assert!(validate_pps_compatible(&piece, &unified).is_err());
        unified.chroma_qp_index_offset = 0;
        unified.second_chroma_qp_index_offset = -2;
        assert!(validate_pps_compatible(&piece, &unified).is_err());
    }

    #[test]
    fn p_slice_preserves_cabac_init_and_payload() {
        let sps_piece = sps_720();
        let sps_u = sps_720();
        let pps_piece = pps(-2);
        let pps_u = pps(0);
        let payload = [0xAAu8, 0xBB, 0x00, 0x00, 0x01, 0xCC];
        let nal = make_p_slice(&payload);
        let parsed = parse_slice_header(&nal, &sps_piece, &pps_piece).unwrap();
        assert_eq!(parsed.header.cabac_init_idc, Some(1));
        assert_eq!(parsed.header.disable_deblocking_filter_idc, Some(0));
        assert_eq!(parsed.header.slice_alpha_c0_offset_div2, Some(-1));
        let rewritten = rewrite_slice(
            &parsed, &sps_piece, &pps_piece, &sps_u, &pps_u,
            &RewriteParams { first_mb_in_slice: 960, frame_num: 2, idr_pic_id: None, pic_order_cnt_lsb: None, deblock_idc: 1 },
        ).unwrap();
        let reparsed = parse_slice_header(&rewritten, &sps_u, &pps_u).unwrap();
        assert_eq!(reparsed.header.first_mb_in_slice, 960);
        assert_eq!(reparsed.header.frame_num, 2);
        assert_eq!(reparsed.header.cabac_init_idc, Some(1));
        assert_eq!(reparsed.header.slice_qp_delta, -3);
        assert_eq!(reparsed.header.disable_deblocking_filter_idc, Some(1));
        assert_eq!(reparsed.header.slice_alpha_c0_offset_div2, None);
        assert_eq!(&reparsed.rbsp[reparsed.payload_offset..], &payload[..]);
    }
}
