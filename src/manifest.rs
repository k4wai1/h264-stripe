use crate::Result;
use std::fmt::Write as FmtWrite;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct FrameIdx {
    pub offset: u64,
    pub length: u64,
    pub key: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StripeInfo {
    pub name: String,
    pub file: String,
    pub y: u32,
    pub visible_h: u32,
    pub mb_y: u32,
    pub mb_h: u32,
    pub first_mb: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GopStripe {
    pub name: String,
    pub frames: Vec<FrameIdx>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GopInfo {
    pub index: u32,
    pub start_frame: u32,
    pub frame_count: u32,
    pub stripes: Vec<GopStripe>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub version: u32,
    pub source: String,
    pub logical_w: u32,
    pub logical_h: u32,
    pub coded_w: u32,
    pub coded_h: u32,
    pub mb_w: u32,
    pub mb_h: u32,
    pub crop_left: u32,
    pub crop_right: u32,
    pub crop_top: u32,
    pub crop_bottom: u32,
    pub fps: u32,
    pub gop: u32,
    pub stripe_y: u32,
    pub stripe_h: u32,
    pub deblock_idc: u32,
    pub preset: String,
    pub crf: Option<f64>,
    pub bitrate_kbps: Option<u32>,
    pub level: String,
    pub profile: String,
    pub encoder: String,
    pub strict_vertical_bounds: bool,
    pub encoder_binary_sha256: Option<String>,
    pub encoder_patch_sha256: Option<String>,
    pub x264_commit: Option<String>,
    pub frame_count: u32,
    pub stripes: Vec<StripeInfo>,
    pub gops: Vec<GopInfo>,
    pub checksums: Vec<(String, String)>,
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => { let _ = write!(out, "\\u{:04x}", c as u32); }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl Manifest {
    pub fn save_file(&self, path: &Path) -> Result<()> {
        let mut s = String::new();
        let _ = writeln!(s, "{{");
        let _ = writeln!(s, "  \"version\": {},", self.version);
        let _ = writeln!(s, "  \"source\": {},", json_escape(&self.source));
        let _ = writeln!(s, "  \"logical_w\": {}, \"logical_h\": {},", self.logical_w, self.logical_h);
        let _ = writeln!(s, "  \"coded_w\": {}, \"coded_h\": {},", self.coded_w, self.coded_h);
        let _ = writeln!(s, "  \"mb_w\": {}, \"mb_h\": {},", self.mb_w, self.mb_h);
        let _ = writeln!(s, "  \"crop_left\": {}, \"crop_right\": {}, \"crop_top\": {}, \"crop_bottom\": {},", self.crop_left, self.crop_right, self.crop_top, self.crop_bottom);
        let _ = writeln!(s, "  \"fps\": {}, \"gop\": {},", self.fps, self.gop);
        let _ = writeln!(s, "  \"stripe_y\": {}, \"stripe_h\": {},", self.stripe_y, self.stripe_h);
        let _ = writeln!(s, "  \"deblock_idc\": {},", self.deblock_idc);
        let _ = writeln!(s, "  \"preset\": {}, \"crf\": {}, \"bitrate_kbps\": {},", json_escape(&self.preset), self.crf.map(|v| format!("{v}")).unwrap_or_else(|| "null".into()), self.bitrate_kbps.map(|v| v.to_string()).unwrap_or_else(|| "null".into()));
        let _ = writeln!(s, "  \"level\": {}, \"profile\": {},", json_escape(&self.level), json_escape(&self.profile));
        let _ = writeln!(s, "  \"encoder\": {}, \"strict_vertical_bounds\": {},", json_escape(&self.encoder), self.strict_vertical_bounds);
        let _ = writeln!(s, "  \"encoder_binary_sha256\": {}, \"encoder_patch_sha256\": {}, \"x264_commit\": {},",
            json_escape(self.encoder_binary_sha256.as_deref().unwrap_or("")),
            json_escape(self.encoder_patch_sha256.as_deref().unwrap_or("")),
            json_escape(self.x264_commit.as_deref().unwrap_or("")));
        let _ = writeln!(s, "  \"frame_count\": {},", self.frame_count);
        let _ = writeln!(s, "  \"stripes\": [");
        for (i, st) in self.stripes.iter().enumerate() {
            let comma = if i + 1 < self.stripes.len() { "," } else { "" };
            let _ = writeln!(s, "    {{\"name\": {}, \"file\": {}, \"y\": {}, \"visible_h\": {}, \"mb_y\": {}, \"mb_h\": {}, \"first_mb\": {}}}{}",
                json_escape(&st.name), json_escape(&st.file), st.y, st.visible_h, st.mb_y, st.mb_h, st.first_mb, comma);
        }
        let _ = writeln!(s, "  ],");
        let _ = writeln!(s, "  \"gops\": [");
        for (gi, gop) in self.gops.iter().enumerate() {
            let gcomma = if gi + 1 < self.gops.len() { "," } else { "" };
            let _ = writeln!(s, "    {{\"index\": {}, \"start_frame\": {}, \"frame_count\": {}, \"stripes\": [", gop.index, gop.start_frame, gop.frame_count);
            for (si, gs) in gop.stripes.iter().enumerate() {
                let scomma = if si + 1 < gop.stripes.len() { "," } else { "" };
                let _ = write!(s, "      {{\"name\": {}, \"frames\": [", json_escape(&gs.name));
                for (fi, fr) in gs.frames.iter().enumerate() {
                    if fi > 0 { s.push_str(", "); }
                    let _ = write!(s, "{{\"offset\": {}, \"length\": {}, \"key\": {}}}", fr.offset, fr.length, fr.key);
                }
                let _ = write!(s, "]}}");
                let _ = writeln!(s, "{}", scomma);
            }
            let _ = writeln!(s, "    ]}}{}", gcomma);
        }
        let _ = writeln!(s, "  ],");
        let _ = write!(s, "  \"checksums\": {{");
        for (i, (name, hash)) in self.checksums.iter().enumerate() {
            if i > 0 { s.push_str(", "); }
            let _ = write!(s, "{}: {}", json_escape(name), json_escape(hash));
        }
        let _ = writeln!(s, "}}");
        let _ = writeln!(s, "}}");
        fs::write(path, s).map_err(|e| format!("escribiendo {}: {e}", path.display()))
    }

    pub fn load_file(path: &Path) -> Result<Manifest> {
        let text = fs::read_to_string(path).map_err(|e| format!("leyendo {}: {e}", path.display()))?;
        let v = Json::parse(&text).map_err(|e| format!("manifest.json inválido: {e}"))?;
        let obj = v.as_obj().ok_or("manifest: raíz no es objeto")?;
        let get = |k: &str| -> Result<&Json> { obj_get(obj, k).ok_or_else(|| format!("manifest: falta campo '{k}'")) };
        let gu = |k: &str| -> Result<u32> { get(k)?.as_u64().map(|x| x as u32).ok_or_else(|| format!("manifest: '{k}' no es entero")) };
        let gs = |k: &str| -> Result<String> { get(k)?.as_str().map(|x| x.to_string()).ok_or_else(|| format!("manifest: '{k}' no es string")) };
        let mut stripes = Vec::new();
        for st in get("stripes")?.as_arr().ok_or("manifest: stripes no es array")? {
            let o = st.as_obj().ok_or("manifest: stripe no es objeto")?;
            stripes.push(StripeInfo {
                name: obj_get(o, "name").and_then(|x| x.as_str()).ok_or("stripe.name")?.to_string(),
                file: obj_get(o, "file").and_then(|x| x.as_str()).ok_or("stripe.file")?.to_string(),
                y: obj_get(o, "y").and_then(|x| x.as_u64()).ok_or("stripe.y")? as u32,
                visible_h: obj_get(o, "visible_h").and_then(|x| x.as_u64()).ok_or("stripe.visible_h")? as u32,
                mb_y: obj_get(o, "mb_y").and_then(|x| x.as_u64()).ok_or("stripe.mb_y")? as u32,
                mb_h: obj_get(o, "mb_h").and_then(|x| x.as_u64()).ok_or("stripe.mb_h")? as u32,
                first_mb: obj_get(o, "first_mb").and_then(|x| x.as_u64()).ok_or("stripe.first_mb")? as u32,
            });
        }
        let mut gops = Vec::new();
        for gop in get("gops")?.as_arr().ok_or("manifest: gops no es array")? {
            let o = gop.as_obj().ok_or("manifest: gop no es objeto")?;
            let mut gstripes = Vec::new();
            for gs in obj_get(o, "stripes").ok_or("gop.stripes")?.as_arr().ok_or("gop.stripes")? {
                let so = gs.as_obj().ok_or("gop.stripe no es objeto")?;
                let name = obj_get(so, "name").and_then(|x| x.as_str()).ok_or("gop.stripe.name")?.to_string();
                let mut frames = Vec::new();
                for fr in obj_get(so, "frames").ok_or("gop.frames")?.as_arr().ok_or("gop.frames")? {
                    let fo = fr.as_obj().ok_or("frame no es objeto")?;
                    frames.push(FrameIdx {
                        offset: obj_get(fo, "offset").and_then(|x| x.as_u64()).ok_or("frame.offset")?,
                        length: obj_get(fo, "length").and_then(|x| x.as_u64()).ok_or("frame.length")?,
                        key: obj_get(fo, "key").and_then(|x| x.as_bool()).ok_or("frame.key")?,
                    });
                }
                gstripes.push(GopStripe { name, frames });
            }
            gops.push(GopInfo {
                index: obj_get(o, "index").and_then(|x| x.as_u64()).ok_or("gop.index")? as u32,
                start_frame: obj_get(o, "start_frame").and_then(|x| x.as_u64()).ok_or("gop.start_frame")? as u32,
                frame_count: obj_get(o, "frame_count").and_then(|x| x.as_u64()).ok_or("gop.frame_count")? as u32,
                stripes: gstripes,
            });
        }
        let mut checksums = Vec::new();
        if let Some(cs) = obj_get(obj, "checksums") {
            if let Some(co) = cs.as_obj() {
                for (k, val) in co {
                    if let Some(h) = val.as_str() { checksums.push((k.clone(), h.to_string())); }
                }
            }
        }
        let crf = obj_get(obj, "crf").and_then(|x| x.as_f64());
        let bitrate_kbps = obj_get(obj, "bitrate_kbps").and_then(|x| x.as_u64()).map(|x| x as u32);
        // Manifest v1 did not contain encoder metadata: it was always FFmpeg/libx264.
        let encoder = obj_get(obj, "encoder").and_then(|x| x.as_str()).unwrap_or("ffmpeg").to_string();
        let strict_vertical_bounds = obj_get(obj, "strict_vertical_bounds").and_then(|x| x.as_bool()).unwrap_or(false);
        let nonempty = |k: &str| obj_get(obj, k).and_then(|x| x.as_str()).filter(|x| !x.is_empty()).map(|x| x.to_string());
        let encoder_binary_sha256 = nonempty("encoder_binary_sha256");
        let encoder_patch_sha256 = nonempty("encoder_patch_sha256");
        let x264_commit = nonempty("x264_commit");
        Ok(Manifest {
            version: gu("version")?, source: gs("source")?,
            logical_w: gu("logical_w")?, logical_h: gu("logical_h")?,
            coded_w: gu("coded_w")?, coded_h: gu("coded_h")?,
            mb_w: gu("mb_w")?, mb_h: gu("mb_h")?,
            crop_left: gu("crop_left")?, crop_right: gu("crop_right")?,
            crop_top: gu("crop_top")?, crop_bottom: gu("crop_bottom")?,
            fps: gu("fps")?, gop: gu("gop")?,
            stripe_y: gu("stripe_y")?, stripe_h: gu("stripe_h")?,
            deblock_idc: gu("deblock_idc")?,
            preset: gs("preset")?, crf, bitrate_kbps,
            level: gs("level")?, profile: gs("profile")?,
            encoder, strict_vertical_bounds, encoder_binary_sha256, encoder_patch_sha256, x264_commit,
            frame_count: gu("frame_count")?,
            stripes, gops, checksums,
        })
    }

    pub fn stripe(&self, name: &str) -> Option<&StripeInfo> { self.stripes.iter().find(|s| s.name == name) }

    pub fn frames_for_stripe(&self, name: &str) -> Result<Vec<FrameIdx>> {
        let mut out = Vec::new();
        for gop in &self.gops {
            let gs = gop.stripes.iter().find(|s| s.name == name).ok_or_else(|| format!("manifest: GOP {} sin franja {name}", gop.index))?;
            if gs.frames.len() != gop.frame_count as usize {
                return Err(format!("manifest: GOP {} franja {name} frames {} != {}", gop.index, gs.frames.len(), gop.frame_count));
            }
            out.extend_from_slice(&gs.frames);
        }
        if out.len() != self.frame_count as usize {
            return Err(format!("manifest: frames {} != frame_count {}", out.len(), self.frame_count));
        }
        Ok(out)
    }
}

fn obj_get<'a>(obj: &'a [(String, Json)], key: &str) -> Option<&'a Json> {
    obj.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null, Bool(bool), Num(f64), Str(String), Arr(Vec<Json>), Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn parse(s: &str) -> Result<Json> {
        let mut p = JsonParser { b: s.as_bytes(), i: 0 };
        p.skip_ws();
        let v = p.value()?;
        p.skip_ws();
        if p.i != p.b.len() { return Err("contenido extra tras JSON".into()); }
        Ok(v)
    }
    pub fn as_obj(&self) -> Option<&[(String, Json)]> { if let Json::Obj(o) = self { Some(o) } else { None } }
    pub fn as_arr(&self) -> Option<&[Json]> { if let Json::Arr(a) = self { Some(a) } else { None } }
    pub fn as_str(&self) -> Option<&str> { if let Json::Str(s) = self { Some(s) } else { None } }
    pub fn as_bool(&self) -> Option<bool> { if let Json::Bool(b) = self { Some(*b) } else { None } }
    pub fn as_f64(&self) -> Option<f64> { if let Json::Num(n) = self { Some(*n) } else { None } }
    pub fn as_u64(&self) -> Option<u64> {
        if let Json::Num(n) = self {
            if *n >= 0.0 && n.fract() == 0.0 { Some(*n as u64) } else { None }
        } else { None }
    }
}

struct JsonParser<'a> { b: &'a [u8], i: usize }

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\n' | b'\r' | b'\t') { self.i += 1; }
    }
    fn value(&mut self) -> Result<Json> {
        self.skip_ws();
        let b = *self.b.get(self.i).ok_or("JSON: fin inesperado")?;
        match b {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => Ok(Json::Str(self.string()?)),
            b't' => { self.literal(b"true")?; Ok(Json::Bool(true)) }
            b'f' => { self.literal(b"false")?; Ok(Json::Bool(false)) }
            b'n' => { self.literal(b"null")?; Ok(Json::Null) }
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(format!("JSON: carácter inesperado '{}' en {}", b as char, self.i)),
        }
    }
    fn literal(&mut self, lit: &[u8]) -> Result<()> {
        if self.b[self.i..].starts_with(lit) { self.i += lit.len(); Ok(()) }
        else { Err(format!("JSON: literal inválido en {}", self.i)) }
    }
    fn number(&mut self) -> Result<Json> {
        let start = self.i;
        while self.i < self.b.len() && matches!(self.b[self.i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') { self.i += 1; }
        let s = std::str::from_utf8(&self.b[start..self.i]).map_err(|_| "JSON: número inválido")?;
        let n = s.parse::<f64>().map_err(|_| format!("JSON: número inválido '{s}'"))?;
        Ok(Json::Num(n))
    }
    fn hex4(&mut self) -> Result<u32> {
        if self.i + 4 > self.b.len() { return Err("JSON: \\u incompleto".into()); }
        let s = std::str::from_utf8(&self.b[self.i..self.i + 4]).map_err(|_| "JSON: \\u inválido")?;
        let v = u32::from_str_radix(s, 16).map_err(|_| "JSON: \\u inválido")?;
        self.i += 4;
        Ok(v)
    }
    fn string(&mut self) -> Result<String> {
        if self.b.get(self.i) != Some(&b'"') { return Err("JSON: se esperaba string".into()); }
        self.i += 1;
        let mut out = String::new();
        while self.i < self.b.len() {
            let b = self.b[self.i]; self.i += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let e = *self.b.get(self.i).ok_or("JSON: escape incompleto")?; self.i += 1;
                    match e {
                        b'"' => out.push('"'), b'\\' => out.push('\\'), b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'), b'f' => out.push('\u{0c}'), b'n' => out.push('\n'),
                        b'r' => out.push('\r'), b't' => out.push('\t'),
                        b'u' => {
                            let v = self.hex4()?;
                            let ch = char::from_u32(v).ok_or("JSON: unicode inválido")?;
                            out.push(ch);
                        }
                        _ => return Err(format!("JSON: escape inválido \\{}", e as char)),
                    }
                }
                _ => {
                    let s = std::str::from_utf8(&self.b[self.i - 1..]).map_err(|_| "JSON: utf8 inválido")?;
                    let ch = s.chars().next().ok_or("JSON: utf8")?;
                    out.push(ch);
                    self.i += ch.len_utf8() - 1;
                }
            }
        }
        Err("JSON: string sin cerrar".into())
    }
    fn array(&mut self) -> Result<Json> {
        self.i += 1;
        let mut arr = Vec::new();
        self.skip_ws();
        if self.b.get(self.i) == Some(&b']') { self.i += 1; return Ok(Json::Arr(arr)); }
        loop {
            arr.push(self.value()?);
            self.skip_ws();
            match self.b.get(self.i) {
                Some(b',') => { self.i += 1; }
                Some(b']') => { self.i += 1; return Ok(Json::Arr(arr)); }
                _ => return Err(format!("JSON: array inválido en {}", self.i)),
            }
        }
    }
    fn object(&mut self) -> Result<Json> {
        self.i += 1;
        let mut obj = Vec::new();
        self.skip_ws();
        if self.b.get(self.i) == Some(&b'}') { self.i += 1; return Ok(Json::Obj(obj)); }
        loop {
            self.skip_ws();
            let key = self.string()?;
            self.skip_ws();
            if self.b.get(self.i) != Some(&b':') { return Err(format!("JSON: falta ':' en {}", self.i)); }
            self.i += 1;
            let val = self.value()?;
            obj.push((key, val));
            self.skip_ws();
            match self.b.get(self.i) {
                Some(b',') => { self.i += 1; }
                Some(b'}') => { self.i += 1; return Ok(Json::Obj(obj)); }
                _ => return Err(format!("JSON: objeto inválido en {}", self.i)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_manifest() -> Manifest {
        Manifest {
            version: 2, source: "fixtures/norm_720p_10s.mp4".into(),
            logical_w: 1280, logical_h: 720, coded_w: 1280, coded_h: 720, mb_w: 80, mb_h: 45,
            crop_left: 0, crop_right: 0, crop_top: 0, crop_bottom: 0,
            fps: 24, gop: 48, stripe_y: 128, stripe_h: 64, deblock_idc: 2,
            preset: "medium".into(), crf: Some(18.0), bitrate_kbps: None, level: "3.2".into(), profile: "high".into(),
            encoder: "x264-patched".into(), strict_vertical_bounds: true,
            encoder_binary_sha256: Some("binhash".into()), encoder_patch_sha256: Some("patchhash".into()),
            x264_commit: Some("commit".into()),
            frame_count: 48,
            stripes: vec![
                StripeInfo { name: "top".into(), file: "top.h264".into(), y: 0, visible_h: 128, mb_y: 0, mb_h: 8, first_mb: 0 },
                StripeInfo { name: "mid".into(), file: "mid.h264".into(), y: 128, visible_h: 64, mb_y: 8, mb_h: 4, first_mb: 640 },
                StripeInfo { name: "bot".into(), file: "bot.h264".into(), y: 192, visible_h: 528, mb_y: 12, mb_h: 33, first_mb: 960 },
            ],
            gops: vec![GopInfo { index: 0, start_frame: 0, frame_count: 48, stripes: vec![
                GopStripe { name: "top".into(), frames: vec![FrameIdx { offset: 4, length: 10, key: true }; 48] },
                GopStripe { name: "mid".into(), frames: vec![FrameIdx { offset: 24, length: 20, key: true }; 48] },
                GopStripe { name: "bot".into(), frames: vec![FrameIdx { offset: 44, length: 30, key: true }; 48] },
            ]}],
            checksums: vec![("top.h264".into(), "abc".into())],
        }
    }

    #[test]
    fn manifest_roundtrip() {
        let m = sample_manifest();
        let dir = std::env::temp_dir().join(format!("h264-stripe-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("manifest.json");
        m.save_file(&p).unwrap();
        let back = Manifest::load_file(&p).unwrap();
        assert_eq!(m, back);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_v1_defaults_to_ffmpeg_encoder() {
        let mut m = sample_manifest();
        m.version = 1;
        m.encoder = "ffmpeg".into();
        m.strict_vertical_bounds = false;
        m.encoder_binary_sha256 = None;
        m.encoder_patch_sha256 = None;
        m.x264_commit = None;
        let dir = std::env::temp_dir().join(format!("h264-stripe-v1-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("manifest.json");
        m.save_file(&p).unwrap();
        let mut text = fs::read_to_string(&p).unwrap();
        // Simulate a v1 manifest by removing all new fields.
        text = text.lines().filter(|l| !l.contains("\"encoder\"") && !l.contains("\"strict_vertical_bounds\"")
            && !l.contains("\"encoder_binary_sha256\"") && !l.contains("\"x264_commit\"")).collect::<Vec<_>>().join("\n");
        fs::write(&p, text).unwrap();
        let back = Manifest::load_file(&p).unwrap();
        assert_eq!(back.version, 1);
        assert_eq!(back.encoder, "ffmpeg");
        assert!(!back.strict_vertical_bounds);
        assert!(back.encoder_binary_sha256.is_none());
        assert!(back.encoder_patch_sha256.is_none());
        assert!(back.x264_commit.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_parser_handles_escapes_and_arrays() {
        let v = Json::parse(r#"{"a": "x\"y", "b": [1, 2.5, null, true]}"#).unwrap();
        let o = v.as_obj().unwrap();
        assert_eq!(obj_get(o, "a").unwrap().as_str(), Some("x\"y"));
        let arr = obj_get(o, "b").unwrap().as_arr().unwrap();
        assert_eq!(arr[0].as_u64(), Some(1));
        assert_eq!(arr[1].as_f64(), Some(2.5));
        assert_eq!(arr[2], Json::Null);
        assert_eq!(arr[3].as_bool(), Some(true));
    }
}
