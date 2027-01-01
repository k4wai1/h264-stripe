use crate::font8x16::{FIRST_CHAR, GLYPH_COUNT, GLYPH_H, GLYPH_W, GLYPHS};
use crate::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextBg {
    Opaque,
    Transparent,
}

impl TextBg {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "opaque" => Ok(Self::Opaque),
            "transparent" => Ok(Self::Transparent),
            other => Err(format!("--text-bg inválido '{other}' (opaque|transparent)")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Opaque => "opaque",
            Self::Transparent => "transparent",
        }
    }
}

const MIDDLE_DOT_GLYPH: [u8; GLYPH_H] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x18,
    0x18, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

fn glyph_for(ch: char) -> &'static [u8; GLYPH_H] {
    if ch == '·' {
        return &MIDDLE_DOT_GLYPH;
    }
    let code = ch as u32;
    let idx = if (FIRST_CHAR as u32..FIRST_CHAR as u32 + GLYPH_COUNT as u32).contains(&code) {
        (code - FIRST_CHAR as u32) as usize
    } else {
        (b'?' as u32 - FIRST_CHAR as u32) as usize
    };
    &GLYPHS[idx]
}

fn blend_toward_128(v: u8, coverage_quarters: u8) -> u8 {
    let k = coverage_quarters.min(4) as u32;
    ((v as u32 * (4 - k) + 128 * k + 2) / 4) as u8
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
    paint_text_with(frame, width, height, region, text, TextBg::Opaque, false)
}

pub fn paint_text_with(
    frame: &mut [u8],
    width: usize,
    height: usize,
    region: Region,
    text: &str,
    bg: TextBg,
    outline: bool,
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

    if bg == TextBg::Opaque {
        fill_rect_yuv(frame, width, height, start_x, start_y, box_w, box_h, 16, 128, 128)?;
        for (ci, ch) in chars.iter().take(cols).enumerate() {
            let glyph = glyph_for(*ch);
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
        return Ok(());
    }

    // Texto transparente: máscara a resolución de región; 1 = glifo, 2 = contorno.
    let rw = region.w;
    let rh = region.h;
    let mut mask = vec![0u8; rw * rh];
    for (ci, ch) in chars.iter().take(cols).enumerate() {
        let glyph = glyph_for(*ch);
        let glyph_x = start_x + ci * GLYPH_W * scale;
        for gy in 0..GLYPH_H {
            let bits = glyph[gy];
            if bits == 0 { continue; }
            for gx in 0..GLYPH_W {
                if bits & (1 << (7 - gx)) == 0 { continue; }
                let px0 = glyph_x + gx * scale;
                let py0 = start_y + gy * scale;
                for yy in py0..py0 + scale {
                    if yy < region.y || yy >= region.y + rh { continue; }
                    for xx in px0..px0 + scale {
                        if xx < region.x || xx >= region.x + rw { continue; }
                        mask[(yy - region.y) * rw + (xx - region.x)] = 1;
                    }
                }
            }
        }
    }
    if outline {
        let base = mask.clone();
        for ry in 0..rh {
            for rx in 0..rw {
                if base[ry * rw + rx] != 0 { continue; }
                let mut adjacent = false;
                'nb: for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        if dx == 0 && dy == 0 { continue; }
                        let nx = rx as i32 + dx;
                        let ny = ry as i32 + dy;
                        if nx < 0 || ny < 0 || nx >= rw as i32 || ny >= rh as i32 { continue; }
                        if base[ny as usize * rw + nx as usize] == 1 {
                            adjacent = true;
                            break 'nb;
                        }
                    }
                }
                if adjacent {
                    mask[ry * rw + rx] = 2;
                }
            }
        }
    }

    // Luma: solo píxeles de glifo (235) o contorno (16); nunca caja de fondo.
    for ry in 0..rh {
        for rx in 0..rw {
            let kind = mask[ry * rw + rx];
            if kind == 0 { continue; }
            let px = region.x + rx;
            let py = region.y + ry;
            frame[py * width + px] = if kind == 1 { 235 } else { 16 };
        }
    }

    // Croma: cobertura k/4 por bloque 2x2, mezclando suavemente hacia 128.
    let cw = width / 2;
    let ch = height / 2;
    let u_off = width * height;
    let v_off = u_off + cw * ch;
    let cx0 = region.x / 2;
    let cx1 = ((region.x + region.w + 1) / 2).min(cw);
    let cy0 = region.y / 2;
    let cy1 = ((region.y + region.h + 1) / 2).min(ch);
    for cy in cy0..cy1 {
        for cx in cx0..cx1 {
            let mut k = 0u8;
            for dy in 0..2 {
                let py = cy * 2 + dy;
                for dx in 0..2 {
                    let px = cx * 2 + dx;
                    if px < region.x || px >= region.x + rw || py < region.y || py >= region.y + rh {
                        continue;
                    }
                    if mask[(py - region.y) * rw + (px - region.x)] != 0 {
                        k += 1;
                    }
                }
            }
            if k == 0 { continue; }
            let idx = cy * cw + cx;
            frame[u_off + idx] = blend_toward_128(frame[u_off + idx], k);
            frame[v_off + idx] = blend_toward_128(frame[v_off + idx], k);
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

    #[test]
    fn chroma_coverage_blends_smoothly_toward_neutral() {
        assert_eq!(blend_toward_128(200, 0), 200);
        assert_eq!(blend_toward_128(200, 4), 128);
        assert_eq!(blend_toward_128(200, 1), 182);
        assert_eq!(blend_toward_128(200, 2), 164);
        assert_eq!(blend_toward_128(200, 3), 146);
        assert_eq!(blend_toward_128(50, 2), 89);
    }

    #[test]
    fn transparent_text_has_no_background_box_and_keeps_luma_outside_glyphs() {
        let (w, h) = (64usize, 32usize);
        let mut frame = vec![0u8; w * h * 3 / 2];
        for y in 0..h {
            for x in 0..w {
                frame[y * w + x] = 100;
            }
        }
        let u_off = w * h;
        let v_off = u_off + (w / 2) * (h / 2);
        for v in &mut frame[u_off..v_off] { *v = 200; }
        for v in &mut frame[v_off..] { *v = 50; }
        let region = Region { x: 8, y: 4, w: 40, h: 24 };
        paint_text_with(&mut frame, w, h, region, "A", TextBg::Transparent, false).unwrap();
        let luma = &frame[..w * h];
        assert!(luma.contains(&235));
        assert!(!luma.contains(&16), "texto transparente sin contorno no debe pintar fondo oscuro");
        // La esquina superior izquierda de la caja del glifo queda intacta: no hay caja.
        assert_eq!(luma[4 * w + 8], 100);
        // Fuera de la región no se toca ni luma ni croma.
        for y in 0..h {
            for x in 0..w {
                let inside = x >= region.x && x < region.x + region.w && y >= region.y && y < region.y + region.h;
                if !inside {
                    assert_eq!(luma[y * w + x], 100);
                    assert_eq!(frame[u_off + (y / 2) * (w / 2) + x / 2], 200);
                    assert_eq!(frame[v_off + (y / 2) * (w / 2) + x / 2], 50);
                }
            }
        }
        // Bloques 2x2 con cobertura parcial tienen croma intermedio (no todo 200/50).
        let mut saw_partial_u = false;
        for v in &frame[u_off..v_off] {
            if *v > 128 && *v < 200 { saw_partial_u = true; }
            assert!(*v >= 128 && *v <= 200);
        }
        assert!(saw_partial_u, "debe haber bloques con cobertura parcial mezclados hacia 128");
    }

    #[test]
    fn transparent_outline_is_dark_only_next_to_glyphs() {
        let (w, h) = (64usize, 32usize);
        let mut frame = vec![0u8; w * h * 3 / 2];
        for v in &mut frame[..w * h] { *v = 100; }
        let region = Region { x: 8, y: 4, w: 40, h: 24 };
        paint_text_with(&mut frame, w, h, region, "A", TextBg::Transparent, true).unwrap();
        let luma = &frame[..w * h];
        assert!(luma.contains(&235));
        assert!(luma.contains(&16));
        let mut outline_pixels = 0usize;
        for y in region.y..region.y + region.h {
            for x in region.x..region.x + region.w {
                if luma[y * w + x] == 16 {
                    outline_pixels += 1;
                    let mut touches_glyph = false;
                    for dy in -1i32..=1 {
                        for dx in -1i32..=1 {
                            if dx == 0 && dy == 0 { continue; }
                            let nx = x as i32 + dx;
                            let ny = y as i32 + dy;
                            if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 { continue; }
                            if luma[ny as usize * w + nx as usize] == 235 { touches_glyph = true; }
                        }
                    }
                    assert!(touches_glyph, "contorno oscuro aislado en {x},{y}");
                }
            }
        }
        assert!(outline_pixels > 0);
        // Lejos de la caja del glifo no hay contorno ni caja.
        assert_eq!(luma[4 * w + 8], 100);
        assert_eq!(luma[27 * w + 47], 100);
    }

    #[test]
    fn middle_dot_glyph_is_supported() {
        assert_eq!(glyph_for('·')[7], 0x18);
    }
}
