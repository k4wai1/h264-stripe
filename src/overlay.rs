use crate::font8x16::{FIRST_CHAR, GLYPH_COUNT, GLYPH_H, GLYPH_W, GLYPHS};
use crate::Result;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub const RAND10_LEN: usize = 10;
/// Alfabeto de `{rand10}`: solo mayúsculas A-Z y dígitos 0-9 (36 símbolos,
/// todos presentes en `font8x16.rs`).
pub const RAND10_ALPHABET: &[u8; 36] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

/// Generador determinista splitmix64 propio (sin dependencias externas).
#[derive(Debug, Clone)]
pub struct Rand10Gen {
    state: u64,
}

impl Rand10Gen {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Semilla no reproducible a partir de reloj (nanosegundos Unix) y PID.
    pub fn from_clock_and_pid() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let pid = std::process::id() as u64;
        let mixed = mix64(nanos ^ pid.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (pid << 32));
        Self::new(mixed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix64(self.state)
    }

    /// Devuelve una cadena nueva de exactamente 10 caracteres del alfabeto
    /// `A-Z0-9`, usando rechazo para evitar sesgo de módulo.
    pub fn next_rand10(&mut self) -> String {
        let n = RAND10_ALPHABET.len() as u64;
        let threshold = 0u64.wrapping_sub(n) % n;
        let mut out = String::with_capacity(RAND10_LEN);
        while out.len() < RAND10_LEN {
            let v = self.next_u64();
            if v >= threshold {
                out.push(RAND10_ALPHABET[(v % n) as usize] as char);
            }
        }
        out
    }
}

fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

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

/// Estado determinista de marquee por slot, derivado del frame GLOBAL de salida.
/// No guarda estado mutable: dos llamadas con el mismo frame dan el mismo offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarqueeState {
    pub hold_frames: u64,
    pub speed_px: u64,
}

impl MarqueeState {
    pub fn new(hold_frames: u64, speed_px: u64) -> Self {
        Self { hold_frames, speed_px: speed_px.max(1) }
    }

    /// `hold_ms` se convierte a frames con techo para garantizar al menos la pausa pedida.
    pub fn from_ms(hold_ms: u32, speed_px: u32, fps: u32) -> Self {
        let hold_frames = if fps == 0 {
            0
        } else {
            (hold_ms as u64 * fps as u64 + 999) / 1000
        };
        Self::new(hold_frames, speed_px as u64)
    }

    /// Offset horizontal (px, <= 0) relativo al borde izquierdo de la caja.
    /// - Si el texto cabe (`text_width <= box_width`): offset 0 siempre.
    /// - Si no cabe: hold inicial, scroll derecha->izquierda a `speed_px` px/frame,
    ///   hold final, y ciclo determinista posterior.
    pub fn offset_at(&self, global_frame: u64, text_width: usize, box_width: usize) -> i32 {
        if text_width <= box_width || box_width == 0 {
            return 0;
        }
        let dist = (text_width - box_width) as u64;
        let speed = self.speed_px.max(1);
        let scroll_frames = (dist + speed - 1) / speed;
        let hold = self.hold_frames;
        let cycle = hold.saturating_mul(2).saturating_add(scroll_frames);
        if cycle == 0 {
            return 0;
        }
        let f = global_frame % cycle;
        let scrolled = if f < hold {
            0
        } else if f < hold.saturating_add(scroll_frames) {
            let step = f - hold + 1;
            step.saturating_mul(speed).min(dist)
        } else {
            dist
        };
        -(scrolled.min(i32::MAX as u64) as i32)
    }
}

pub const GLYPH_CACHE_CAPACITY: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    pub font_idx: usize,
    pub px_bits: u32,
    pub ch: char,
    pub outline: bool,
}

impl GlyphKey {
    pub fn new(font_idx: usize, px: f32, ch: char, outline: bool) -> Self {
        Self { font_idx, px_bits: px.to_bits(), ch, outline }
    }
}

#[derive(Debug, Clone)]
pub struct RasterGlyph {
    pub xmin: i32,
    pub ymin: i32,
    pub width: usize,
    pub height: usize,
    pub advance_width: f32,
    pub coverage: Vec<u8>,
}

#[derive(Debug, Clone)]
struct CacheEntry {
    key: GlyphKey,
    glyph: RasterGlyph,
    last_used: u64,
}

/// Caché acotada y determinista (LRU por tick; empate: entrada de menor índice).
/// La clave incluye fuente, tamaño, glifo y outline para no mezclar rasters.
#[derive(Debug, Clone)]
pub struct GlyphCache {
    capacity: usize,
    tick: u64,
    entries: Vec<CacheEntry>,
}

impl GlyphCache {
    pub fn new(capacity: usize) -> Self {
        Self { capacity: capacity.max(1), tick: 0, entries: Vec::new() }
    }

    pub fn bounded() -> Self {
        Self::new(GLYPH_CACHE_CAPACITY)
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains_key(&self, key: &GlyphKey) -> bool {
        self.entries.iter().any(|e| e.key == *key)
    }

    pub fn get(&mut self, key: &GlyphKey) -> Option<&RasterGlyph> {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == *key) {
            e.last_used = tick;
            return Some(&e.glyph);
        }
        None
    }

    pub fn insert(&mut self, key: GlyphKey, glyph: RasterGlyph) {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == key) {
            e.glyph = glyph;
            e.last_used = tick;
            return;
        }
        if self.entries.len() >= self.capacity {
            let mut victim = 0usize;
            for i in 1..self.entries.len() {
                if self.entries[i].last_used < self.entries[victim].last_used {
                    victim = i;
                }
            }
            self.entries.remove(victim);
        }
        self.entries.push(CacheEntry { key, glyph, last_used: tick });
    }

    pub fn get_or_insert_with<F: FnOnce() -> RasterGlyph>(
        &mut self,
        key: GlyphKey,
        f: F,
    ) -> &RasterGlyph {
        if !self.contains_key(&key) {
            let glyph = f();
            self.insert(key, glyph);
        }
        self.get(&key).expect("glifo recién insertado en caché")
    }
}

pub struct FontRenderer {
    fonts: Vec<fontdue::Font>,
    pub cache: GlyphCache,
}

impl FontRenderer {
    pub fn from_paths(paths: &[PathBuf]) -> Result<Self> {
        let mut fonts = Vec::with_capacity(paths.len());
        for path in paths {
            let data = fs::read(path).map_err(|e| format!("--font {}: {e}", path.display()))?;
            let font = fontdue::Font::from_bytes(data, fontdue::FontSettings::default())
                .map_err(|e| format!("--font {}: fuente inválida: {e}", path.display()))?;
            fonts.push(font);
        }
        Ok(Self { fonts, cache: GlyphCache::bounded() })
    }

    pub fn font_count(&self) -> usize {
        self.fonts.len()
    }

    fn pick_font(&self, ch: char) -> Option<(usize, char)> {
        for (i, font) in self.fonts.iter().enumerate() {
            if font.has_glyph(ch) {
                return Some((i, ch));
            }
        }
        if ch == ' ' || ch == '\t' {
            return None;
        }
        for (i, font) in self.fonts.iter().enumerate() {
            if font.has_glyph('?') {
                return Some((i, '?'));
            }
        }
        None
    }

    /// Calcula posiciones y advances con `Font::metrics` sin rasterizar ni
    /// tocar la caché de glifos. Las métricas son las mismas que usa
    /// `Font::rasterize`, por lo que el ancho y el layout no cambian.
    fn layout_line(&self, text: &str, px: f32, outline: bool) -> (Vec<PlacedGlyph>, usize) {
        let mut glyphs = Vec::new();
        let mut pen = 0.0f32;
        for ch in text.chars() {
            if ch == '\n' || ch == '\r' {
                continue;
            }
            if ch == '\t' {
                pen += px;
                continue;
            }
            let Some((font_idx, glyph_ch)) = self.pick_font(ch) else {
                pen += px * 0.25;
                continue;
            };
            let key = GlyphKey::new(font_idx, px, glyph_ch, outline);
            let m = self.fonts[font_idx].metrics(glyph_ch, px);
            glyphs.push(PlacedGlyph {
                key,
                pen_x: pen,
                xmin: m.xmin,
                ymin: m.ymin,
                width: m.width,
                height: m.height,
            });
            pen += m.advance_width;
        }
        let width = if pen > 0.0 { pen.ceil() as usize } else { 0 };
        (glyphs, width)
    }
}

#[derive(Debug, Clone, Copy)]
struct PlacedGlyph {
    key: GlyphKey,
    pen_x: f32,
    xmin: i32,
    ymin: i32,
    width: usize,
    height: usize,
}

fn font_px_for_height(height: usize) -> f32 {
    (height as f32 * 0.75).max(1.0)
}

pub fn measure_text_fonts(
    renderer: &mut FontRenderer,
    text: &str,
    height: usize,
    outline: bool,
) -> usize {
    let px = font_px_for_height(height);
    let (_glyphs, width) = renderer.layout_line(text, px, outline);
    width
}

fn apply_outline(mask: &mut [u8], w: usize, h: usize) {
    let base = mask.to_vec();
    for ry in 0..h {
        for rx in 0..w {
            if base[ry * w + rx] != 0 {
                continue;
            }
            let mut adjacent = false;
            'nb: for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let nx = rx as i32 + dx;
                    let ny = ry as i32 + dy;
                    if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                        continue;
                    }
                    if base[ny as usize * w + nx as usize] == 1 {
                        adjacent = true;
                        break 'nb;
                    }
                }
            }
            if adjacent {
                mask[ry * w + rx] = 2;
            }
        }
    }
}

fn composite_text_mask(
    frame: &mut [u8],
    width: usize,
    height: usize,
    clip: Region,
    mask: &[u8],
    bg: TextBg,
    bg_rect: Option<(i32, i32, i32, i32)>,
) -> Result<()> {
    check_frame(frame, width, height)?;
    if bg == TextBg::Opaque {
        if let Some((x0, y0, x1, y1)) = bg_rect {
            let cx0 = x0.max(clip.x as i32).max(0) as usize;
            let cy0 = y0.max(clip.y as i32).max(0) as usize;
            let cx1 = x1.min((clip.x + clip.w) as i32).min(width as i32).max(0) as usize;
            let cy1 = y1.min((clip.y + clip.h) as i32).min(height as i32).max(0) as usize;
            if cx1 > cx0 && cy1 > cy0 {
                fill_luma_rect(frame, width, cx0, cy0, cx1 - cx0, cy1 - cy0, 16);
                let cw = width / 2;
                let ch = height / 2;
                let u_off = width * height;
                let v_off = u_off + cw * ch;
                // Solo bloques 2x2 completamente dentro del recorte estricto.
                let clip_cx0 = (clip.x + 1) / 2;
                let clip_cx1 = (clip.x + clip.w) / 2;
                let clip_cy0 = (clip.y + 1) / 2;
                let clip_cy1 = (clip.y + clip.h) / 2;
                let start_cx = (cx0 / 2).max(clip_cx0);
                let end_cx = ((cx1 + 1) / 2).min(clip_cx1);
                let start_cy = (cy0 / 2).max(clip_cy0);
                let end_cy = ((cy1 + 1) / 2).min(clip_cy1);
                for cy in start_cy..end_cy {
                    for cx in start_cx..end_cx {
                        let idx = cy * cw + cx;
                        frame[u_off + idx] = 128;
                        frame[v_off + idx] = 128;
                    }
                }
            }
        }
    }

    for ry in 0..clip.h {
        for rx in 0..clip.w {
            let kind = mask[ry * clip.w + rx];
            if kind == 0 {
                continue;
            }
            let px = clip.x + rx;
            let py = clip.y + ry;
            frame[py * width + px] = if kind == 1 { 235 } else { 16 };
        }
    }

    if bg == TextBg::Transparent {
        let cw = width / 2;
        let ch = height / 2;
        let u_off = width * height;
        let v_off = u_off + cw * ch;
        let clip_cx0 = (clip.x + 1) / 2;
        let clip_cx1 = (clip.x + clip.w) / 2;
        let clip_cy0 = (clip.y + 1) / 2;
        let clip_cy1 = (clip.y + clip.h) / 2;
        for cy in clip_cy0..clip_cy1 {
            for cx in clip_cx0..clip_cx1 {
                let mut k = 0u8;
                for dy in 0..2 {
                    let py = cy * 2 + dy;
                    for dx in 0..2 {
                        let px = cx * 2 + dx;
                        if mask[(py - clip.y) * clip.w + (px - clip.x)] != 0 {
                            k += 1;
                        }
                    }
                }
                if k == 0 {
                    continue;
                }
                let idx = cy * cw + cx;
                frame[u_off + idx] = blend_toward_128(frame[u_off + idx], k);
                frame[v_off + idx] = blend_toward_128(frame[v_off + idx], k);
            }
        }
    }
    Ok(())
}

/// Dibuja texto con fontdue (con fallback de fuentes por glifo) dentro de `clip`,
/// con recorte horizontal estricto y outline opcional de 1 px.
pub fn paint_text_fonts(
    frame: &mut [u8],
    width: usize,
    height: usize,
    clip: Region,
    text: &str,
    bg: TextBg,
    outline: bool,
    offset_x: i32,
    renderer: &mut FontRenderer,
) -> Result<usize> {
    check_frame(frame, width, height)?;
    clip.validate(width, height)?;
    if text.is_empty() {
        return Ok(0);
    }
    let px = font_px_for_height(clip.h);
    let (glyphs, text_width) = renderer.layout_line(text, px, outline);
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_y = i32::MAX;
    let mut max_y = i32::MIN;
    for g in &glyphs {
        if g.width == 0 || g.height == 0 {
            continue;
        }
        let gx = g.pen_x.round() as i32 + g.xmin;
        min_x = min_x.min(gx);
        max_x = max_x.max(gx + g.width as i32);
        min_y = min_y.min(g.ymin);
        max_y = max_y.max(g.ymin + g.height as i32);
    }
    if min_x >= max_x || min_y >= max_y {
        return Ok(text_width);
    }
    let total_h = max_y - min_y;
    let top_screen = clip.y as i32 + (clip.h as i32 - total_h) / 2;
    let baseline_y = top_screen + max_y;
    let start_x = clip.x as i32 + offset_x;

    let mut mask = vec![0u8; clip.w * clip.h];
    let clip_x0 = clip.x as i32;
    let clip_y0 = clip.y as i32;
    let clip_x1 = (clip.x + clip.w) as i32;
    let clip_y1 = (clip.y + clip.h) as i32;
    // El contorno de 1 px puede alcanzar una caja de glifo adyacente al clip.
    let outline_margin = if outline { 1 } else { 0 };
    for g in &glyphs {
        if g.width == 0 || g.height == 0 {
            continue;
        }
        let glyph_x = start_x + g.pen_x.round() as i32 + g.xmin;
        let glyph_y = baseline_y - (g.ymin + g.height as i32);
        if glyph_x - outline_margin >= clip_x1
            || glyph_x + g.width as i32 + outline_margin <= clip_x0
            || glyph_y - outline_margin >= clip_y1
            || glyph_y + g.height as i32 + outline_margin <= clip_y0
        {
            continue;
        }
        let key = g.key;
        let fonts = &renderer.fonts;
        let cache = &mut renderer.cache;
        let rg = cache.get_or_insert_with(key, || {
            let (m, bitmap) = fonts[key.font_idx].rasterize(key.ch, px);
            RasterGlyph {
                xmin: m.xmin,
                ymin: m.ymin,
                width: m.width,
                height: m.height,
                advance_width: m.advance_width,
                coverage: bitmap,
            }
        });
        for gy in 0..g.height {
            for gx in 0..g.width {
                if rg.coverage[gy * g.width + gx] < 128 {
                    continue;
                }
                let px_i = glyph_x + gx as i32;
                let py_i = glyph_y + gy as i32;
                if px_i < clip_x0 || px_i >= clip_x1 || py_i < clip_y0 || py_i >= clip_y1 {
                    continue;
                }
                let rx = (px_i - clip_x0) as usize;
                let ry = (py_i - clip_y0) as usize;
                mask[ry * clip.w + rx] = 1;
            }
        }
    }
    if outline {
        apply_outline(&mut mask, clip.w, clip.h);
    }
    let bg_rect = Some((
        start_x + min_x,
        top_screen,
        start_x + max_x,
        top_screen + total_h,
    ));
    composite_text_mask(frame, width, height, clip, &mask, bg, bg_rect)?;
    Ok(text_width)
}

pub fn measure_text_bitmap(text: &str, height: usize) -> usize {
    let scale = (height / GLYPH_H).max(1);
    text.chars().count() * GLYPH_W * scale
}

/// Fallback bitmap ASCII (font8x16) para modo slots sin --font, con recorte estricto.
pub fn paint_text_bitmap_clipped(
    frame: &mut [u8],
    width: usize,
    height: usize,
    clip: Region,
    text: &str,
    bg: TextBg,
    outline: bool,
    offset_x: i32,
) -> Result<usize> {
    check_frame(frame, width, height)?;
    clip.validate(width, height)?;
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Ok(0);
    }
    let scale = (clip.h / GLYPH_H).max(1);
    let glyph_w = GLYPH_W * scale;
    let glyph_h = GLYPH_H * scale;
    let text_width = chars.len() * glyph_w;
    let start_x = clip.x as i32 + offset_x;
    let start_y = clip.y as i32 + (clip.h as i32 - glyph_h as i32) / 2;

    let mut mask = vec![0u8; clip.w * clip.h];
    for (ci, ch) in chars.iter().enumerate() {
        let glyph = glyph_for(*ch);
        let glyph_x = start_x + (ci * glyph_w) as i32;
        for gy in 0..GLYPH_H {
            let bits = glyph[gy];
            if bits == 0 {
                continue;
            }
            for gx in 0..GLYPH_W {
                if bits & (1 << (7 - gx)) == 0 {
                    continue;
                }
                let px0 = glyph_x + (gx * scale) as i32;
                let py0 = start_y + (gy * scale) as i32;
                for yy in py0..py0 + scale as i32 {
                    if yy < clip.y as i32 || yy >= (clip.y + clip.h) as i32 {
                        continue;
                    }
                    for xx in px0..px0 + scale as i32 {
                        if xx < clip.x as i32 || xx >= (clip.x + clip.w) as i32 {
                            continue;
                        }
                        let rx = (xx - clip.x as i32) as usize;
                        let ry = (yy - clip.y as i32) as usize;
                        mask[ry * clip.w + rx] = 1;
                    }
                }
            }
        }
    }
    if outline {
        apply_outline(&mut mask, clip.w, clip.h);
    }
    let bg_rect = Some((start_x, start_y, start_x + text_width as i32, start_y + glyph_h as i32));
    composite_text_mask(frame, width, height, clip, &mask, bg, bg_rect)?;
    Ok(text_width)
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

    fn assert_rand10_shape(s: &str) {
        assert_eq!(s.len(), RAND10_LEN, "longitud incorrecta: {s}");
        for ch in s.chars() {
            assert!(
                ch.is_ascii_uppercase() || ch.is_ascii_digit(),
                "carácter fuera de A-Z0-9: {ch:?} en {s}"
            );
        }
    }

    #[test]
    fn rand10_length_and_alphabet_are_exact() {
        let mut g = Rand10Gen::new(0xDEAD_BEEF);
        for _ in 0..64 {
            assert_rand10_shape(&g.next_rand10());
        }
        // Verifica que el alfabeto coincide exactamente con A-Z0-9.
        assert_eq!(RAND10_ALPHABET.len(), 36);
        for (i, b) in RAND10_ALPHABET.iter().enumerate() {
            let expected = if i < 26 { b'A' + i as u8 } else { b'0' + (i - 26) as u8 };
            assert_eq!(*b, expected);
        }
    }

    #[test]
    fn rand10_same_seed_same_sequence_and_known_values() {
        let mut a = Rand10Gen::new(42);
        let seq: Vec<String> = (0..4).map(|_| a.next_rand10()).collect();
        assert_eq!(
            seq,
            vec!["BTSA8GB6BC", "98OTICFJPA", "YN7BUJBTHD", "ZWFWBH3F22"]
        );
        // Misma seed: misma secuencia consecutiva desde el inicio.
        let mut b = Rand10Gen::new(42);
        for expected in &seq {
            assert_eq!(&b.next_rand10(), expected);
        }
        // Secuencias consecutivas para una seed fija (valores exactos).
        let mut c = Rand10Gen::new(0);
        assert_eq!(c.next_rand10(), "HATQ54FI9C");
        assert_eq!(c.next_rand10(), "BK1P3HVOMQ");
        assert_eq!(c.next_rand10(), "P7GEVL6E88");
        assert_eq!(c.next_rand10(), "53Y7T5X7L7");
    }

    #[test]
    fn rand10_different_seed_produces_different_sequence() {
        let mut a = Rand10Gen::new(1);
        let mut b = Rand10Gen::new(2);
        let seq_a: Vec<String> = (0..4).map(|_| a.next_rand10()).collect();
        let seq_b: Vec<String> = (0..4).map(|_| b.next_rand10()).collect();
        assert_ne!(seq_a, seq_b);
        assert_ne!(seq_a[0], seq_b[0]);
        // Determinista (no probabilístico): valores exactos para seed 1.
        assert_eq!(seq_a, vec!["FH4LV6JVAK", "78UKEX13CA", "KM7615NLTO", "QSB6PU3VUQ"]);
    }

    #[test]
    fn marquee_hold_scroll_hold_and_cycle_are_deterministic() {
        let m = MarqueeState::from_ms(3000, 2, 24);
        assert_eq!(m.hold_frames, 72);
        let (text_w, box_w) = (200usize, 100usize);
        let scroll_frames = 50u64; // ceil((200-100)/2)
        let cycle = 72 * 2 + scroll_frames;
        assert_eq!(m.offset_at(0, text_w, box_w), 0);
        assert_eq!(m.offset_at(71, text_w, box_w), 0);
        assert_eq!(m.offset_at(72, text_w, box_w), -2);
        assert_eq!(m.offset_at(73, text_w, box_w), -4);
        assert_eq!(m.offset_at(72 + scroll_frames - 1, text_w, box_w), -100);
        assert_eq!(m.offset_at(72 + scroll_frames, text_w, box_w), -100);
        assert_eq!(m.offset_at(72 + scroll_frames + 71, text_w, box_w), -100);
        assert_eq!(m.offset_at(cycle, text_w, box_w), 0);
        assert_eq!(m.offset_at(cycle + 72, text_w, box_w), -2);
        // Si cabe en la caja: quieto sin desplazamiento.
        assert_eq!(m.offset_at(1000, 100, 100), 0);
        assert_eq!(m.offset_at(1000, 50, 100), 0);
    }

    #[test]
    fn marquee_continuity_across_chunks_and_loops_uses_global_frame() {
        let m = MarqueeState::from_ms(3000, 2, 24);
        let (text_w, box_w) = (400usize, 120usize);
        let frame_count = 240u64;
        let mut seq = Vec::new();
        for loop_idx in 0..2u64 {
            for chunk_start in (0..240u64).step_by(48) {
                for fi in 0..48u64 {
                    let global = loop_idx * frame_count + chunk_start + fi;
                    seq.push(m.offset_at(global, text_w, box_w));
                }
            }
        }
        assert_eq!(seq.len(), 480);
        for (i, val) in seq.iter().enumerate() {
            assert_eq!(*val, m.offset_at(i as u64, text_w, box_w), "frame global {i}");
        }
        // El loop no reinicia el marquee: el frame 240 continúa la serie global.
        assert_eq!(m.offset_at(240, text_w, box_w), seq[240]);
        assert_ne!(m.offset_at(240, text_w, box_w), 0);
    }

    #[test]
    fn strict_clip_bitmap_outline_and_marquee_do_not_touch_outside_box() {
        let (w, h) = (64usize, 32usize);
        let mut frame = vec![0u8; w * h * 3 / 2];
        for v in &mut frame[..w * h] { *v = 100; }
        let u_off = w * h;
        let v_off = u_off + (w / 2) * (h / 2);
        for v in &mut frame[u_off..v_off] { *v = 200; }
        for v in &mut frame[v_off..] { *v = 50; }
        let clip = Region { x: 10, y: 0, w: 30, h: 32 };
        let text_w = measure_text_bitmap("ABCDEFGH", clip.h);
        assert!(text_w > clip.w);
        let m = MarqueeState::from_ms(3000, 2, 24);
        let offset = m.offset_at(72, text_w, clip.w);
        assert_eq!(offset, -2);
        paint_text_bitmap_clipped(&mut frame, w, h, clip, "ABCDEFGH", TextBg::Transparent, true, offset).unwrap();
        let luma = &frame[..w * h];
        assert!(luma.contains(&235));
        assert!(luma.contains(&16));
        for y in 0..h {
            for x in 0..w {
                let inside = x >= clip.x && x < clip.x + clip.w;
                if !inside {
                    assert_eq!(luma[y * w + x], 100, "luma fuera de caja en {x},{y}");
                    assert_eq!(frame[u_off + (y / 2) * (w / 2) + x / 2], 200, "u fuera de caja en {x},{y}");
                    assert_eq!(frame[v_off + (y / 2) * (w / 2) + x / 2], 50, "v fuera de caja en {x},{y}");
                }
            }
        }
    }

    fn fake_glyph(seed: u8) -> RasterGlyph {
        RasterGlyph {
            xmin: 0,
            ymin: 0,
            width: 2,
            height: 2,
            advance_width: 2.0,
            coverage: vec![seed; 4],
        }
    }

    #[test]
    fn glyph_cache_is_bounded_deterministic_and_reuses_entries() {
        let mut cache = GlyphCache::new(4);
        let keys: Vec<GlyphKey> = (0..6u8)
            .map(|i| GlyphKey::new(0, 16.0, (b'a' + i) as char, false))
            .collect();
        for (i, key) in keys.iter().take(4).enumerate() {
            cache.insert(*key, fake_glyph(i as u8));
        }
        assert_eq!(cache.len(), 4);
        assert!(cache.get(&keys[0]).is_some()); // refresca keys[0]
        cache.insert(keys[4], fake_glyph(4));
        assert_eq!(cache.len(), 4);
        assert!(!cache.contains_key(&keys[1]), "debe evictar la entrada menos reciente");
        assert!(cache.contains_key(&keys[0]));
        assert!(cache.contains_key(&keys[4]));
        for i in 0..100u8 {
            cache.insert(
                GlyphKey::new(1, 16.0, (b'A' + (i % 26)) as char, i % 2 == 0),
                fake_glyph(i),
            );
            assert!(cache.len() <= 4);
        }
        assert_eq!(cache.len(), 4);

        let mut bounded = GlyphCache::bounded();
        assert_eq!(bounded.capacity(), 512);
        let mut calls = 0usize;
        let key = GlyphKey::new(0, 12.0, 'x', false);
        for _ in 0..3 {
            bounded.get_or_insert_with(key, || {
                calls += 1;
                fake_glyph(1)
            });
        }
        assert_eq!(calls, 1, "misma clave debe reutilizar el raster");
        assert_eq!(bounded.len(), 1);
        for other in [
            GlyphKey::new(0, 12.0, 'x', true),
            GlyphKey::new(0, 13.0, 'x', false),
            GlyphKey::new(1, 12.0, 'x', false),
        ] {
            bounded.get_or_insert_with(other, || {
                calls += 1;
                fake_glyph(2)
            });
        }
        assert_eq!(calls, 4, "fuente/tamaño/glifo/outline forman parte de la clave");
        assert_eq!(bounded.len(), 4);
    }

    fn load_system_font_for_regression() -> Option<FontRenderer> {
        let candidates = [
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/TTF/FreeSans.ttf",
            "/usr/share/fonts/OTF/NimbusSans-Regular.otf",
        ];
        for path in candidates {
            if !std::path::Path::new(path).is_file() {
                continue;
            }
            if let Ok(renderer) = FontRenderer::from_paths(&[PathBuf::from(path)]) {
                return Some(renderer);
            }
        }
        eprintln!("skip: no hay fuente de sistema disponible para test de fontdue");
        None
    }

    #[test]
    fn measure_long_text_does_not_rasterize_or_fill_cache() {
        let Some(mut renderer) = load_system_font_for_regression() else {
            return;
        };
        let long_text = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789".repeat(20);
        let w_no_outline = measure_text_fonts(&mut renderer, &long_text, 32, false);
        let w_outline = measure_text_fonts(&mut renderer, &long_text, 32, true);
        assert!(w_no_outline > 0);
        assert_eq!(w_no_outline, w_outline, "outline no altera el ancho medido");
        assert!(
            renderer.cache.is_empty(),
            "measure_text_fonts no debe rasterizar ni llenar la caché"
        );
    }

    #[test]
    fn paint_long_text_caches_only_visible_glyphs_and_cache_stays_bounded() {
        let Some(mut renderer) = load_system_font_for_regression() else {
            return;
        };
        assert_eq!(renderer.cache.capacity(), GLYPH_CACHE_CAPACITY);
        assert_eq!(renderer.cache.capacity(), 512);
        let (w, h) = (80usize, 32usize);
        let mut frame = vec![0u8; w * h * 3 / 2];
        for v in &mut frame[..w * h] { *v = 100; }
        let clip = Region { x: 10, y: 0, w: 24, h: 32 };
        let long_text = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789".repeat(8);
        let width = measure_text_fonts(&mut renderer, &long_text, clip.h, true);
        assert!(width > clip.w, "el texto largo debe exceder el clip");
        assert!(renderer.cache.is_empty());
        paint_text_fonts(
            &mut frame, w, h, clip, &long_text, TextBg::Transparent, true, 0, &mut renderer,
        ).unwrap();
        let cached = renderer.cache.len();
        assert!(cached > 0, "debe cachear los glifos visibles");
        assert!(
            cached <= 8,
            "solo deben rasterizarse glifos visibles, no el texto completo (cache={cached})"
        );
        assert!(renderer.cache.len() <= 512);
        assert_eq!(renderer.cache.capacity(), 512);
        let cached_after_first = renderer.cache.len();
        paint_text_fonts(
            &mut frame, w, h, clip, &long_text, TextBg::Transparent, true, 0, &mut renderer,
        ).unwrap();
        assert_eq!(renderer.cache.len(), cached_after_first);
        assert!(renderer.cache.len() <= 512);
    }

    #[test]
    fn visible_glyphs_are_not_dropped_when_cache_evicts() {
        let Some(mut small) = load_system_font_for_regression() else {
            return;
        };
        let Some(mut normal) = load_system_font_for_regression() else {
            return;
        };
        small.cache = GlyphCache::new(1);
        let (w, h) = (120usize, 32usize);
        let init = vec![100u8; w * h * 3 / 2];
        let mut frame_small = init.clone();
        let mut frame_normal = init;
        let clip = Region { x: 0, y: 0, w: 120, h: 32 };
        paint_text_fonts(
            &mut frame_small, w, h, clip, "ABCDE", TextBg::Transparent, true, 0, &mut small,
        ).unwrap();
        paint_text_fonts(
            &mut frame_normal, w, h, clip, "ABCDE", TextBg::Transparent, true, 0, &mut normal,
        ).unwrap();
        assert_eq!(small.cache.len(), 1);
        assert!(small.cache.len() <= 512);
        assert_eq!(
            frame_small, frame_normal,
            "la evicción no debe hacer desaparecer glifos visibles ya pintados"
        );
    }

    #[test]
    fn cjk_long_text_only_caches_visible_glyphs_if_font_available() {
        let candidates = [
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.otf",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.otf",
            "/usr/share/fonts/truetype/noto/NotoSerifCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/truetype/arphic/uming.ttc",
            "/usr/share/fonts/truetype/fonts-japanese-gothic.ttf",
        ];
        let mut renderer = None;
        for path in candidates {
            if !std::path::Path::new(path).is_file() {
                continue;
            }
            if let Ok(candidate) = FontRenderer::from_paths(&[PathBuf::from(path)]) {
                if candidate.fonts.iter().any(|f| f.has_glyph('漢') && f.has_glyph('字')) {
                    renderer = Some(candidate);
                    break;
                }
            }
        }
        let Some(mut renderer) = renderer else {
            eprintln!("skip: no hay fuente de sistema con glifos CJK para el test de regresión");
            return;
        };
        let cjk_text = "漢字日本語中文測試文字".repeat(20);
        let (w, h) = (80usize, 32usize);
        let mut frame = vec![0u8; w * h * 3 / 2];
        let clip = Region { x: 10, y: 0, w: 32, h: 32 };
        let width = measure_text_fonts(&mut renderer, &cjk_text, clip.h, true);
        assert!(width > clip.w);
        assert!(renderer.cache.is_empty(), "medir CJK no debe rasterizar");
        paint_text_fonts(
            &mut frame, w, h, clip, &cjk_text, TextBg::Transparent, true, 0, &mut renderer,
        ).unwrap();
        let cached = renderer.cache.len();
        assert!(cached > 0, "debe cachear glifos CJK visibles");
        assert!(
            cached <= 8,
            "no deben rasterizarse los cientos de caracteres CJK fuera del clip (cache={cached})"
        );
        assert!(renderer.cache.len() <= 512);
        assert_eq!(renderer.cache.capacity(), 512);
    }

    #[test]
    fn fontdue_raster_and_outline_if_system_font_available() {
        let candidates = [
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        ];
        let Some(path) = candidates.iter().find(|p| std::path::Path::new(*p).is_file()) else {
            eprintln!("skip: no hay fuente de sistema disponible para el smoke test de fontdue");
            return;
        };
        let mut renderer = FontRenderer::from_paths(&[PathBuf::from(*path)]).unwrap();
        assert_eq!(renderer.font_count(), 1);
        let (w, h) = (80usize, 32usize);
        let mut frame = vec![0u8; w * h * 3 / 2];
        for v in &mut frame[..w * h] { *v = 100; }
        let u_off = w * h;
        let v_off = u_off + (w / 2) * (h / 2);
        for v in &mut frame[u_off..v_off] { *v = 200; }
        for v in &mut frame[v_off..] { *v = 50; }
        let clip = Region { x: 10, y: 0, w: 40, h: 32 };
        let width = measure_text_fonts(&mut renderer, "A", clip.h, true);
        assert!(width > 0);
        paint_text_fonts(&mut frame, w, h, clip, "A", TextBg::Transparent, true, 0, &mut renderer).unwrap();
        let luma = frame[..w * h].to_vec();
        assert!(luma.contains(&235), "debe haber glifos claros");
        assert!(luma.contains(&16), "debe haber contorno oscuro");
        let cached = renderer.cache.len();
        paint_text_fonts(&mut frame, w, h, clip, "A", TextBg::Transparent, true, 0, &mut renderer).unwrap();
        assert_eq!(renderer.cache.len(), cached, "segunda pasada debe reutilizar caché");
        for y in 0..h {
            for x in 0..w {
                let inside = x >= clip.x && x < clip.x + clip.w;
                if !inside {
                    assert_eq!(luma[y * w + x], 100, "luma fuera de caja en {x},{y}");
                    assert_eq!(frame[u_off + (y / 2) * (w / 2) + x / 2], 200, "u fuera de caja en {x},{y}");
                    assert_eq!(frame[v_off + (y / 2) * (w / 2) + x / 2], 50, "v fuera de caja en {x},{y}");
                }
            }
        }
    }
}
