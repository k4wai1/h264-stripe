use crate::font8x16::{FIRST_CHAR, GLYPH_COUNT, GLYPH_H, GLYPH_W, GLYPHS};
use crate::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Region {
    pub fn parse(spec: &str) -> Result<Self> {
        let parts: Vec<&str> = spec.split(',').collect();
        if parts.len() != 4 {
            return Err(format!("region inválida '{spec}': se espera x,y,w,h"));
        }
        let mut nums = [0usize; 4];
        for (i, p) in parts.iter().enumerate() {
            nums[i] = p.trim().parse::<usize>().map_err(|_| format!("region inválida '{spec}': valor no entero '{p}'"))?;
        }
        let r = Region { x: nums[0], y: nums[1], w: nums[2], h: nums[3] };
        if r.w == 0 || r.h == 0 {
            return Err("region inválida: w y h deben ser > 0".into());
        }
        Ok(r)
    }

    pub fn validate(&self, width: usize, height: usize) -> Result<()> {
        if self.x + self.w > width || self.y + self.h > height {
            return Err(format!(
                "region ({},{},{},{}) fuera de la franja {}x{}",
                self.x, self.y, self.w, self.h, width, height
            ));
        }
        Ok(())
    }
}

fn check_frame(frame: &[u8], width: usize, height: usize) -> Result<()> {
    if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
        return Err(format!("frame YUV420p inválido: {width}x{height}"));
    }
    let expected = width * height * 3 / 2;
    if frame.len() != expected {
        return Err(format!("frame YUV420p: tamaño {} != esperado {expected}", frame.len()));
    }
    Ok(())
}

fn fill_luma_rect(frame: &mut [u8], width: usize, x: usize, y: usize, w: usize, h: usize, val: u8) {
    for row in y..y + h {
        let start = row * width + x;
        frame[start..start + w].fill(val);
    }
}

pub fn fill_rect_yuv(
    frame: &mut [u8],
    width: usize,
    height: usize,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    y_val: u8,
    u_val: u8,
    v_val: u8,
) -> Result<()> {
    check_frame(frame, width, height)?;
    Region { x, y, w, h }.validate(width, height)?;
    fill_luma_rect(frame, width, x, y, w, h, y_val);
    let cw = width / 2;
    let ch = height / 2;
    let u_off = width * height;
    let v_off = u_off + cw * ch;
    let cx0 = x / 2;
    let cx1 = ((x + w + 1) / 2).min(cw);
    let cy0 = y / 2;
    let cy1 = ((y + h + 1) / 2).min(ch);
    for row in cy0..cy1 {
        let start = row * cw + cx0;
        let n = cx1 - cx0;
        frame[u_off + start..u_off + start + n].fill(u_val);
        frame[v_off + start..v_off + start + n].fill(v_val);
    }
    Ok(())
}

pub fn paint_blink(
    frame: &mut [u8],
    width: usize,
    height: usize,
    region: Region,
    frame_index: u64,
) -> Result<()> {
    check_frame(frame, width, height)?;
    region.validate(width, height)?;
    let bright = frame_index % 2 == 0;
    fill_rect_yuv(
        frame, width, height, region.x, region.y, region.w, region.h,
        if bright { 235 } else { 16 }, 128, 128,
    )
}

pub fn paint_text(
    frame: &mut [u8],
    width: usize,
    height: usize,
    region: Region,
    text: &str,
) -> Result<()> {
    check_frame(frame, width, height)?;
    region.validate(width, height)?;
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Ok(());
    }
    let max_cols_by_width = (region.w / GLYPH_W).max(1);
    let cols = chars.len().min(max_cols_by_width);
    let mut scale = (region.h / GLYPH_H).max(1);
    while scale > 1 && cols * GLYPH_W * scale > region.w {
        scale -= 1;
    }
    let box_w = cols * GLYPH_W * scale;
    let box_h = GLYPH_H * scale;
    let start_x = region.x + (region.w - box_w) / 2;
    let start_y = region.y + (region.h - box_h) / 2;
    fill_rect_yuv(frame, width, height, start_x, start_y, box_w, box_h, 16, 128, 128)?;
    for (ci, ch) in chars.iter().take(cols).enumerate() {
        let code = *ch as u32;
        let idx = if (FIRST_CHAR as u32..FIRST_CHAR as u32 + GLYPH_COUNT as u32).contains(&code) {
            (code - FIRST_CHAR as u32) as usize
        } else {
            (b'?' as u32 - FIRST_CHAR as u32) as usize
        };
        let glyph = &GLYPHS[idx];
        let glyph_x = start_x + ci * GLYPH_W * scale;
        for gy in 0..GLYPH_H {
            let bits = glyph[gy];
            if bits == 0 { continue; }
            for gx in 0..GLYPH_W {
                if bits & (1 << (7 - gx)) != 0 {
                    fill_luma_rect(
                        frame, width,
                        glyph_x + gx * scale,
                        start_y + gy * scale,
                        scale, scale, 235,
                    );
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_parse_and_validate() {
        let r = Region::parse("1,2,30,40").unwrap();
        assert_eq!(r, Region { x: 1, y: 2, w: 30, h: 40 });
        assert!(Region::parse("1,2,30").is_err());
        assert!(r.validate(32, 42).is_ok());
        assert!(r.validate(30, 40).is_err());
    }

    #[test]
    fn blink_toggles_inside_region_only() {
        let (w, h) = (64usize, 32usize);
        let mut frame = vec![0u8; w * h * 3 / 2];
        let region = Region { x: 8, y: 4, w: 32, h: 16 };
        paint_blink(&mut frame, w, h, region, 0).unwrap();
        assert_eq!(frame[4 * w + 8], 235);
        assert_eq!(frame[0], 0);
        let u_off = w * h;
        assert_eq!(frame[u_off], 0);
        paint_blink(&mut frame, w, h, region, 1).unwrap();
        assert_eq!(frame[4 * w + 8], 16);
    }

    #[test]
    fn text_paint_changes_only_within_region() {
        let (w, h) = (64usize, 32usize);
        let mut frame = vec![0u8; w * h * 3 / 2];
        let region = Region { x: 8, y: 4, w: 40, h: 24 };
        paint_text(&mut frame, w, h, region, "A").unwrap();
        let luma = &frame[..w * h];
        assert!(luma.contains(&235));
        assert!(luma.contains(&16));
        for y in 0..h {
            for x in 0..w {
                let inside = x >= region.x && x < region.x + region.w && y >= region.y && y < region.y + region.h;
                if !inside {
                    assert_eq!(luma[y * w + x], 0, "píxel fuera de region modificado en {x},{y}");
                }
            }
        }
    }
}
