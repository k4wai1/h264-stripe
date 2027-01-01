use crate::Result;
use super::bit::BitReader;
use super::ebsp::ebsp_to_rbsp;

#[derive(Debug, Clone, PartialEq)]
pub struct Sps {
    pub profile_idc: u8,
    pub constraint_flags: u8,
    pub level_idc: u8,
    pub sps_id: u32,
    pub chroma_format_idc: u32,
    pub separate_colour_plane_flag: bool,
    pub bit_depth_luma_minus8: u32,
    pub bit_depth_chroma_minus8: u32,
    pub log2_max_frame_num_minus4: u32,
    pub pic_order_cnt_type: u32,
    pub log2_max_pic_order_cnt_lsb_minus4: u32,
    pub delta_pic_order_always_zero_flag: bool,
    pub offset_for_non_ref_pic: i32,
    pub offset_for_top_to_bottom_field: i32,
    pub num_ref_frames_in_pic_order_cnt_cycle: u32,
    pub offset_for_ref_frame: Vec<i32>,
    pub max_num_ref_frames: u32,
    pub gaps_in_frame_num_value_allowed_flag: bool,
    pub pic_width_in_mbs_minus1: u32,
    pub pic_height_in_map_units_minus1: u32,
    pub frame_mbs_only_flag: bool,
    pub mb_adaptive_frame_field_flag: bool,
    pub direct_8x8_inference_flag: bool,
    pub frame_cropping_flag: bool,
    pub frame_crop_left_offset: u32,
    pub frame_crop_right_offset: u32,
    pub frame_crop_top_offset: u32,
    pub frame_crop_bottom_offset: u32,
    pub vui_parameters_present_flag: bool,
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

impl Sps {
    pub fn parse_nal(nal: &[u8]) -> Result<Sps> {
        if nal.is_empty() || nal[0] & 0x1f != 7 {
            return Err("SPS: NAL inválido".into());
        }
        let rbsp = ebsp_to_rbsp(&nal[1..])?;
        let mut r = BitReader::new(&rbsp);
        Self::parse_rbsp(&mut r)
    }

    pub fn parse_rbsp(r: &mut BitReader) -> Result<Sps> {
        let profile_idc = r.read_bits(8)? as u8;
        let constraint_flags = r.read_bits(8)? as u8;
        let level_idc = r.read_bits(8)? as u8;
        let sps_id = r.read_ue()?;
        let mut chroma_format_idc = 1u32;
        let mut separate_colour_plane_flag = false;
        let mut bit_depth_luma_minus8 = 0u32;
        let mut bit_depth_chroma_minus8 = 0u32;
        let is_high = matches!(profile_idc, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135);
        if is_high {
            chroma_format_idc = r.read_ue()?;
            if chroma_format_idc == 3 { separate_colour_plane_flag = r.read_bit()? != 0; }
            bit_depth_luma_minus8 = r.read_ue()?;
            bit_depth_chroma_minus8 = r.read_ue()?;
            let _qpprime = r.read_bit()?;
            let seq_scaling = r.read_bit()?;
            if seq_scaling != 0 {
                let count = if chroma_format_idc != 3 { 8 } else { 12 };
                for i in 0..count {
                    let present = r.read_bit()?;
                    if present != 0 {
                        let size = if i < 6 { 16 } else { 64 };
                        skip_scaling_list(r, size)?;
                    }
                }
            }
        }
        let log2_max_frame_num_minus4 = r.read_ue()?;
        let pic_order_cnt_type = r.read_ue()?;
        if pic_order_cnt_type > 2 {
            return Err(format!("SPS: pic_order_cnt_type={pic_order_cnt_type} inválido"));
        }
        let mut log2_max_pic_order_cnt_lsb_minus4 = 0u32;
        let mut delta_pic_order_always_zero_flag = false;
        let mut offset_for_non_ref_pic = 0i32;
        let mut offset_for_top_to_bottom_field = 0i32;
        let mut num_ref_frames_in_pic_order_cnt_cycle = 0u32;
        let mut offset_for_ref_frame = Vec::new();
        match pic_order_cnt_type {
            0 => log2_max_pic_order_cnt_lsb_minus4 = r.read_ue()?,
            1 => {
                delta_pic_order_always_zero_flag = r.read_bit()? != 0;
                offset_for_non_ref_pic = r.read_se()?;
                offset_for_top_to_bottom_field = r.read_se()?;
                num_ref_frames_in_pic_order_cnt_cycle = r.read_ue()?;
                if num_ref_frames_in_pic_order_cnt_cycle > 256 { return Err("SPS: num_ref_frames_in_pic_order_cnt_cycle excesivo".into()); }
                for _ in 0..num_ref_frames_in_pic_order_cnt_cycle {
                    offset_for_ref_frame.push(r.read_se()?);
                }
            }
            _ => {}
        }
        let max_num_ref_frames = r.read_ue()?;
        let gaps_in_frame_num_value_allowed_flag = r.read_bit()? != 0;
        let pic_width_in_mbs_minus1 = r.read_ue()?;
        let pic_height_in_map_units_minus1 = r.read_ue()?;
        let frame_mbs_only_flag = r.read_bit()? != 0;
        let mut mb_adaptive_frame_field_flag = false;
        if !frame_mbs_only_flag { mb_adaptive_frame_field_flag = r.read_bit()? != 0; }
        let direct_8x8_inference_flag = r.read_bit()? != 0;
        let frame_cropping_flag = r.read_bit()? != 0;
        let (mut cl, mut cr, mut ct, mut cb) = (0u32, 0u32, 0u32, 0u32);
        if frame_cropping_flag {
            cl = r.read_ue()?; cr = r.read_ue()?; ct = r.read_ue()?; cb = r.read_ue()?;
        }
        let vui_parameters_present_flag = r.read_bit()? != 0;
        Ok(Sps {
            profile_idc, constraint_flags, level_idc, sps_id, chroma_format_idc, separate_colour_plane_flag,
            bit_depth_luma_minus8, bit_depth_chroma_minus8, log2_max_frame_num_minus4, pic_order_cnt_type,
            log2_max_pic_order_cnt_lsb_minus4, delta_pic_order_always_zero_flag, offset_for_non_ref_pic,
            offset_for_top_to_bottom_field, num_ref_frames_in_pic_order_cnt_cycle, offset_for_ref_frame,
            max_num_ref_frames, gaps_in_frame_num_value_allowed_flag, pic_width_in_mbs_minus1,
            pic_height_in_map_units_minus1, frame_mbs_only_flag, mb_adaptive_frame_field_flag,
            direct_8x8_inference_flag, frame_cropping_flag, frame_crop_left_offset: cl,
            frame_crop_right_offset: cr, frame_crop_top_offset: ct, frame_crop_bottom_offset: cb,
            vui_parameters_present_flag,
        })
    }

    pub fn log2_max_frame_num(&self) -> u32 { self.log2_max_frame_num_minus4 + 4 }
    pub fn max_frame_num(&self) -> u32 { 1u32 << self.log2_max_frame_num() }
    pub fn log2_max_pic_order_cnt_lsb(&self) -> u32 { self.log2_max_pic_order_cnt_lsb_minus4 + 4 }
    pub fn mb_width(&self) -> u32 { self.pic_width_in_mbs_minus1 + 1 }
    pub fn mb_height(&self) -> u32 { (self.pic_height_in_map_units_minus1 + 1) * if self.frame_mbs_only_flag { 1 } else { 2 } }
    pub fn coded_width(&self) -> u32 { self.mb_width() * 16 }
    pub fn coded_height(&self) -> u32 { self.mb_height() * 16 }

    fn crop_units(&self) -> (u32, u32) {
        let (sub_w, sub_h) = match self.chroma_format_idc {
            0 => (1, 1), 1 => (2, 2), 2 => (2, 1), _ => (1, 1),
        };
        (sub_w, sub_h * if self.frame_mbs_only_flag { 1 } else { 2 })
    }

    pub fn visible_width(&self) -> u32 {
        let (ux, _) = self.crop_units();
        self.coded_width() - (self.frame_crop_left_offset + self.frame_crop_right_offset) * ux
    }

    pub fn visible_height(&self) -> u32 {
        let (_, uy) = self.crop_units();
        self.coded_height() - (self.frame_crop_top_offset + self.frame_crop_bottom_offset) * uy
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitstream::bit::BitWriter;

    fn make_sps(profile: u8, w_mbs: u32, h_mbs: u32, crop_bottom: u32, poc_type: u32) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.write_bits(profile as u32, 8); w.write_bits(0, 8); w.write_bits(31, 8); w.write_ue(0);
        if profile == 100 {
            w.write_ue(1); w.write_ue(0); w.write_ue(0); w.write_bit(0); w.write_bit(0);
        }
        w.write_ue(4); w.write_ue(poc_type);
        if poc_type == 0 { w.write_ue(2); }
        w.write_ue(1); w.write_bit(0);
        w.write_ue(w_mbs - 1); w.write_ue(h_mbs - 1);
        w.write_bit(1); w.write_bit(1);
        if crop_bottom > 0 {
            w.write_bit(1); w.write_ue(0); w.write_ue(0); w.write_ue(0); w.write_ue(crop_bottom);
        } else { w.write_bit(0); }
        w.write_bit(0); w.write_bit(1);
        let mut nal = vec![0x67u8];
        nal.extend(w.into_bytes());
        nal
    }

    #[test]
    fn parse_720p_sps() {
        let nal = make_sps(100, 80, 45, 0, 2);
        let sps = Sps::parse_nal(&nal).unwrap();
        assert_eq!(sps.profile_idc, 100);
        assert_eq!(sps.mb_width(), 80);
        assert_eq!(sps.mb_height(), 45);
        assert_eq!(sps.coded_width(), 1280);
        assert_eq!(sps.coded_height(), 720);
        assert_eq!(sps.visible_height(), 720);
        assert_eq!(sps.pic_order_cnt_type, 2);
    }

    #[test]
    fn parse_1080p_cropped_sps() {
        let nal = make_sps(100, 120, 68, 4, 0);
        let sps = Sps::parse_nal(&nal).unwrap();
        assert_eq!(sps.coded_width(), 1920);
        assert_eq!(sps.coded_height(), 1088);
        assert_eq!(sps.frame_crop_bottom_offset, 4);
        assert_eq!(sps.visible_width(), 1920);
        assert_eq!(sps.visible_height(), 1080);
        assert_eq!(sps.pic_order_cnt_type, 0);
        assert_eq!(sps.log2_max_pic_order_cnt_lsb(), 6);
    }
}
