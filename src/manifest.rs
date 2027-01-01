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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripeRole {
    Buffer,
    Editable,
}

impl StripeRole {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "buffer" => Ok(Self::Buffer),
            "editable" => Ok(Self::Editable),
            other => Err(format!("stripe.role inválido '{other}' (buffer|editable)")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Buffer => "buffer",
            Self::Editable => "editable",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioInfo {
    pub file: String,
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub bitrate_kbps: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StripeInfo {
    pub id: String,
    /// Nombre histórico (`top`/`mid`/`bot` en v1); en v2 coincide con `id`.
    pub name: String,
    pub role: StripeRole,
    pub file: String,
    pub y: u32,
    /// Altura codificada de la franja en píxeles (múltiplo de 16).
    pub h: u32,
    /// Altura visible que aporta la franja (h menos el crop inferior si es la última).
    pub visible_h: u32,
    pub mb_y: u32,
    pub mb_h: u32,
    pub first_mb: u32,
    pub bitrate_kbps: Option<u32>,
    pub slot: Option<u32>,
}

impl StripeInfo {
    pub fn rows(&self) -> u32 {
        self.h / 16
    }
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
    /// 1 = manifiesto histórico (sin `schema_version`), 2 = asset estándar actual.
    pub schema_version: u32,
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
    pub total_video_kbps: Option<u32>,
    pub editable_weight: Option<f32>,
    pub audio: Option<AudioInfo>,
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

fn format_weight(w: f32) -> String {
    // Display de f32 es el decimal más corto que hace round-trip exacto.
    format!("{w}")
}

impl Manifest {
    /// Valida que las franjas formen una partición contigua exacta de 0..coded_h.
    pub fn validate_stripes(&self) -> Result<()> {
        if self.stripes.is_empty() {
            return Err("manifest: no hay franjas".into());
        }
        if self.coded_h == 0 || self.coded_h % 16 != 0 {
            return Err(format!("manifest: coded_h={} debe ser múltiplo de 16", self.coded_h));
        }
        if self.mb_h != self.coded_h / 16 {
            return Err(format!("manifest: mb_h={} != coded_h/16={}", self.mb_h, self.coded_h / 16));
        }
        let mut expected_y = 0u32;
        let mut seen_ids = std::collections::BTreeSet::new();
        for (i, st) in self.stripes.iter().enumerate() {
            if !seen_ids.insert(st.id.clone()) {
                return Err(format!("manifest: id de franja duplicado '{}'", st.id));
            }
            if st.h == 0 || st.h % 16 != 0 {
                return Err(format!("manifest: franja '{}' h={} debe ser múltiplo de 16 > 0", st.id, st.h));
            }
            if st.y % 16 != 0 {
                return Err(format!("manifest: franja '{}' y={} debe ser múltiplo de 16", st.id, st.y));
            }
            if st.y != expected_y {
                return Err(format!(
                    "manifest: franja '{}' y={} no es contigua (se esperaba y={expected_y})",
                    st.id, st.y
                ));
            }
            if st.mb_y != st.y / 16 || st.mb_h != st.h / 16 {
                return Err(format!(
                    "manifest: franja '{}' mb_y/mb_h inconsistentes con y/h",
                    st.id
                ));
            }
            let exp_first = (st.y / 16) * self.mb_w;
            if st.first_mb != exp_first {
                return Err(format!(
                    "manifest: franja '{}' first_mb={} != ((y/16)*mb_w)={exp_first}",
                    st.id, st.first_mb
                ));
            }
            if st.y >= self.logical_h {
                return Err(format!(
                    "manifest: franja '{}' y={} fuera de altura lógica {}",
                    st.id, st.y, self.logical_h
                ));
            }
            let visible_end = (st.y + st.h).min(self.logical_h);
            let exp_visible = visible_end.saturating_sub(st.y);
            if st.visible_h != exp_visible {
                return Err(format!(
                    "manifest: franja '{}' visible_h={} != esperado {exp_visible}",
                    st.id, st.visible_h
                ));
            }
            expected_y = st.y.checked_add(st.h).ok_or("manifest: y+h desborda")?;
            if i + 1 == self.stripes.len() && expected_y != self.coded_h {
                return Err(format!(
                    "manifest: las franjas cubren 0..{expected_y}, esperado 0..{}",
                    self.coded_h
                ));
            }
        }
        Ok(())
    }

    pub fn save_file(&self, path: &Path) -> Result<()> {
        let mut s = String::new();
        let _ = writeln!(s, "{{");
        let _ = writeln!(s, "  \"schema_version\": {},", self.schema_version);
        let _ = writeln!(s, "  \"version\": {},", self.version);
        let _ = writeln!(s, "  \"source\": {},", json_escape(&self.source));
        let _ = writeln!(s, "  \"width\": {}, \"height\": {},", self.logical_w, self.logical_h);
        let _ = writeln!(s, "  \"logical_w\": {}, \"logical_h\": {},", self.logical_w, self.logical_h);
        let _ = writeln!(s, "  \"coded_w\": {}, \"coded_h\": {},", self.coded_w, self.coded_h);
        let _ = writeln!(s, "  \"mb_w\": {}, \"mb_h\": {},", self.mb_w, self.mb_h);
        let _ = writeln!(s, "  \"crop_left\": {}, \"crop_right\": {}, \"crop_top\": {}, \"crop_bottom\": {},", self.crop_left, self.crop_right, self.crop_top, self.crop_bottom);
        let _ = writeln!(s, "  \"fps\": {}, \"gop\": {},", self.fps, self.gop);
        let _ = writeln!(s, "  \"stripe_y\": {}, \"stripe_h\": {},", self.stripe_y, self.stripe_h);
        let _ = writeln!(s, "  \"deblock_idc\": {},", self.deblock_idc);
        let _ = writeln!(s, "  \"total_video_kbps\": {},", self.total_video_kbps.map(|v| v.to_string()).unwrap_or_else(|| "null".into()));
        let _ = writeln!(s, "  \"editable_weight\": {},", self.editable_weight.map(format_weight).unwrap_or_else(|| "null".into()));
        let _ = writeln!(s, "  \"audio\": {},",
            match &self.audio {
                Some(a) => format!(
                    "{{\"file\": {}, \"codec\": {}, \"sample_rate\": {}, \"channels\": {}, \"bitrate_kbps\": {}}}",
                    json_escape(&a.file), json_escape(&a.codec), a.sample_rate, a.channels, a.bitrate_kbps
                ),
                None => "null".into(),
            });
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
            let slot = st.slot.map(|v| format!(", \"slot\": {v}")).unwrap_or_default();
            let _ = writeln!(s, "    {{\"id\": {}, \"role\": {}, \"y\": {}, \"h\": {}, \"file\": {}, \"bitrate_kbps\": {}, \"visible_h\": {}, \"mb_y\": {}, \"mb_h\": {}, \"first_mb\": {}{}}}{}",
                json_escape(&st.id), json_escape(st.role.as_str()), st.y, st.h,
                json_escape(&st.file), st.bitrate_kbps.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
                st.visible_h, st.mb_y, st.mb_h, st.first_mb, slot, comma);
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
        Self::parse_json(&text)
    }

    pub fn parse_json(text: &str) -> Result<Manifest> {
        let v = Json::parse(text).map_err(|e| format!("manifest.json inválido: {e}"))?;
        let obj = v.as_obj().ok_or("manifest: raíz no es objeto")?;
        let get = |k: &str| -> Result<&Json> { obj_get(obj, k).ok_or_else(|| format!("manifest: falta campo '{k}'")) };
        let gu = |k: &str| -> Result<u32> { get(k)?.as_u64().map(|x| x as u32).ok_or_else(|| format!("manifest: '{k}' no es entero")) };
        let gu_opt = |k: &str| -> Result<Option<u32>> {
            match obj_get(obj, k) {
                None | Some(Json::Null) => Ok(None),
                Some(v) => v.as_u64().map(|x| Some(x as u32)).ok_or_else(|| format!("manifest: '{k}' no es entero")),
            }
        };
        let _gs = |k: &str| -> Result<String> { get(k)?.as_str().map(|x| x.to_string()).ok_or_else(|| format!("manifest: '{k}' no es string")) };
        let schema_version = obj_get(obj, "schema_version").and_then(|x| x.as_u64()).map(|x| x as u32).unwrap_or(1);
        let version = obj_get(obj, "version").and_then(|x| x.as_u64()).map(|x| x as u32).unwrap_or(schema_version);
        let v2 = schema_version >= 2;

        let source = obj_get(obj, "source").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let (logical_w, logical_h) = if v2 {
            let w = obj_get(obj, "width").and_then(|x| x.as_u64()).map(|x| x as u32)
                .or_else(|| obj_get(obj, "logical_w").and_then(|x| x.as_u64()).map(|x| x as u32))
                .ok_or("manifest: falta campo 'width'")?;
            let h = obj_get(obj, "height").and_then(|x| x.as_u64()).map(|x| x as u32)
                .or_else(|| obj_get(obj, "logical_h").and_then(|x| x.as_u64()).map(|x| x as u32))
                .ok_or("manifest: falta campo 'height'")?;
            (w, h)
        } else {
            (gu("logical_w")?, gu("logical_h")?)
        };
        let coded_h = if v2 {
            gu("coded_h")?
        } else {
            gu("coded_h")?
        };
        if coded_h == 0 || coded_h % 16 != 0 {
            return Err(format!("manifest: coded_h={coded_h} debe ser múltiplo de 16 > 0"));
        }
        let mb_h = obj_get(obj, "mb_h").and_then(|x| x.as_u64()).map(|x| x as u32).unwrap_or(coded_h / 16);
        let mb_w = obj_get(obj, "mb_w").and_then(|x| x.as_u64()).map(|x| x as u32)
            .unwrap_or_else(|| (logical_w + 15) / 16);
        if mb_h != coded_h / 16 {
            return Err(format!("manifest: mb_h={mb_h} != coded_h/16={}", coded_h / 16));
        }
        let coded_w = obj_get(obj, "coded_w").and_then(|x| x.as_u64()).map(|x| x as u32).unwrap_or(mb_w * 16);
        if coded_w != mb_w * 16 {
            return Err(format!("manifest: coded_w={coded_w} != mb_w*16={}", mb_w * 16));
        }
        let crop_left = gu_opt("crop_left")?.unwrap_or(0);
        let crop_right = gu_opt("crop_right")?.unwrap_or(0);
        let crop_top = gu_opt("crop_top")?.unwrap_or(0);
        let crop_bottom = if v2 { gu("crop_bottom")? } else { gu_opt("crop_bottom")?.unwrap_or(0) };
        let fps = gu("fps")?;
        let gop = gu("gop")?;
        let deblock_idc = gu("deblock_idc")?;
        let total_video_kbps = gu_opt("total_video_kbps")?;
        let editable_weight = match obj_get(obj, "editable_weight") {
            None | Some(Json::Null) => None,
            Some(v) => v.as_f64().map(|x| Some(x as f32)).ok_or("manifest: 'editable_weight' no es número")?,
        };
        let audio = match obj_get(obj, "audio") {
            None | Some(Json::Null) => None,
            Some(av) => {
                let ao = av.as_obj().ok_or("manifest: 'audio' no es objeto")?;
                let ags = |k: &str| -> Result<String> {
                    obj_get(ao, k).and_then(|x| x.as_str()).map(|x| x.to_string())
                        .ok_or_else(|| format!("manifest.audio: falta '{k}'"))
                };
                let agu = |k: &str| -> Result<u32> {
                    obj_get(ao, k).and_then(|x| x.as_u64()).map(|x| x as u32)
                        .ok_or_else(|| format!("manifest.audio: '{k}' no es entero"))
                };
                Some(AudioInfo {
                    file: ags("file")?,
                    codec: ags("codec")?,
                    sample_rate: agu("sample_rate")?,
                    channels: agu("channels")?,
                    bitrate_kbps: agu("bitrate_kbps")?,
                })
            }
        };
        if v2 && audio.is_none() {
            return Err("manifest: v2 requiere campo 'audio'".into());
        }
        let crf = obj_get(obj, "crf").and_then(|x| x.as_f64());
        let bitrate_kbps = obj_get(obj, "bitrate_kbps").and_then(|x| x.as_u64()).map(|x| x as u32)
            .or(total_video_kbps);
        // Manifest v1 did not contain encoder metadata: it was always FFmpeg/libx264.
        let encoder = obj_get(obj, "encoder").and_then(|x| x.as_str()).unwrap_or("ffmpeg").to_string();
        let strict_vertical_bounds = obj_get(obj, "strict_vertical_bounds").and_then(|x| x.as_bool()).unwrap_or(false);
        let nonempty = |k: &str| obj_get(obj, k).and_then(|x| x.as_str()).filter(|x| !x.is_empty()).map(|x| x.to_string());
        let encoder_binary_sha256 = nonempty("encoder_binary_sha256");
        let encoder_patch_sha256 = nonempty("encoder_patch_sha256");
        let x264_commit = nonempty("x264_commit");

        let mut stripes = Vec::new();
        for st in get("stripes")?.as_arr().ok_or("manifest: stripes no es array")? {
            let o = st.as_obj().ok_or("manifest: stripe no es objeto")?;
            let role = match obj_get(o, "role").and_then(|x| x.as_str()) {
                Some(r) => StripeRole::parse(r)?,
                None if !v2 => {
                    let name = obj_get(o, "name").and_then(|x| x.as_str()).ok_or("stripe.name")?;
                    if name == "mid" { StripeRole::Editable } else { StripeRole::Buffer }
                }
                None => return Err("manifest: stripe v2 sin campo 'role'".into()),
            };
            let id = if v2 {
                obj_get(o, "id").and_then(|x| x.as_str()).ok_or("stripe.id")?.to_string()
            } else {
                obj_get(o, "name").and_then(|x| x.as_str()).ok_or("stripe.name")?.to_string()
            };
            let name = obj_get(o, "name").and_then(|x| x.as_str()).unwrap_or(&id).to_string();
            let file = obj_get(o, "file").and_then(|x| x.as_str()).ok_or("stripe.file")?.to_string();
            let y = obj_get(o, "y").and_then(|x| x.as_u64()).ok_or("stripe.y")? as u32;
            let mb_y = obj_get(o, "mb_y").and_then(|x| x.as_u64()).map(|x| x as u32).unwrap_or(y / 16);
            let h_opt = obj_get(o, "h").and_then(|x| x.as_u64()).map(|x| x as u32);
            let mb_h_opt = obj_get(o, "mb_h").and_then(|x| x.as_u64()).map(|x| x as u32);
            let (h, mb_h) = match (h_opt, mb_h_opt) {
                (Some(h), Some(mb_h)) => {
                    if h != mb_h * 16 {
                        return Err(format!("manifest: stripe '{id}' h={h} != mb_h*16={}", mb_h * 16));
                    }
                    (h, mb_h)
                }
                (Some(h), None) => {
                    if h == 0 || h % 16 != 0 {
                        return Err(format!("manifest: stripe '{id}' h={h} debe ser múltiplo de 16 > 0"));
                    }
                    (h, h / 16)
                }
                (None, Some(mb_h)) => (mb_h * 16, mb_h),
                (None, None) => return Err(format!("manifest: stripe '{id}' sin h ni mb_h")),
            };
            let visible_h = obj_get(o, "visible_h").and_then(|x| x.as_u64()).map(|x| x as u32)
                .unwrap_or_else(|| (y + h).min(logical_h).saturating_sub(y));
            let first_mb = obj_get(o, "first_mb").and_then(|x| x.as_u64()).map(|x| x as u32)
                .unwrap_or(mb_y * mb_w);
            let stripe_bitrate = obj_get(o, "bitrate_kbps").and_then(|x| x.as_u64()).map(|x| x as u32);
            let slot = obj_get(o, "slot").and_then(|x| x.as_u64()).map(|x| x as u32)
                .or(if !v2 && role == StripeRole::Editable { Some(0) } else { None });
            stripes.push(StripeInfo {
                id, name, role, file, y, h, visible_h, mb_y, mb_h, first_mb,
                bitrate_kbps: stripe_bitrate, slot,
            });
        }
        // En v1 el bitrate global del manifiesto se aplicaba a la franja editable mid.
        if !v2 {
            for st in &mut stripes {
                if st.role == StripeRole::Editable && st.bitrate_kbps.is_none() {
                    st.bitrate_kbps = bitrate_kbps;
                }
            }
        }
        let mut gops = Vec::new();
        if let Some(gops_json) = obj_get(obj, "gops") {
            for gop in gops_json.as_arr().ok_or("manifest: gops no es array")? {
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
        }
        let mut checksums = Vec::new();
        if let Some(cs) = obj_get(obj, "checksums") {
            if let Some(co) = cs.as_obj() {
                for (k, val) in co {
                    if let Some(h) = val.as_str() { checksums.push((k.clone(), h.to_string())); }
                }
            }
        }
        let frame_count = obj_get(obj, "frame_count").and_then(|x| x.as_u64()).map(|x| x as u32)
            .or_else(|| gops.iter().map(|g| g.start_frame + g.frame_count).max())
            .unwrap_or(0);
        let default_level = if logical_h >= 1080 { "4.0" } else { "3.2" };
        let preset = obj_get(obj, "preset").and_then(|x| x.as_str()).unwrap_or("medium").to_string();
        let level = obj_get(obj, "level").and_then(|x| x.as_str()).unwrap_or(default_level).to_string();
        let profile = obj_get(obj, "profile").and_then(|x| x.as_str()).unwrap_or("high").to_string();
        let stripe_y = obj_get(obj, "stripe_y").and_then(|x| x.as_u64()).map(|x| x as u32)
            .or_else(|| stripes.iter().find(|s| s.role == StripeRole::Editable).map(|s| s.y))
            .unwrap_or(0);
        let stripe_h = obj_get(obj, "stripe_h").and_then(|x| x.as_u64()).map(|x| x as u32)
            .or_else(|| stripes.iter().find(|s| s.role == StripeRole::Editable).map(|s| s.h))
            .unwrap_or(0);
        let m = Manifest {
            schema_version, version, source,
            logical_w, logical_h, coded_w, coded_h, mb_w, mb_h,
            crop_left, crop_right, crop_top, crop_bottom,
            fps, gop, stripe_y, stripe_h, deblock_idc,
            preset, crf, bitrate_kbps, level, profile,
            encoder, strict_vertical_bounds, encoder_binary_sha256, encoder_patch_sha256, x264_commit,
            frame_count, total_video_kbps, editable_weight, audio,
            stripes, gops, checksums,
        };
        m.validate_stripes()?;
        Ok(m)
    }

    pub fn stripe(&self, name: &str) -> Option<&StripeInfo> {
        self.stripes.iter().find(|s| s.name == name || s.id == name)
    }

    pub fn editable_stripes(&self) -> Vec<&StripeInfo> {
        self.stripes.iter().filter(|s| s.role == StripeRole::Editable).collect()
    }

    pub fn buffer_stripes(&self) -> Vec<&StripeInfo> {
        self.stripes.iter().filter(|s| s.role == StripeRole::Buffer).collect()
    }

    pub fn frames_for_stripe(&self, name: &str) -> Result<Vec<FrameIdx>> {
        let mut out = Vec::new();
        if self.gops.is_empty() {
            return Err(format!("manifest: sin gops para la franja {name}"));
        }
        for gop in &self.gops {
            let gs = gop.stripes.iter().find(|s| s.name == name || self.stripe(name).map_or(false, |st| s.name == st.id))
                .ok_or_else(|| format!("manifest: GOP {} sin franja {name}", gop.index))?;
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

    fn sample_v2() -> Manifest {
        Manifest {
            schema_version: 2, version: 2, source: "fixtures/norm_720p_10s.mp4".into(),
            logical_w: 1280, logical_h: 720, coded_w: 1280, coded_h: 720, mb_w: 80, mb_h: 45,
            crop_left: 0, crop_right: 0, crop_top: 0, crop_bottom: 0,
            fps: 24, gop: 48, stripe_y: 128, stripe_h: 64, deblock_idc: 2,
            preset: "medium".into(), crf: None, bitrate_kbps: Some(1800), level: "3.2".into(), profile: "high".into(),
            encoder: "x264-patched".into(), strict_vertical_bounds: true,
            encoder_binary_sha256: Some("binhash".into()), encoder_patch_sha256: Some("patchhash".into()),
            x264_commit: Some("commit".into()),
            frame_count: 48,
            total_video_kbps: Some(1800), editable_weight: Some(1.0),
            audio: Some(AudioInfo {
                file: "audio.aac".into(), codec: "aac-lc".into(),
                sample_rate: 44100, channels: 2, bitrate_kbps: 160,
            }),
            stripes: vec![
                StripeInfo { id: "00_buf_0_128".into(), name: "00_buf_0_128".into(), role: StripeRole::Buffer,
                    file: "stripes/00_buf_0_128.h264".into(), y: 0, h: 128, visible_h: 128,
                    mb_y: 0, mb_h: 8, first_mb: 0, bitrate_kbps: Some(320), slot: None },
                StripeInfo { id: "01_edit_128_64".into(), name: "01_edit_128_64".into(), role: StripeRole::Editable,
                    file: "stripes/01_edit_128_64.h264".into(), y: 128, h: 64, visible_h: 64,
                    mb_y: 8, mb_h: 4, first_mb: 640, bitrate_kbps: Some(160), slot: Some(0) },
                StripeInfo { id: "02_buf_192_528".into(), name: "02_buf_192_528".into(), role: StripeRole::Buffer,
                    file: "stripes/02_buf_192_528.h264".into(), y: 192, h: 528, visible_h: 528,
                    mb_y: 12, mb_h: 33, first_mb: 960, bitrate_kbps: Some(1320), slot: None },
            ],
            gops: vec![GopInfo { index: 0, start_frame: 0, frame_count: 48, stripes: vec![
                GopStripe { name: "00_buf_0_128".into(), frames: vec![FrameIdx { offset: 4, length: 10, key: true }; 48] },
                GopStripe { name: "01_edit_128_64".into(), frames: vec![FrameIdx { offset: 24, length: 20, key: true }; 48] },
                GopStripe { name: "02_buf_192_528".into(), frames: vec![FrameIdx { offset: 44, length: 30, key: true }; 48] },
            ]}],
            checksums: vec![("stripes/00_buf_0_128.h264".into(), "abc".into())],
        }
    }

    #[test]
    fn manifest_v2_roundtrip() {
        let m = sample_v2();
        let dir = std::env::temp_dir().join(format!("h264-stripe-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("manifest.json");
        m.save_file(&p).unwrap();
        let back = Manifest::load_file(&p).unwrap();
        assert_eq!(m, back);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_v1_defaults_to_ffmpeg_and_maps_mid_editable() {
        let legacy = r#"{
          "version": 2,
          "source": "old.mp4",
          "logical_w": 1280, "logical_h": 720,
          "coded_w": 1280, "coded_h": 720,
          "mb_w": 80, "mb_h": 45,
          "crop_left": 0, "crop_right": 0, "crop_top": 0, "crop_bottom": 0,
          "fps": 24, "gop": 48,
          "stripe_y": 128, "stripe_h": 64,
          "deblock_idc": 2,
          "preset": "medium", "crf": null, "bitrate_kbps": 980,
          "level": "3.2", "profile": "high",
          "frame_count": 48,
          "stripes": [
            {"name": "top", "file": "top.h264", "y": 0, "visible_h": 128, "mb_y": 0, "mb_h": 8, "first_mb": 0},
            {"name": "mid", "file": "mid.h264", "y": 128, "visible_h": 64, "mb_y": 8, "mb_h": 4, "first_mb": 640},
            {"name": "bot", "file": "bot.h264", "y": 192, "visible_h": 528, "mb_y": 12, "mb_h": 33, "first_mb": 960}
          ],
          "gops": [],
          "checksums": {}
        }"#;
        let m = Manifest::parse_json(legacy).unwrap();
        assert_eq!(m.schema_version, 1);
        assert_eq!(m.encoder, "ffmpeg");
        assert!(!m.strict_vertical_bounds);
        assert!(m.encoder_binary_sha256.is_none());
        assert_eq!(m.stripes.len(), 3);
        assert_eq!(m.stripes[0].role, StripeRole::Buffer);
        assert_eq!(m.stripes[1].role, StripeRole::Editable);
        assert_eq!(m.stripes[2].role, StripeRole::Buffer);
        assert_eq!(m.stripes[1].bitrate_kbps, Some(980));
        assert!(m.audio.is_none());
    }

    #[test]
    fn manifest_v2_parses_minimal_spec_fields() {
        let minimal = r#"{
          "schema_version": 2,
          "width": 1280, "height": 720, "coded_h": 720, "crop_bottom": 0,
          "fps": 24, "gop": 48, "deblock_idc": 2,
          "total_video_kbps": 1800, "editable_weight": 1.0,
          "audio": {"file": "audio.aac", "codec": "aac-lc", "sample_rate": 44100, "channels": 2, "bitrate_kbps": 160},
          "stripes": [
            {"id": "00_buf_0_128", "role": "buffer", "y": 0, "h": 128, "file": "stripes/00_buf_0_128.h264", "bitrate_kbps": 320},
            {"id": "01_edit_128_64", "role": "editable", "y": 128, "h": 64, "file": "stripes/01_edit_128_64.h264", "bitrate_kbps": 160, "slot": 0},
            {"id": "02_buf_192_528", "role": "buffer", "y": 192, "h": 528, "file": "stripes/02_buf_192_528.h264", "bitrate_kbps": 1320}
          ]
        }"#;
        let m = Manifest::parse_json(minimal).unwrap();
        assert_eq!(m.schema_version, 2);
        assert_eq!(m.logical_w, 1280);
        assert_eq!(m.logical_h, 720);
        assert_eq!(m.coded_h, 720);
        assert_eq!(m.mb_w, 80);
        assert_eq!(m.mb_h, 45);
        assert_eq!(m.stripes.len(), 3);
        assert_eq!(m.stripes[1].role, StripeRole::Editable);
        assert_eq!(m.stripes[1].mb_h, 4);
        assert_eq!(m.stripes[1].first_mb, 640);
        assert_eq!(m.stripes[1].slot, Some(0));
        assert_eq!(m.audio.as_ref().unwrap().bitrate_kbps, 160);
        assert_eq!(m.total_video_kbps, Some(1800));
    }

    #[test]
    fn manifest_v2_requires_audio_and_validates_stripe_partition() {
        let mut m = sample_v2();
        m.audio = None;
        let err = {
            // Save writes audio:null; loading a v2 manifest without audio must fail.
            let dir = std::env::temp_dir().join(format!("h264-stripe-v2-noaudio-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            let p = dir.join("manifest.json");
            m.save_file(&p).unwrap();
            let r = Manifest::load_file(&p).err().unwrap();
            let _ = fs::remove_dir_all(&dir);
            r
        };
        assert!(err.contains("audio"), "{err}");

        let mut gap = sample_v2();
        gap.stripes[1].y = 144;
        gap.stripes[1].mb_y = 9;
        gap.stripes[1].first_mb = 9 * 80;
        assert!(gap.validate_stripes().is_err());

        let mut overlap = sample_v2();
        overlap.stripes[1].y = 112;
        overlap.stripes[1].mb_y = 7;
        overlap.stripes[1].first_mb = 7 * 80;
        assert!(overlap.validate_stripes().is_err());

        let mut short = sample_v2();
        short.stripes.pop();
        assert!(short.validate_stripes().is_err());
    }

    #[test]
    fn manifest_v2_rejects_non_multiple_of_16_stripe() {
        let mut m = sample_v2();
        m.stripes[1].h = 40;
        m.stripes[1].mb_h = 2;
        assert!(m.validate_stripes().is_err());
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
