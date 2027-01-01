use crate::Result;
use super::bit::BitReader;
use super::ebsp::ebsp_to_rbsp;
use super::sps::Sps;

#[derive(Debug, Clone, PartialEq)]
pub struct Pps {
    pub pps_id: u32,
    pub sps_id: u32,
    pub entropy_coding_mode_flag: bool,
    pub bottom_field_pic_order_in_frame_present_flag: bool,
    pub num_slice_groups_minus1: u32,
    pub num_ref_idx_l0_default_active_minus1: u32,
    pub num_ref_idx_l1_default_active_minus1: u32,
    pub weighted_pred_flag: bool,
    pub weighted_bipred_idc: u32,
    pub pic_init_qp_minus26: i32,
    pub pic_init_qs_minus26: i32,
    pub chroma_qp_index_offset: i32,
    pub deblocking_filter_control_present_flag: bool,
    pub constrained_intra_pred_flag: bool,
    pub redundant_pic_cnt_present_flag: bool,
    pub transform_8x8_mode_flag: bool,
    pub pic_scaling_matrix_present_flag: bool,
    pub second_chroma_qp_index_offset: i32,
}

fn skip_scaling_list(r: &mut BitReader, size: usize) -> Result<()> {
    let mut last_scale = 8i32;
    let mut next_scale = 8i32;
    for _ in 0..size {
        if next_scale != 0 {
            let delta = r.read_se()?;
            next_scale = (last_scale + delta + 256) % 256;
        }
        last_scale = if next_scale != 0 { next_scale } else { last_scale };
    }
    Ok(())
}

impl Pps {
    pub fn parse_nal(nal: &[u8], sps: &Sps) -> Result<Pps> {
        if nal.is_empty() || nal[0] & 0x1f != 8 {
            return Err("PPS: NAL inválido".into());
        }
        let rbsp = ebsp_to_rbsp(&nal[1..])?;
        let mut r = BitReader::new(&rbsp);
        let pps_id = r.read_ue()?;
        let sps_id = r.read_ue()?;
        let entropy_coding_mode_flag = r.read_bit()? != 0;
        let bottom_field_pic_order_in_frame_present_flag = r.read_bit()? != 0;
        let num_slice_groups_minus1 = r.read_ue()?;
        if num_slice_groups_minus1 > 0 {
            let map_type = r.read_ue()?;
            match map_type {
                0 => { for _ in 0..=num_slice_groups_minus1 { let _ = r.read_ue()?; } }
                2 => { for _ in 0..num_slice_groups_minus1 { let _ = r.read_ue()?; let _ = r.read_ue()?; } }
                3 | 4 | 5 => { let _ = r.read_bit()?; let _ = r.read_ue()?; }
                6 => {
                    let pic_size = r.read_ue()?;
                    let groups = num_slice_groups_minus1 + 1;
                    let bits = (32 - (groups - 1).leading_zeros()).max(1);
                    for _ in 0..=pic_size { let _ = r.read_bits(bits)?; }
                }
                _ => {}
            }
        }
        let num_ref_idx_l0_default_active_minus1 = r.read_ue()?;
        let num_ref_idx_l1_default_active_minus1 = r.read_ue()?;
        let weighted_pred_flag = r.read_bit()? != 0;
        let weighted_bipred_idc = r.read_bits(2)?;
        let pic_init_qp_minus26 = r.read_se()?;
        let pic_init_qs_minus26 = r.read_se()?;
        let chroma_qp_index_offset = r.read_se()?;
        let deblocking_filter_control_present_flag = r.read_bit()? != 0;
        let constrained_intra_pred_flag = r.read_bit()? != 0;
        let redundant_pic_cnt_present_flag = r.read_bit()? != 0;
        let mut transform_8x8_mode_flag = false;
        let mut pic_scaling_matrix_present_flag = false;
        let mut second_chroma_qp_index_offset = 0i32;
        if r.more_rbsp_data() {
            transform_8x8_mode_flag = r.read_bit()? != 0;
            pic_scaling_matrix_present_flag = r.read_bit()? != 0;
            if pic_scaling_matrix_present_flag {
                let count = if transform_8x8_mode_flag {
                    if sps.chroma_format_idc != 3 { 8 } else { 12 }
                } else { 6 };
                for i in 0..count {
                    let present = r.read_bit()?;
                    if present != 0 {
                        let size = if i < 6 { 16 } else { 64 };
                        skip_scaling_list(&mut r, size)?;
                    }
                }
            }
            second_chroma_qp_index_offset = r.read_se()?;
        }
        Ok(Pps {
            pps_id, sps_id, entropy_coding_mode_flag, bottom_field_pic_order_in_frame_present_flag,
            num_slice_groups_minus1, num_ref_idx_l0_default_active_minus1, num_ref_idx_l1_default_active_minus1,
            weighted_pred_flag, weighted_bipred_idc, pic_init_qp_minus26, pic_init_qs_minus26,
            chroma_qp_index_offset, deblocking_filter_control_present_flag, constrained_intra_pred_flag,
            redundant_pic_cnt_present_flag, transform_8x8_mode_flag, pic_scaling_matrix_present_flag,
            second_chroma_qp_index_offset,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitstream::bit::BitWriter;
    use crate::bitstream::sps::Sps;

    fn dummy_sps() -> Sps {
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

    fn make_pps(init_qp: i32, deblock_present: bool, transform8x8: bool) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.write_ue(0); w.write_ue(0);
        w.write_bit(1); w.write_bit(0); w.write_ue(0);
        w.write_ue(0); w.write_ue(0);
        w.write_bit(0); w.write_bits(0, 2);
        w.write_se(init_qp); w.write_se(0); w.write_se(0);
        w.write_bit(if deblock_present { 1 } else { 0 });
        w.write_bit(0); w.write_bit(0);
        if transform8x8 {
            w.write_bit(1); w.write_bit(0); w.write_se(0);
        }
        w.write_bit(1);
        let mut nal = vec![0x68u8];
        nal.extend(w.into_bytes());
        nal
    }

    #[test]
    fn parse_pps_core_and_extension() {
        let sps = dummy_sps();
        let pps = Pps::parse_nal(&make_pps(-2, true, false), &sps).unwrap();
        assert!(pps.entropy_coding_mode_flag);
        assert_eq!(pps.pic_init_qp_minus26, -2);
        assert!(pps.deblocking_filter_control_present_flag);
        assert!(!pps.transform_8x8_mode_flag);
        assert_eq!(pps.second_chroma_qp_index_offset, 0);
        let pps2 = Pps::parse_nal(&make_pps(0, true, true), &sps).unwrap();
        assert!(pps2.transform_8x8_mode_flag);
        assert_eq!(pps2.second_chroma_qp_index_offset, 0);
    }
}
