use crate::Result;

#[derive(Debug, Clone)]
pub struct NalSpan {
    pub start_code_start: usize,
    pub offset: usize,
    pub end: usize,
}

impl NalSpan {
    pub fn payload<'a>(&self, data: &'a [u8]) -> &'a [u8] {
        &data[self.offset..self.end]
    }

    pub fn nal_type(&self, data: &[u8]) -> u8 {
        data[self.offset] & 0x1f
    }

    pub fn nal_ref_idc(&self, data: &[u8]) -> u8 {
        (data[self.offset] >> 5) & 0x03
    }
}

#[derive(Debug, Clone)]
pub struct AccessUnit {
    pub nals: Vec<usize>,
    pub vcl_nal: Option<usize>,
    pub is_idr: bool,
}

pub fn parse_annex_b(data: &[u8]) -> Result<Vec<NalSpan>> {
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let len = data.len();
    let mut i = 0usize;
    while i + 3 <= len {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let sc_start = if i > 0 && data[i - 1] == 0 { i - 1 } else { i };
            starts.push((sc_start, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    if starts.is_empty() {
        return Err("Annex B: no se encontró ningún start code 00 00 01".into());
    }
    let mut nals = Vec::with_capacity(starts.len());
    for idx in 0..starts.len() {
        let (sc_start, payload_start) = starts[idx];
        let end = if idx + 1 < starts.len() {
            starts[idx + 1].0
        } else {
            len
        };
        if payload_start >= end {
            return Err(format!("Annex B: NAL vacío en offset {payload_start}"));
        }
        nals.push(NalSpan { start_code_start: sc_start, offset: payload_start, end });
    }
    Ok(nals)
}

/// Agrupa NALs en Access Units. Estándar del proyecto: una slice VCL por frame.
/// Los NALs no-VCL que siguen a una VCL se consideran prefijo del siguiente AU.
pub fn parse_access_units(data: &[u8], nals: &[NalSpan]) -> Result<Vec<AccessUnit>> {
    let mut aus: Vec<AccessUnit> = Vec::new();
    let mut cur = AccessUnit { nals: Vec::new(), vcl_nal: None, is_idr: false };
    let has_aud = nals.iter().any(|n| n.nal_type(data) == 9);
    for (idx, n) in nals.iter().enumerate() {
        let t = n.nal_type(data);
        let is_vcl = (1..=5).contains(&t);
        if has_aud && t == 9 {
            if !cur.nals.is_empty() {
                aus.push(cur);
            }
            cur = AccessUnit { nals: vec![idx], vcl_nal: None, is_idr: false };
            continue;
        }
        if is_vcl {
            if cur.vcl_nal.is_some() {
                aus.push(cur);
                cur = AccessUnit { nals: Vec::new(), vcl_nal: None, is_idr: false };
            }
            cur.nals.push(idx);
            cur.vcl_nal = Some(idx);
            if t == 5 {
                cur.is_idr = true;
            }
        } else {
            if cur.vcl_nal.is_some() {
                aus.push(cur);
                cur = AccessUnit { nals: Vec::new(), vcl_nal: None, is_idr: false };
            }
            cur.nals.push(idx);
        }
    }
    if !cur.nals.is_empty() {
        aus.push(cur);
    }
    Ok(aus)
}

/// Devuelve (offset, length, is_idr) de cada NAL VCL, uno por frame.
pub fn vcl_frames(data: &[u8]) -> Result<Vec<(usize, usize, bool)>> {
    let nals = parse_annex_b(data)?;
    let aus = parse_access_units(data, &nals)?;
    let mut out = Vec::new();
    for au in aus {
        if let Some(vcl_idx) = au.vcl_nal {
            let n = &nals[vcl_idx];
            out.push((n.offset, n.end - n.offset, au.is_idr));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_three_and_four_byte_start_codes() {
        let data = [
            0, 0, 0, 1, 0x67, 0xaa, 0, 0, 1, 0x68, 0xbb, 0xcc, 0, 0, 0, 1, 0x65, 0xdd,
        ];
        let nals = parse_annex_b(&data).unwrap();
        assert_eq!(nals.len(), 3);
        assert_eq!(nals[0].offset, 4);
        assert_eq!(nals[0].end, 6);
        assert_eq!(nals[1].offset, 9);
        assert_eq!(nals[1].end, 12);
        assert_eq!(nals[2].offset, 16);
        assert_eq!(nals[2].end, 18);
        assert_eq!(nals[0].nal_type(&data), 7);
        assert_eq!(nals[2].nal_type(&data), 5);
    }

    #[test]
    fn access_units_split_vcl_and_prefix_headers() {
        let data = [
            0, 0, 0, 1, 0x67, 0x01, 0, 0, 0, 1, 0x68, 0x02, 0, 0, 0, 1, 0x65, 0xaa,
            0, 0, 0, 1, 0x41, 0xbb, 0, 0, 0, 1, 0x67, 0x03, 0, 0, 0, 1, 0x65, 0xcc,
        ];
        let nals = parse_annex_b(&data).unwrap();
        let aus = parse_access_units(&data, &nals).unwrap();
        assert_eq!(aus.len(), 3);
        assert!(aus[0].is_idr);
        assert!(aus[0].vcl_nal.is_some());
        assert!(!aus[1].is_idr);
        assert!(aus[2].is_idr);
    }
}
