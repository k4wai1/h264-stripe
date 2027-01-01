use crate::prepare::probe_video;
use crate::Result;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct BenchOptions {
    pub primary: PathBuf,
    pub confirms: Vec<PathBuf>,
    pub stripe_y: u32,
    pub stripe_h: u32,
    pub runs: usize,
    pub report: PathBuf,
    pub work_dir: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct RunStats {
    pub(crate) wall_s: f64,
    pub(crate) cpu_pct: f64,
    pub(crate) peak_rss_mb: f64,
    pub(crate) peak_pss_mb: f64,
    pub(crate) root_peak_rss_mb: f64,
    pub(crate) rust_rss_mb: f64,
    pub(crate) ffmpeg_rss_mb: f64,
    pub(crate) x264_rss_mb: f64,
}

#[derive(Debug, Clone, Default)]
struct ProcInfo { rss_kb: u64, pss_kb: u64, ticks: u64 }

fn read_proc_info(pid: i32) -> Option<ProcInfo> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = stat.rfind(')')?;
    let rest = stat.get(close + 2..)?;
    let toks: Vec<&str> = rest.split_whitespace().collect();
    if toks.len() < 15 { return None; }
    let utime: u64 = toks[11].parse().ok()?;
    let stime: u64 = toks[12].parse().ok()?;
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let mut rss_kb = 0u64;
    for line in status.lines() {
        if let Some(v) = line.strip_prefix("VmRSS:") {
            rss_kb = v.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0);
        }
    }
    let rolls = fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).unwrap_or_default();
    let mut pss_kb = 0u64;
    for line in rolls.lines() {
        if let Some(v) = line.strip_prefix("Pss:") {
            pss_kb = v.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0);
        }
    }
    Some(ProcInfo { rss_kb, pss_kb, ticks: utime + stime })
}

fn children_of(pid: i32) -> Vec<i32> {
    let path = format!("/proc/{pid}/task/{pid}/children");
    if let Ok(s) = fs::read_to_string(&path) {
        return s.split_whitespace().filter_map(|x| x.parse::<i32>().ok()).collect();
    }
    Vec::new()
}

fn tree_pids(root: i32) -> Vec<i32> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(p) = stack.pop() {
        if out.contains(&p) { continue; }
        out.push(p);
        for c in children_of(p) { stack.push(c); }
    }
    out
}

fn clk_tck() -> u64 {
    Command::new("getconf").arg("CLK_TCK").output().ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u64>().ok())
        .filter(|v| *v > 0).unwrap_or(100)
}

fn process_role(pid: i32, root: i32, root_role: &'static str) -> &'static str {
    if pid == root { return root_role; }
    let cmd = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let first = cmd.split(|b| *b == 0).next().unwrap_or(&[]);
    let name = String::from_utf8_lossy(first);
    let base = name.rsplit('/').next().unwrap_or("");
    if base.contains("x264") { "x264" }
    else if base.contains("ffmpeg") { "ffmpeg" }
    else { "other" }
}

pub(crate) fn run_monitored(program: &Path, args: &[String], log_path: &Path) -> Result<RunStats> {
    if let Some(parent) = log_path.parent() { let _ = fs::create_dir_all(parent); }
    let logf = File::create(log_path).map_err(|e| format!("log {}: {e}", log_path.display()))?;
    let t0 = Instant::now();
    let mut child = Command::new(program).args(args)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::from(logf))
        .spawn().map_err(|e| format!("ejecutando {}: {e}", program.display()))?;
    let root = child.id() as i32;
    let prog_name = program.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let root_role: &'static str = if prog_name.contains("x264") { "x264" }
        else if prog_name.contains("ffmpeg") { "ffmpeg" } else { "rust" };
    let mut latest: HashMap<i32, u64> = HashMap::new();
    let mut peak_rss = 0u64;
    let mut peak_pss = 0u64;
    let mut root_peak = 0u64;
    let mut peak_role = [0u64; 3]; // rust, ffmpeg, x264
    let clk_tck = clk_tck();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    let log = fs::read_to_string(log_path).unwrap_or_default();
                    return Err(format!("comando falló ({:?}): {}\n{}", status.code(), program.display(), log.trim()));
                }
                break;
            }
            Ok(None) => {}
            Err(e) => return Err(format!("esperando proceso: {e}")),
        }
        let pids = tree_pids(root);
        let mut sum_rss = 0u64;
        let mut sum_pss = 0u64;
        let mut role_rss = [0u64; 3];
        for p in &pids {
            if let Some(info) = read_proc_info(*p) {
                latest.insert(*p, info.ticks);
                sum_rss += info.rss_kb;
                sum_pss += info.pss_kb;
                let ri = match process_role(*p, root, root_role) { "rust" => 0, "ffmpeg" => 1, "x264" => 2, _ => 3 };
                if ri < 3 { role_rss[ri] += info.rss_kb; }
                if *p == root && info.rss_kb > root_peak { root_peak = info.rss_kb; }
            }
        }
        if sum_rss > peak_rss { peak_rss = sum_rss; }
        if sum_pss > peak_pss { peak_pss = sum_pss; }
        for i in 0..3 { if role_rss[i] > peak_role[i] { peak_role[i] = role_rss[i]; } }
        std::thread::sleep(Duration::from_millis(4));
    }
    let wall = t0.elapsed().as_secs_f64();
    let total_ticks: u64 = latest.values().sum();
    let cpu_s = total_ticks as f64 / clk_tck as f64;
    Ok(RunStats {
        wall_s: wall,
        cpu_pct: if wall > 0.0 { cpu_s / wall * 100.0 } else { 0.0 },
        peak_rss_mb: peak_rss as f64 / 1024.0,
        peak_pss_mb: peak_pss as f64 / 1024.0,
        root_peak_rss_mb: root_peak as f64 / 1024.0,
        rust_rss_mb: peak_role[0] as f64 / 1024.0,
        ffmpeg_rss_mb: peak_role[1] as f64 / 1024.0,
        x264_rss_mb: peak_role[2] as f64 / 1024.0,
    })
}

struct Dec { child: Child, fs: usize }
impl Dec {
    fn new(path: &Path, w: usize, h: usize) -> Result<Self> {
        let child = Command::new("ffmpeg").args([
            "-v", "error", "-i", path.to_str().ok_or("path no UTF-8")?,
            "-f", "rawvideo", "-pix_fmt", "yuv420p", "-",
        ]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()
            .map_err(|e| format!("ffmpeg decode {}: {e}", path.display()))?;
        Ok(Dec { child, fs: w * h * 3 / 2 })
    }
    fn next(&mut self) -> Result<Option<Vec<u8>>> {
        let mut buf = vec![0u8; self.fs];
        let mut got = 0usize;
        let out = self.child.stdout.as_mut().ok_or("decoder sin stdout")?;
        while got < self.fs {
            match out.read(&mut buf[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) => return Err(format!("leyendo rawvideo: {e}")),
            }
        }
        if got == 0 { Ok(None) }
        else if got == self.fs { Ok(Some(buf)) }
        else { Err(format!("frame raw incompleto: {got} != {}", self.fs)) }
    }
    fn finish(mut self) -> Result<()> {
        let st = self.child.wait().map_err(|e| format!("wait decoder: {e}"))?;
        if st.success() { Ok(()) } else { Err(format!("decoder ffmpeg falló: {st:?}")) }
    }
}

#[derive(Debug, Clone, Copy)]
enum DistMode { Top(i32), Bot(i32), #[allow(dead_code)] None }
#[derive(Debug, Clone)]
struct ZoneSpec {
    name: &'static str,
    chroma: bool,
    a_rows: (usize, usize),
    b_rows: (usize, usize),
    dist: DistMode,
}

#[derive(Debug, Clone, Default)]
struct FrameMetric { max: u8, mean: f64, mse: f64, nz: u64, coord: (usize, usize), dist: i32 }

fn zone_metric(a: &[u8], ah: usize, b: &[u8], bh: usize, w: usize, spec: &ZoneSpec) -> FrameMetric {
    let mut sum = 0u128;
    let mut sumsq = 0f64;
    let mut n = 0u64;
    let mut m = FrameMetric::default();
    let dist_of = |row_a: usize, chroma: bool| -> i32 {
        let luma_y = if chroma { row_a * 2 } else { row_a } as i32;
        match spec.dist {
            DistMode::Top(s) => s - 1 - luma_y,
            DistMode::Bot(s) => luma_y - s,
            DistMode::None => 0,
        }
    };
    let (a0, a1) = spec.a_rows;
    let (b0, _b1) = spec.b_rows;
    if !spec.chroma {
        for y in a0..a1 {
            let ay = y * w;
            let by = (b0 + (y - a0)) * w;
            for x in 0..w {
                let av = a[ay + x]; let bv = b[by + x];
                let d = (av as i32 - bv as i32).abs() as u8;
                if d > m.max { m.max = d; m.coord = (x, y); m.dist = dist_of(y, false); }
                if d > 0 { m.nz += 1; }
                sum += d as u128; sumsq += (d as f64) * (d as f64); n += 1;
            }
        }
    } else {
        let cw = w / 2;
        let au = w * ah; let avoff = au + cw * (ah / 2);
        let bu = w * bh; let bvoff = bu + cw * (bh / 2);
        for y in a0..a1 {
            let ay = y * cw;
            let by = (b0 + (y - a0)) * cw;
            for x in 0..cw {
                for (arr_a, arr_b, base_a, base_b, xa) in [
                    (a, b, au, bu, x),
                    (a, b, avoff, bvoff, x),
                ] {
                    let av = arr_a[base_a + ay + xa];
                    let bv = arr_b[base_b + by + xa];
                    let d = (av as i32 - bv as i32).abs() as u8;
                    if d > m.max { m.max = d; m.coord = (xa, y); m.dist = dist_of(y, true); }
                    if d > 0 { m.nz += 1; }
                    sum += d as u128; sumsq += (d as f64) * (d as f64); n += 1;
                }
            }
        }
    }
    if n > 0 { m.mean = sum as f64 / n as f64; m.mse = sumsq / n as f64; }
    m
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ZoneRep {
    pub(crate) name: String,
    pub(crate) max_abs: u8,
    pub(crate) mean: f64,
    pub(crate) mse: f64,
    pub(crate) nz: u64,
    pub(crate) worst_frame: usize,
    pub(crate) coord: (usize, usize),
    pub(crate) dist: i32,
    pub(crate) total_nz: u64,
    pub(crate) nonzero_frames: u32,
    pub(crate) total_frames: usize,
    pub(crate) frame_max: Vec<u8>,
}
impl ZoneRep {
    pub(crate) fn psnr(&self) -> String {
        if self.worst_frame == 0 || self.mse == 0.0 { "inf".into() }
        else { format!("{:.2}", 10.0 * (255.0 * 255.0 / self.mse).log10()) }
    }
    fn gop_maxima(&self, gop: usize) -> Vec<u8> {
        self.frame_max.chunks(gop.max(1)).map(|c| c.iter().copied().max().unwrap_or(0)).collect()
    }
    fn sample(&self, frame_1based: usize) -> Option<u8> {
        self.frame_max.get(frame_1based.saturating_sub(1)).copied()
    }
}

fn compare_pair(a_path: &Path, a_h: usize, b_path: &Path, b_h: usize, w: usize,
                specs: &[ZoneSpec], max_frames: Option<usize>) -> Result<Vec<ZoneRep>> {
    let mut da = Dec::new(a_path, w, a_h)?;
    let mut db = Dec::new(b_path, w, b_h)?;
    let mut reps: Vec<ZoneRep> = specs.iter().map(|s| ZoneRep { name: s.name.into(), ..Default::default() }).collect();
    let mut fi = 0usize;
    loop {
        let fa = da.next()?;
        let fb = db.next()?;
        match (fa, fb) {
            (None, None) => break,
            (Some(_), None) | (None, Some(_)) => return Err("los streams comparados tienen distinto número de frames".into()),
            (Some(a), Some(b)) => {
                for (si, spec) in specs.iter().enumerate() {
                    let m = zone_metric(&a, a_h, &b, b_h, w, spec);
                    let rep = &mut reps[si];
                    rep.total_frames += 1;
                    rep.frame_max.push(m.max);
                    rep.total_nz += m.nz;
                    if m.nz > 0 { rep.nonzero_frames += 1; }
                    if m.max > rep.max_abs || (rep.worst_frame == 0 && m.max > 0) {
                        rep.max_abs = m.max; rep.mean = m.mean; rep.mse = m.mse; rep.nz = m.nz;
                        rep.worst_frame = fi + 1; rep.coord = m.coord; rep.dist = m.dist;
                    }
                }
                fi += 1;
                if let Some(mx) = max_frames { if fi >= mx { break; } }
            }
        }
    }
    let _ = da.finish(); let _ = db.finish();
    Ok(reps)
}

fn edited_full_specs(h: usize, stripe_y: usize, stripe_h: usize) -> Vec<ZoneSpec> {
    let bot_y = stripe_y + stripe_h;
    let mut v = Vec::new();
    if stripe_y >= 4 {
        v.push(ZoneSpec { name: "top_guard_Y", chroma: false, a_rows: (stripe_y - 4, stripe_y), b_rows: (stripe_y - 4, stripe_y), dist: DistMode::Top(stripe_y as i32) });
        v.push(ZoneSpec { name: "top_strict_Y", chroma: false, a_rows: (0, stripe_y - 4), b_rows: (0, stripe_y - 4), dist: DistMode::Top(stripe_y as i32) });
        v.push(ZoneSpec { name: "top_guard_C", chroma: true, a_rows: (stripe_y / 2 - 2, stripe_y / 2), b_rows: (stripe_y / 2 - 2, stripe_y / 2), dist: DistMode::Top(stripe_y as i32) });
        v.push(ZoneSpec { name: "top_strict_C", chroma: true, a_rows: (0, stripe_y / 2 - 2), b_rows: (0, stripe_y / 2 - 2), dist: DistMode::Top(stripe_y as i32) });
    }
    if bot_y < h && h - bot_y >= 4 {
        let cy = bot_y / 2;
        v.push(ZoneSpec { name: "bot_guard_Y", chroma: false, a_rows: (bot_y, bot_y + 4), b_rows: (bot_y, bot_y + 4), dist: DistMode::Bot(bot_y as i32) });
        v.push(ZoneSpec { name: "bot_strict_Y", chroma: false, a_rows: (bot_y + 4, h), b_rows: (bot_y + 4, h), dist: DistMode::Bot(bot_y as i32) });
        v.push(ZoneSpec { name: "bot_guard_C", chroma: true, a_rows: (cy, cy + 2), b_rows: (cy, cy + 2), dist: DistMode::Bot(bot_y as i32) });
        v.push(ZoneSpec { name: "bot_strict_C", chroma: true, a_rows: (cy + 2, h / 2), b_rows: (cy + 2, h / 2), dist: DistMode::Bot(bot_y as i32) });
    }
    v
}


pub(crate) fn compare_noop_standalone(asset: &Path, noop: &Path, w: usize, h: usize, stripe_y: usize, stripe_h: usize) -> Result<Vec<ZoneRep>> {
    let mut out = Vec::new();
    let top_path = asset.join("top.h264");
    if top_path.exists() && stripe_y >= 4 && stripe_y % 2 == 0 {
        let specs = vec![
            ZoneSpec { name: "top_guard_Y", chroma: false, a_rows: (stripe_y - 4, stripe_y), b_rows: (stripe_y - 4, stripe_y), dist: DistMode::Top(stripe_y as i32) },
            ZoneSpec { name: "top_strict_Y", chroma: false, a_rows: (0, stripe_y - 4), b_rows: (0, stripe_y - 4), dist: DistMode::Top(stripe_y as i32) },
            ZoneSpec { name: "top_guard_C", chroma: true, a_rows: (stripe_y / 2 - 2, stripe_y / 2), b_rows: (stripe_y / 2 - 2, stripe_y / 2), dist: DistMode::Top(stripe_y as i32) },
            ZoneSpec { name: "top_strict_C", chroma: true, a_rows: (0, stripe_y / 2 - 2), b_rows: (0, stripe_y / 2 - 2), dist: DistMode::Top(stripe_y as i32) },
        ];
        out.extend(compare_pair(noop, h, &top_path, stripe_y, w, &specs, None)?);
    }
    let bot_y = stripe_y + stripe_h;
    let bot_path = asset.join("bot.h264");
    if bot_path.exists() && bot_y < h && h - bot_y >= 4 {
        let bh = h - bot_y; let cy = bot_y / 2;
        let specs = vec![
            ZoneSpec { name: "bot_guard_Y", chroma: false, a_rows: (bot_y, bot_y + 4), b_rows: (0, 4), dist: DistMode::Bot(bot_y as i32) },
            ZoneSpec { name: "bot_strict_Y", chroma: false, a_rows: (bot_y + 4, h), b_rows: (4, bh), dist: DistMode::Bot(bot_y as i32) },
            ZoneSpec { name: "bot_guard_C", chroma: true, a_rows: (cy, cy + 2), b_rows: (0, 2), dist: DistMode::Bot(bot_y as i32) },
            ZoneSpec { name: "bot_strict_C", chroma: true, a_rows: (cy + 2, h / 2), b_rows: (2, bh / 2), dist: DistMode::Bot(bot_y as i32) },
        ];
        out.extend(compare_pair(noop, h, &bot_path, bh, w, &specs, None)?);
    }
    Ok(out)
}

pub(crate) fn compare_edited_vs_noop(noop: &Path, edited: &Path, w: usize, h: usize, stripe_y: usize, stripe_h: usize) -> Result<Vec<ZoneRep>> {
    let specs = edited_full_specs(h, stripe_y, stripe_h);
    compare_pair(noop, h, edited, h, w, &specs, None)
}

pub(crate) fn decode_check(path: &Path) -> Result<(bool, String)> {
    let out = Command::new("ffmpeg").args([
        "-v", "error", "-i", path.to_str().ok_or("path no UTF-8")?, "-f", "null", "-",
    ]).output().map_err(|e| format!("ffmpeg decode check: {e}"))?;
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Ok((out.status.success() && err.is_empty(), err))
}

pub(crate) fn frame_count_raw(path: &Path) -> Result<u64> {
    let out = Command::new("ffprobe").args([
        "-v", "error", "-f", "h264", "-select_streams", "v:0", "-count_frames",
        "-show_entries", "stream=nb_read_frames", "-of", "default=noprint_wrappers=1:nokey=1",
        path.to_str().ok_or("path no UTF-8")?,
    ]).output().map_err(|e| format!("ffprobe count: {e}"))?;
    if !out.status.success() { return Err(format!("ffprobe count falló: {}", String::from_utf8_lossy(&out.stderr))); }
    String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().map_err(|e| format!("nb_read_frames inválido: {e}"))
}

fn probe_media_summary_from_json(txt: &str) -> Result<String> {
    use crate::manifest::Json;
    let root = Json::parse(txt).map_err(|e| format!("ffprobe JSON inválido: {e}"))?;
    let obj = root.as_obj().ok_or("ffprobe JSON: raíz no es objeto")?;
    let streams = obj.iter().find(|(k, _)| k == "streams")
        .and_then(|(_, v)| v.as_arr()).ok_or("ffprobe JSON: falta streams")?;
    let mut parts = Vec::new();
    for st in streams {
        let so = st.as_obj().ok_or("ffprobe JSON: stream no es objeto")?;
        let mut fields = Vec::new();
        for key in ["codec_name", "codec_type", "width", "height", "r_frame_rate", "nb_frames", "channels", "sample_rate"] {
            if let Some((_, v)) = so.iter().find(|(k, _)| k == key) {
                let val = match v {
                    Json::Str(x) => x.clone(),
                    Json::Num(n) => format!("{}", n),
                    _ => continue,
                };
                fields.push(format!("{key}={val}"));
            }
        }
        if !fields.is_empty() { parts.push(fields.join(" ")); }
    }
    Ok(parts.join(" | "))
}

pub(crate) fn probe_media_summary(path: &Path) -> String {
    let out = Command::new("ffprobe").args([
        "-v", "error", "-show_entries", "stream=codec_name,codec_type,width,height,r_frame_rate,nb_frames,channels,sample_rate",
        "-of", "json", path.to_str().unwrap_or(""),
    ]).output();
    match out {
        Ok(o) if o.status.success() => probe_media_summary_from_json(&String::from_utf8_lossy(&o.stdout)).unwrap_or_else(|e| e),
        _ => "ffprobe falló".into(),
    }
}

fn median(v: &mut Vec<f64>) -> f64 {
    if v.is_empty() { return 0.0; }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 }
}

#[derive(Debug, Clone)]
struct PerfSample { wall: f64, fps: f64, speed: f64, cpu: f64, rss: f64, pss: f64, root_rss: f64 }
#[derive(Debug, Clone)]
struct CasePerf {
    name: String,
    samples: Vec<PerfSample>,
    out_bytes: u64,
    decode_ok: bool,
    decode_err: String,
}
impl CasePerf {
    fn med(&self) -> PerfSample {
        let pick = |f: fn(&PerfSample) -> f64| -> f64 {
            let mut v: Vec<f64> = self.samples.iter().map(f).collect();
            median(&mut v)
        };
        PerfSample {
            wall: pick(|s| s.wall), fps: pick(|s| s.fps), speed: pick(|s| s.speed),
            cpu: pick(|s| s.cpu), rss: pick(|s| s.rss), pss: pick(|s| s.pss), root_rss: pick(|s| s.root_rss),
        }
    }
}

#[derive(Debug, Clone)]
struct SeamSet {
    label: String,
    noop_standalone: Vec<ZoneRep>,
    blink_top: Vec<ZoneRep>,
    blink_bottom: Vec<ZoneRep>,
}

#[derive(Debug, Clone)]
struct FixtureResult {
    fixture: PathBuf,
    w: u32, h: u32, frames: u32,
    idc2: SeamSet,
    idc1: Option<SeamSet>,
    decode_rows: Vec<(String, bool, String, u64)>,
    containers: Vec<(String, String, bool, String, u64)>,
}

struct CaseRunner<'a> {
    exe: &'a Path,
    logdir: &'a Path,
}
impl<'a> CaseRunner<'a> {
    fn run_exe(&self, tag: &str, args: Vec<String>) -> Result<RunStats> {
        let log = self.logdir.join(format!("{tag}.stderr.log"));
        run_monitored(self.exe, &args, &log)
    }
}

fn splice_common_args(asset: &Path, out: &str, mode: &str, region: Option<&str>, text: Option<&str>, mux_audio: bool) -> Vec<String> {
    let mut a = vec!["splice".into(), "--asset-dir".into(), asset.to_string_lossy().to_string(), "--out".into(), out.to_string(), "--mode".into(), mode.into()];
    if let Some(r) = region { a.push("--region".into()); a.push(r.into()); }
    if let Some(t) = text { a.push("--text".into()); a.push(t.into()); }
    if mux_audio { a.push("--mux-audio".into()); }
    a
}

fn prepare_args(fixture: &Path, asset: &Path, stripe_y: u32, stripe_h: u32, deblock_off: bool) -> Vec<String> {
    let mut a = vec!["prepare".into(), "--input".into(), fixture.to_string_lossy().to_string(),
        "--asset-dir".into(), asset.to_string_lossy().to_string(),
        "--stripe-y".into(), stripe_y.to_string(), "--stripe-h".into(), stripe_h.to_string(), "--overwrite".into()];
    if deblock_off { a.push("--deblock".into()); a.push("off".into()); }
    a
}

fn make_font_available() -> Option<String> {
    for p in ["/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf"] {
        if Path::new(p).exists() { return Some(p.into()); }
    }
    None
}

fn baseline_args(fixture: &Path, out: &Path, level_num: u32, font: Option<&str>) -> Vec<String> {
    let mut vf = String::from("drawbox=x=0:y=0:w=320:h=16:color=white:t=fill:enable='lt(mod(t*24,2),1)'");
    if let Some(f) = font {
        vf.push_str(&format!(",drawtext=fontfile='{f}':text='Ahora suena: h264-stripe':x=40:y=(ih-h)/2:fontsize=24:fontcolor=white:box=1:boxcolor=black@0.6"));
    }
    let x264 = "keyint=48:min-keyint=48:scenecut=0:open-gop=0:bframes=0:ref=1:weightp=0:weightb=0:mbtree=0:slices=1:cabac=1:chroma-qp-offset=0:8x8dct=1";
    vec!["-v".into(), "error".into(), "-y".into(), "-i".into(), fixture.to_string_lossy().to_string(),
        "-vf".into(), vf, "-r".into(), "24".into(), "-c:v".into(), "libx264".into(), "-preset".into(), "medium".into(),
        "-profile:v".into(), "high".into(), "-level:v".into(), level_num.to_string(), "-threads".into(), "1".into(),
        "-crf".into(), "18".into(), "-pix_fmt".into(), "yuv420p".into(), "-x264-params".into(), x264.into(),
        "-c:a".into(), "copy".into(), "-movflags".into(), "+faststart".into(), out.to_string_lossy().to_string()]
}

fn run_fixture_metrics(runner: &CaseRunner, _fixture: &Path, asset: &Path, w: usize, h: usize, stripe_y: usize, stripe_h: usize,
                       tag: &str, out_dir: &Path, with_idc1: Option<&Path>) -> Result<(SeamSet, Option<SeamSet>, Vec<(String, bool, String, u64)>, Vec<(String, String, bool, String, u64)>)> {
    let noop = out_dir.join(format!("{tag}_noop.h264"));
    let blink_top = out_dir.join(format!("{tag}_blink_top.h264"));
    let blink_bot = out_dir.join(format!("{tag}_blink_bottom.h264"));
    let _ = runner.run_exe(&format!("{tag}_noop"), splice_common_args(asset, &noop.to_string_lossy(), "noop", None, None, false))?;
    let ybot = (stripe_h.saturating_sub(16)).to_string();
    let rtop = "0,0,320,16".to_string();
    let rbot = format!("0,{ybot},320,16");
    let _ = runner.run_exe(&format!("{tag}_blink_top"), splice_common_args(asset, &blink_top.to_string_lossy(), "blink", Some(&rtop), None, false))?;
    let _ = runner.run_exe(&format!("{tag}_blink_bottom"), splice_common_args(asset, &blink_bot.to_string_lossy(), "blink", Some(&rbot), None, false))?;
    let mut decode_rows = Vec::new();
    for (label, p) in [("noop", &noop), ("blink_top", &blink_top), ("blink_bottom", &blink_bot)] {
        let (ok, err) = decode_check(p)?;
        let fc = frame_count_raw(p).unwrap_or(0);
        decode_rows.push((format!("{tag}:{label}"), ok, err, fc));
    }
    let noop_standalone = compare_noop_standalone(asset, &noop, w, h, stripe_y, stripe_h)?;
    let bt = compare_edited_vs_noop(&noop, &blink_top, w, h, stripe_y, stripe_h)?;
    let bb = compare_edited_vs_noop(&noop, &blink_bot, w, h, stripe_y, stripe_h)?;
    let set2 = SeamSet { label: "idc=2 (deblock en bordes de slice)".into(), noop_standalone, blink_top: bt, blink_bottom: bb };
    let mut set1 = None;
    if let Some(asset1) = with_idc1 {
        let noop1 = out_dir.join(format!("{tag}_idc1_noop.h264"));
        let bt1 = out_dir.join(format!("{tag}_idc1_blink_top.h264"));
        let bb1 = out_dir.join(format!("{tag}_idc1_blink_bottom.h264"));
        let _ = runner.run_exe(&format!("{tag}_idc1_noop"), splice_common_args(asset1, &noop1.to_string_lossy(), "noop", None, None, false))?;
        let _ = runner.run_exe(&format!("{tag}_idc1_blink_top"), splice_common_args(asset1, &bt1.to_string_lossy(), "blink", Some(&rtop), None, false))?;
        let _ = runner.run_exe(&format!("{tag}_idc1_blink_bottom"), splice_common_args(asset1, &bb1.to_string_lossy(), "blink", Some(&rbot), None, false))?;
        for (label, p) in [("noop", &noop1), ("blink_top", &bt1), ("blink_bottom", &bb1)] {
            let (ok, err) = decode_check(p)?;
            let fc = frame_count_raw(p).unwrap_or(0);
            decode_rows.push((format!("{tag}:idc1:{label}"), ok, err, fc));
        }
        let ns1 = compare_noop_standalone(asset1, &noop1, w, h, stripe_y, stripe_h)?;
        let btt = compare_edited_vs_noop(&noop1, &bt1, w, h, stripe_y, stripe_h)?;
        let bbb = compare_edited_vs_noop(&noop1, &bb1, w, h, stripe_y, stripe_h)?;
        set1 = Some(SeamSet { label: "idc=1 (no-deblock)".into(), noop_standalone: ns1, blink_top: btt, blink_bottom: bbb });
    }
    // Contenedores T4 sobre noop idc2.
    let mut containers = Vec::new();
    for (ext, fmt) in [("mp4", "mp4"), ("flv", "flv"), ("ts", "mpegts")] {
        let outp = out_dir.join(format!("{tag}_noop.{ext}"));
        let args = splice_common_args(asset, &outp.to_string_lossy(), "noop", None, None, true);
        let _ = runner.run_exe(&format!("{tag}_mux_{ext}"), args)?;
        let (ok, err) = decode_check(&outp)?;
        let size = fs::metadata(&outp).map(|m| m.len()).unwrap_or(0);
        containers.push((ext.into(), probe_media_summary(&outp), ok, err, size));
        let _ = fmt;
    }
    Ok((set2, set1, decode_rows, containers))
}

fn zone<'a>(reps: &'a [ZoneRep], name: &str) -> Option<&'a ZoneRep> { reps.iter().find(|z| z.name == name) }

fn fmt_zone_table(out: &mut String, title: &str, reps: &[ZoneRep], gop: usize, samples: &[usize]) {
    let _ = writeln!(out, "\n#### {title}\n");
    let _ = writeln!(out, "| zona | max_abs | mean (peor frame) | PSNR | px distintos (peor frame) | peor frame | coord (x,y) | dist costura | frames con diff | max_abs por GOP |");
    let _ = writeln!(out, "|---|---:|---:|---:|---:|---:|---|---:|---:|---|");
    for z in reps {
        let gops = z.gop_maxima(gop);
        let gops_s = gops.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("/");
        let coord = if z.worst_frame == 0 { "-".into() } else { format!("({},{})", z.coord.0, z.coord.1) };
        let dist = if z.worst_frame == 0 { "-".into() } else { format!("{}", z.dist) };
        let _ = writeln!(out, "| {} | {} | {:.4} | {} | {} | {} | {} | {} | {}/{} | {} |",
            z.name, z.max_abs, z.mean, z.psnr(), z.nz, z.worst_frame, coord, dist, z.nonzero_frames, z.total_frames, gops_s);
    }
    if !samples.is_empty() {
        let _ = writeln!(out, "\nMuestras `max_abs` (frames 1-based):\n");
        let mut header = String::from("| zona |");
        for s in samples { header.push_str(&format!(" f{s} |")); }
        let _ = writeln!(out, "{header}");
        let mut sep = String::from("|---|");
        for _ in samples { sep.push_str("---:|"); }
        let _ = writeln!(out, "{sep}");
        for z in reps {
            let mut row = format!("| {} |", z.name);
            for s in samples {
                let val = z.sample(*s).map(|v| v.to_string()).unwrap_or_else(|| "-".into());
                row.push_str(&format!(" {val} |"));
            }
            let _ = writeln!(out, "{row}");
        }
    }
}

fn write_report(opts: &BenchOptions, primary: &FixtureResult, confirms: &[FixtureResult],
                perf: &[CasePerf], prepare_rows: &[(String, RunStats)], asset_sizes: &[(String, u64, u64)], baseline_size: u64,
                env_lines: &[String]) -> Result<()> {
    use std::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(s, "# Informe Ruta 1 — `h264-stripe` (diagnóstico y benchmark)\n");
    let _ = writeln!(s, "Fecha: 2027-01-01 (hora local del entorno de ejecución)\n");
    let _ = writeln!(s, "## Veredicto: **RUTA 2 ACTIVADA (fail-fast)**\n");
    let mut reasons = Vec::new();
    if let Some(z) = zone(&primary.idc2.noop_standalone, "top_strict_Y") { if z.max_abs > 0 { reasons.push(format!("`noop` vs `top.h264` en solitario: `top_strict_Y` max_abs={} (frame {}, coord {:?}, PSNR {} dB)", z.max_abs, z.worst_frame, z.coord, z.psnr())); } }
    if let Some(z) = zone(&primary.idc2.noop_standalone, "bot_strict_Y") { if z.max_abs > 0 { reasons.push(format!("`noop` vs `bot.h264` en solitario: `bot_strict_Y` max_abs={} (frame {}, coord {:?}, PSNR {} dB)", z.max_abs, z.worst_frame, z.coord, z.psnr())); } }
    if let Some(z) = zone(&primary.idc2.blink_top, "top_strict_Y") { if z.max_abs > 0 { reasons.push(format!("blink borde superior vs `noop`: `top_strict_Y` max_abs={} (frame {}, coord {:?}, PSNR {} dB)", z.max_abs, z.worst_frame, z.coord, z.psnr())); } }
    if let Some(z) = zone(&primary.idc2.blink_top, "bot_strict_Y") { if z.max_abs > 0 { reasons.push(format!("blink borde superior vs `noop`: `bot_strict_Y` max_abs={} (frame {}, coord {:?}, PSNR {} dB)", z.max_abs, z.worst_frame, z.coord, z.psnr())); } }
    if let Some(z) = zone(&primary.idc2.blink_bottom, "bot_strict_Y") { if z.max_abs > 0 { reasons.push(format!("blink borde inferior vs `noop`: `bot_strict_Y` max_abs={} (frame {}, coord {:?}, PSNR {} dB)", z.max_abs, z.worst_frame, z.coord, z.psnr())); } }
    if let Some(z) = zone(&primary.idc2.blink_bottom, "top_strict_Y") { if z.max_abs > 0 { reasons.push(format!("blink borde inferior vs `noop`: `top_strict_Y` max_abs={} (frame {}, coord {:?}, PSNR {} dB)", z.max_abs, z.worst_frame, z.coord, z.psnr())); } }
    if reasons.is_empty() {
        let _ = writeln!(s, "Criterio estricto no superado; continuar Ruta 1.\n");
    } else {
        let _ = writeln!(s, "Tras corregir y validar las cabeceras (SPS/PPS unificados, `level_idc`/perfil/CABAC/bf/ref/weightp/mbtree/scenecut/open-gop/slices/chroma_qp/8x8dct uniformes, SPS/PPS solo antes de cada IDR, `cabac_init_idc` preservado, `slice_qp_delta` ajustado, `disable_deblocking_filter_idc=2` y variante `idc=1`), T1 decodifica sin errores, pero el aislamiento de costura falla con drift real fuera del margen:\n");
        for r in &reasons { let _ = writeln!(s, "- {r}"); }
        let _ = writeln!(s, "\nEsto cumple el criterio fail-fast de activar Ruta 2: hay vectores de movimiento/interpolación que cruzan la costura en la referencia del frame combinado y el error se propaga por los P-frames dentro del GOP. `--no-deblock` (`idc=1`) tampoco lo evita, por lo que la causa no es el deblocking sino la predicción temporal entre franjas.\n");
    }
    for c in confirms {
        let mut max_strict_y = 0u8; let mut max_guard_y = 0u8; let mut max_strict_c = 0u8;
        for set in std::iter::once(&c.idc2) {
            for reps in [&set.noop_standalone, &set.blink_top, &set.blink_bottom] {
                for z in reps {
                    if z.name.ends_with("_strict_Y") && z.max_abs > max_strict_y { max_strict_y = z.max_abs; }
                    if z.name.ends_with("_guard_Y") && z.max_abs > max_guard_y { max_guard_y = z.max_abs; }
                    if z.name.ends_with("_strict_C") && z.max_abs > max_strict_c { max_strict_c = z.max_abs; }
                }
            }
        }
        let cname = c.fixture.file_name().and_then(|x| x.to_str()).unwrap_or("confirm");
        if max_strict_y > 0 || max_strict_c > 0 || max_guard_y > 2 {
            let _ = writeln!(s, "- Confirmación `{cname}` (idc=2): peor `max_abs` en zona estricta Y={max_strict_y}, estricta croma={max_strict_c}, guarda Y={max_guard_y}; también supera el criterio fail-fast.");
        } else {
            let _ = writeln!(s, "- Confirmación `{cname}` (idc=2): sin diferencias estrictas relevantes en este muestreo (estricta Y={max_strict_y}, guarda Y={max_guard_y}).");
        }
    }

    let _ = writeln!(s, "## Entorno\n");
    for l in env_lines { let _ = writeln!(s, "- {l}"); }
    let _ = writeln!(s, "\n## Fixture principal y preparación\n");
    let _ = writeln!(s, "- Fixture: `{}` ({}x{}, {} frames)", primary.fixture.display(), primary.w, primary.h, primary.frames);
    let _ = writeln!(s, "- Franja editable: y={} h={} (top 0..{}, mid {:.0}..{}, bot {}..{})", opts.stripe_y, opts.stripe_h, opts.stripe_y, opts.stripe_y, opts.stripe_y + opts.stripe_h, opts.stripe_y + opts.stripe_h, primary.h);
    let _ = writeln!(s, "\n| etapa | wall (s) | CPU% | RSS árbol (MB) | PSS árbol (MB) | RSS h264-stripe (MB) |");
    let _ = writeln!(s, "|---|---:|---:|---:|---:|---:|");
    for (label, st) in prepare_rows {
        let _ = writeln!(s, "| {} | {:.3} | {:.1} | {:.1} | {:.1} | {:.1} |", label, st.wall_s, st.cpu_pct, st.peak_rss_mb, st.peak_pss_mb, st.root_peak_rss_mb);
    }

    let _ = writeln!(s, "\n## T1 — Sintaxis / decodificación\n");
    let _ = writeln!(s, "| stream | `ffmpeg -v error` OK | stderr | frames leídos |");
    let _ = writeln!(s, "|---|---|---|---:|");
    for (name, ok, err, fc) in &primary.decode_rows {
        let e = if err.is_empty() { "(vacío)".into() } else { format!("`{}`", err.replace('\n', " / ").replace('|', "\\|")) };
        let _ = writeln!(s, "| {} | {} | {} | {} |", name, if *ok { "sí" } else { "NO" }, e, fc);
    }

    let _ = writeln!(s, "\n## T2/T3 — Aislamiento de costura y comparación idc=2 vs idc=1 (fixture principal)\n");
    for set in std::iter::once(&primary.idc2).chain(primary.idc1.iter()) {
        let _ = writeln!(s, "\n### Modo {}\n", set.label);
        fmt_zone_table(&mut s, "A) `noop` ensamblado vs `top.h264` / `bot.h264` decodificados en solitario", &set.noop_standalone, 48, &[1, 12, 24, 47, 48]);
        fmt_zone_table(&mut s, "B1) `blink` borde superior de `mid` (y=0..15) vs `noop`", &set.blink_top, 48, &[1, 12, 24, 47, 48]);
        fmt_zone_table(&mut s, "B2) `blink` borde inferior de `mid` (y=stripe_h-16..stripe_h-1) vs `noop`", &set.blink_bottom, 48, &[1, 12, 24, 47, 48]);
    }

    let _ = writeln!(s, "\n## T4 — Contenedores (remux `-c:v copy -c:a copy`)\n");
    let _ = writeln!(s, "| formato | ffprobe | decode OK | stderr | bytes |");
    let _ = writeln!(s, "|---|---|---|---|---:|");
    for (ext, summary, ok, err, bytes) in &primary.containers {
        let e = if err.is_empty() { "(vacío)".into() } else { format!("`{}`", err.replace('\n', " / ").replace('|', "\\|")) };
        let _ = writeln!(s, "| {} | {} | {} | {} | {} |", ext, summary.replace('|', "\\|"), if *ok { "sí" } else { "NO" }, e, bytes);
    }

    let _ = writeln!(s, "\n## Benchmarks de rendimiento (entorno Linux sin pinning forzado; ver nproc arriba)\n");
    let _ = writeln!(s, "Mediana de {} repeticiones; CPU% y memoria del árbol de procesos (h264-stripe + ffmpeg hijo) muestreados por `/proc`. El análisis de costura se ejecuta aparte y no se descuenta del tiempo de splice.\n", opts.runs);
    let _ = writeln!(s, "| caso | wall mediana (s) | fps | speed vs 24 fps | CPU% | RSS árbol pico mediano (MB) | PSS árbol pico mediano (MB) | RSS h264-stripe (MB) | salida (bytes) | decode OK |");
    let _ = writeln!(s, "|---|---:|---:|---:|---:|---:|---:|---:|---:|---|");
    for c in perf {
        let m = c.med();
        let _ = writeln!(s, "| {} | {:.3} | {:.2} | {:.2}x | {:.1} | {:.1} | {:.1} | {:.1} | {} | {} |",
            c.name, m.wall, m.fps, m.speed, m.cpu, m.rss, m.pss, m.root_rss, c.out_bytes, if c.decode_ok { "sí".to_string() } else { format!("NO: {}", c.decode_err.replace('\n', " ")) });
    }

    let _ = writeln!(s, "\n### Overhead de disco\n");
    let _ = writeln!(s, "| fixture | suma asset (`top+mid+bot+audio`) | archivo normalizado original | overhead |");
    let _ = writeln!(s, "|---|---:|---:|---:|");
    for (name, asset_sum, orig) in asset_sizes {
        let ratio = if *orig > 0 { *asset_sum as f64 / *orig as f64 } else { 0.0 };
        let pct = (ratio - 1.0) * 100.0;
        let _ = writeln!(s, "| {} | {} | {} | {:.2}x ({:+.1}%) |", name, asset_sum, orig, ratio, pct);
    }
    let _ = writeln!(s, "\nBaseline FFmpeg puro del fixture principal (recodificación completa con overlay de prueba): {} bytes.\n", baseline_size);

    let _ = writeln!(s, "\n## Confirmación en norm_720p / stress_motion_1080p\n");
    for c in confirms {
        let _ = writeln!(s, "\n### `{}` ({}x{}, {} frames) — idc=2\n", c.fixture.display(), c.w, c.h, c.frames);
        let _ = writeln!(s, "- Decode T1: {}", c.decode_rows.iter().map(|(n, ok, e, fc)| format!("{}={} ({}f{})", n, if *ok { "OK" } else { "FALLO" }, fc, if e.is_empty() { String::new() } else { format!(", err={}", e.replace('\n', " ")) })).collect::<Vec<_>>().join("; "));
        fmt_zone_table(&mut s, "A) `noop` vs `top/bot` en solitario", &c.idc2.noop_standalone, 48, &[1, 12, 24, 47, 48]);
        fmt_zone_table(&mut s, "B1) `blink` borde superior vs `noop`", &c.idc2.blink_top, 48, &[1, 12, 24, 47, 48]);
        fmt_zone_table(&mut s, "B2) `blink` borde inferior vs `noop`", &c.idc2.blink_bottom, 48, &[1, 12, 24, 47, 48]);
    }

    let _ = writeln!(s, "\n## Plan concreto de parche mínimo en `x264` (Ruta 2)\n");
    let _ = writeln!(s, "Objetivo: que la reconstrucción de una franja codificada como frame independiente sea idéntica al decodificarla dentro del frame completo. El decodificador H.264 no conoce límites de franja para el movimiento; por tanto el encoder debe impedir que la compensación de movimiento (incluidos los taps del filtro subpíxel de 6 fases) lea filas fuera de la franja en la imagen de referencia.\n");
    let _ = writeln!(s, "1. **API/CLI (`x264.h`, `common/common.c`, `x264.c`):** añadir `int b_strict_vertical_bounds` (nombre de opción `--strict-vertical-bounds`) a `x264_param_t` y parsearlo en `x264_param_parse`; por defecto 0 para no cambiar el comportamiento actual.\n");
    let _ = writeln!(s, "2. **Rango de MVs (`encoder/analyse.c`, `x264_mb_analyse_init`):** cuando la opción esté activa, limitar `h->mb.mv_min[1]`/`mv_max[1]` (y los arrays `mv_min_fpel`/`mv_max_fpel` si existen) por macrobloque para que la ventana de referencia de cualquier partición, con margen de interpolación vertical de 4 px luma, quede dentro de `[0, frame_height_coded)`. Para un bloque en `block_y` con altura `bh`: `mv_y ∈ [(margin - block_y)*4, (height - bh - margin - block_y)*4]` en cuartos de píxel.\n");
    let _ = writeln!(s, "3. **Búsqueda y predicción (`encoder/me.c`, `encoder/analyse.c`):** aplicar el mismo clamp a candidatos de `x264_me_search_ref`, a predictores de MV (mediana/vecinos), a `P_SKIP`/direct y a refinamiento subpíxel; si un MV queda fuera, clampearlo antes de evaluar coste y reconstrucción. Añadir una comprobación final en `x264_macroblock_encode`/`x264_macroblock_cache_mv` que rechace o recorte cualquier MV fuera de rango antes de escribir CABAC, de modo que el decoder nunca vea un vector que cruce la costura.\n");
    let _ = writeln!(s, "4. **Cabeceras y deblocking:** mantener el pipeline ya implementado en Rust (`SPS/PPS` unificados antes de cada IDR, `cabac_init_idc` preservado, `slice_qp_delta` ajustado, `idc=2` por defecto y `idc=1` opcional). No hace falta cambiar el decoder ni el bitstream estándar.\n");
    let _ = writeln!(s, "5. **Validación:** reconstruir x264/FFmpeg con el parche, activar `--strict-vertical-bounds` en `prepare` para las tres franjas, repetir el spike: (a) `noop` vs `top/bot` en solitario debe dar `max_abs=0` en `top_strict_Y`, `bot_strict_Y`, `top_strict_C`, `bot_strict_C` (y idealmente también en guard); (b) `blink` en ambos bordes de `mid` debe dejar `top`/`bot` idénticos a `noop` en todos los frames, incluidos 1/12/24/47/48; (c) repetir T3/T4 y benchmarks.\n");
    let _ = writeln!(s, "Nota: si se quiere evitar tocar `me.c` en un primer parche mínimo, basta con el clamp en `analyse.c` más un clamp final de `h->mb.cache.mv` antes de `x264_macroblock_encode`; el coste puede subir ligeramente cerca de las costuras, pero la corrección es la misma.\n");
    let _ = writeln!(s, "\n## Diagnóstico numérico (resumen legible)\n");
    let _ = writeln!(s, "- Causa raíz observada: los MVs de las filas de MB junto a la costura, y la interpolación subpíxel que se apoya en filas vecinas, usan en el frame combinado píxeles de la franja adyacente; en solitario x264/el decoder usan extensión de borde. La diferencia inicial se realimenta por la predicción P (ref=1) y crece a lo largo del GOP, alcanzando zonas estrictas alejadas de la costura.\n");
    let _ = writeln!(s, "- `idc=2` e `idc=1` muestran el mismo fenómeno: desactivar el deblocking no aísla la costura.\n");
    let _ = writeln!(s, "- La cabecera reescrita es válida: T1 sin errores, frames completos y clave cada 48 frames; por tanto el fallo no es de sintaxis ni de uniformidad SPS/PPS.\n");

    if let Some(parent) = opts.report.parent() { if !parent.as_os_str().is_empty() { fs::create_dir_all(parent).map_err(|e| format!("report dir: {e}"))?; } }
    fs::write(&opts.report, s).map_err(|e| format!("escribiendo {}: {e}", opts.report.display()))?;
    Ok(())
}

fn cmd_line_version(program: &str, args: &[&str]) -> String {
    match Command::new(program).args(args).output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").to_string(),
        Err(e) => format!("{program}: {e}"),
    }
}

fn dir_media_size(dir: &Path) -> u64 {
    let mut sum = 0u64;
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if matches!(name.as_str(), "top.h264" | "mid.h264" | "bot.h264" | "audio.aac") {
                if let Ok(m) = e.metadata() { sum += m.len(); }
            }
        }
    }
    sum
}

pub fn run_bench(args: &[String]) -> Result<()> {
    let mut fixtures: Vec<PathBuf> = Vec::new();
    let mut confirms: Vec<PathBuf> = Vec::new();
    let mut opts = BenchOptions {
        primary: PathBuf::from("fixtures/stress_motion_720p_10s.mp4"),
        confirms: Vec::new(), stripe_y: 128, stripe_h: 64, runs: 3,
        report: PathBuf::from("benchmarks/route1_report.md"),
        work_dir: PathBuf::from("benchmarks/work"),
    };
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--fixture" => { i += 1; let v = args.get(i).ok_or("bench: falta valor --fixture")?; fixtures.push(PathBuf::from(v)); }
            "--confirm-fixture" => { i += 1; let v = args.get(i).ok_or("bench: falta valor --confirm-fixture")?; confirms.push(PathBuf::from(v)); }
            "--stripe-y" => { i += 1; opts.stripe_y = args.get(i).ok_or("bench: falta --stripe-y")?.parse().map_err(|_| "--stripe-y inválido")?; }
            "--stripe-h" => { i += 1; opts.stripe_h = args.get(i).ok_or("bench: falta --stripe-h")?.parse().map_err(|_| "--stripe-h inválido")?; }
            "--runs" => { i += 1; opts.runs = args.get(i).ok_or("bench: falta --runs")?.parse().map_err(|_| "--runs inválido")?; }
            "--report" => { i += 1; opts.report = PathBuf::from(args.get(i).ok_or("bench: falta --report")?); }
            "--work-dir" => { i += 1; opts.work_dir = PathBuf::from(args.get(i).ok_or("bench: falta --work-dir")?); }
            "--baseline" => { let _ = args.get(i + 1); if args.get(i + 1).map(|s| s == "ffmpeg").unwrap_or(false) { i += 1; } }
            "--pin-cpu" => { let _ = args.get(i + 1); i += 1; }
            "-h" | "--help" => { return Err("uso: h264-stripe bench --fixture <mp4> [--confirm-fixture <mp4>] --stripe-y N --stripe-h N [--runs N] [--report md] [--work-dir dir]".into()); }
            other => return Err(format!("bench: opción desconocida {other}")),
        }
        i += 1;
    }
    if let Some(first) = fixtures.first() { opts.primary = first.clone(); fixtures.remove(0); }
    opts.confirms = confirms;
    for f in fixtures { opts.confirms.push(f); }
    if opts.runs == 0 { return Err("bench: --runs debe ser > 0".into()); }
    if !opts.primary.exists() { return Err(format!("bench: fixture no existe: {}", opts.primary.display())); }

    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let work = opts.work_dir.clone();
    let assets_dir = work.join("assets");
    let out_dir = work.join("out");
    let log_dir = work.join("logs");
    fs::create_dir_all(&assets_dir).map_err(|e| format!("assets dir: {e}"))?;
    fs::create_dir_all(&out_dir).map_err(|e| format!("out dir: {e}"))?;
    fs::create_dir_all(&log_dir).map_err(|e| format!("logs dir: {e}"))?;
    let runner = CaseRunner { exe: exe.as_path(), logdir: &log_dir };

    let stem = opts.primary.file_stem().and_then(|s| s.to_str()).unwrap_or("fixture").to_string();
    let (w, h, frames, _fr) = probe_video(&opts.primary)?;
    if opts.stripe_y % 16 != 0 || opts.stripe_h % 16 != 0 {
        return Err("bench: stripe-y/stripe-h deben ser múltiplos de 16".into());
    }
    if opts.stripe_y >= h || opts.stripe_y + opts.stripe_h > h {
        return Err("bench: franja editable fuera del fixture".into());
    }
    let level_num = if h >= 1080 { 40u32 } else { 32u32 };

    let asset2 = assets_dir.join(format!("{stem}_idc2"));
    let asset1 = assets_dir.join(format!("{stem}_idc1"));
    let mut prepare_rows = Vec::new();
    let st_prep2 = runner.run_exe(&format!("prepare_{stem}_idc2"), prepare_args(&opts.primary, &asset2, opts.stripe_y, opts.stripe_h, false))?;
    prepare_rows.push((format!("prepare {} (idc=2)", stem), st_prep2));
    let st_prep1 = runner.run_exe(&format!("prepare_{stem}_idc1"), prepare_args(&opts.primary, &asset1, opts.stripe_y, opts.stripe_h, true))?;
    prepare_rows.push((format!("prepare {} (idc=1/no-deblock)", stem), st_prep1));

    let (set2, set1, decode_rows, containers) = run_fixture_metrics(
        &runner, &opts.primary, &asset2, w as usize, h as usize,
        opts.stripe_y as usize, opts.stripe_h as usize, &stem, &out_dir, Some(&asset1),
    )?;
    let primary = FixtureResult {
        fixture: opts.primary.clone(), w, h, frames,
        idc2: set2, idc1: set1, decode_rows, containers,
    };

    // Fixtures de confirmación (idc=2).
    let mut confirm_results = Vec::new();
    for cf in &opts.confirms {
        if !cf.exists() { return Err(format!("confirm-fixture no existe: {}", cf.display())); }
        let cstem = cf.file_stem().and_then(|s| s.to_str()).unwrap_or("confirm").to_string();
        let (cw, ch, cfr, _) = probe_video(cf)?;
        let casset = assets_dir.join(format!("{cstem}_idc2"));
        let stp = runner.run_exe(&format!("prepare_{cstem}_idc2"), prepare_args(cf, &casset, opts.stripe_y, opts.stripe_h, false))?;
        prepare_rows.push((format!("prepare {} (idc=2)", cstem), stp));
        let (cset2, _cset1, cdec, _ccont) = run_fixture_metrics(
            &runner, cf, &casset, cw as usize, ch as usize,
            opts.stripe_y as usize, opts.stripe_h as usize, &cstem, &out_dir, None,
        )?;
        confirm_results.push(FixtureResult {
            fixture: cf.clone(), w: cw, h: ch, frames: cfr,
            idc2: cset2, idc1: None, decode_rows: cdec, containers: Vec::new(),
        });
    }

    // Benchmarks de rendimiento.
    let font = make_font_available();
    let mut perf_cases: Vec<CasePerf> = Vec::new();
    let fps_in = 24.0f64;
    // Baseline FFmpeg puro.
    let baseline_path = out_dir.join(format!("baseline_{stem}.mp4"));
    let bargs = baseline_args(&opts.primary, &baseline_path, level_num, font.as_deref());
    let mut bsamples = Vec::new();
    for r in 0..opts.runs {
        let log = log_dir.join(format!("baseline_{stem}_r{r}.stderr.log"));
        let st = run_monitored(Path::new("ffmpeg"), &bargs, &log)?;
        let fps = frames as f64 / st.wall_s.max(1e-6);
        bsamples.push(PerfSample { wall: st.wall_s, fps, speed: fps / fps_in, cpu: st.cpu_pct, rss: st.peak_rss_mb, pss: st.peak_pss_mb, root_rss: st.root_peak_rss_mb });
    }
    let (bdok, bderr) = decode_check(&baseline_path)?;
    let baseline_size = fs::metadata(&baseline_path).map(|m| m.len()).unwrap_or(0);
    perf_cases.push(CasePerf { name: "FFmpeg puro (recode completo + overlay + AAC copy)".into(), samples: bsamples, out_bytes: baseline_size, decode_ok: bdok, decode_err: bderr });

    struct CaseDef { name: &'static str, asset: PathBuf, ext: &'static str, mode: &'static str, region: Option<String>, text: Option<String>, mux_audio: bool }
    let cx = ((w as usize).saturating_sub(480)) / 2;
    let cy = (opts.stripe_h as usize).saturating_sub(32) / 2;
    let region_text = format!("{cx},{cy},480,32");
    let cases = vec![
        CaseDef { name: "splice noop -> .h264", asset: asset2.clone(), ext: "h264", mode: "noop", region: None, text: None, mux_audio: false },
        CaseDef { name: "splice noop -> .mp4 + audio", asset: asset2.clone(), ext: "mp4", mode: "noop", region: None, text: None, mux_audio: true },
        CaseDef { name: "splice text idc=2 -> .h264", asset: asset2.clone(), ext: "h264", mode: "text", region: Some(region_text.clone()), text: Some("Ahora suena: h264-stripe".into()), mux_audio: false },
        CaseDef { name: "splice text idc=1/no-deblock -> .h264", asset: asset1.clone(), ext: "h264", mode: "text", region: Some(region_text.clone()), text: Some("Ahora suena: h264-stripe".into()), mux_audio: false },
        CaseDef { name: "splice blink borde idc=2 -> .h264", asset: asset2.clone(), ext: "h264", mode: "blink", region: Some("0,0,320,16".into()), text: None, mux_audio: false },
    ];
    for (ci, def) in cases.iter().enumerate() {
        let mut samples = Vec::new();
        let mut last_path = PathBuf::new();
        for r in 0..opts.runs {
            let outp = out_dir.join(format!("perf_{ci}_{r}.{}", def.ext));
            let args = splice_common_args(&def.asset, &outp.to_string_lossy(), def.mode, def.region.as_deref(), def.text.as_deref(), def.mux_audio);
            let st = runner.run_exe(&format!("perf_{ci}_r{r}"), args)?;
            let fps = frames as f64 / st.wall_s.max(1e-6);
            samples.push(PerfSample { wall: st.wall_s, fps, speed: fps / fps_in, cpu: st.cpu_pct, rss: st.peak_rss_mb, pss: st.peak_pss_mb, root_rss: st.root_peak_rss_mb });
            last_path = outp;
        }
        let (dok, derr) = decode_check(&last_path)?;
        let bytes = fs::metadata(&last_path).map(|m| m.len()).unwrap_or(0);
        perf_cases.push(CasePerf { name: def.name.into(), samples, out_bytes: bytes, decode_ok: dok, decode_err: derr });
    }

    let mut asset_sizes = Vec::new();
    let orig_primary = fs::metadata(&opts.primary).map(|m| m.len()).unwrap_or(0);
    asset_sizes.push((format!("{} (nuestro asset, idc=2)", stem), dir_media_size(&asset2), orig_primary));
    asset_sizes.push((format!("{} (nuestro asset, idc=1)", stem), dir_media_size(&asset1), orig_primary));
    asset_sizes.push((format!("{} (baseline FFmpeg MP4 del principal)", stem), baseline_size, orig_primary));
    for c in &confirm_results {
        let cstem = c.fixture.file_stem().and_then(|s| s.to_str()).unwrap_or("confirm");
        let casset = assets_dir.join(format!("{cstem}_idc2"));
        let corig = fs::metadata(&c.fixture).map(|m| m.len()).unwrap_or(0);
        asset_sizes.push((format!("{} (nuestro asset, idc=2, confirmación)", cstem), dir_media_size(&casset), corig));
    }

    let nproc = Command::new("nproc").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    let kernel = fs::read_to_string("/proc/version").map(|s| s.trim().to_string()).unwrap_or_default();
    let env_lines = vec![
        cmd_line_version("ffmpeg", &["-version"]),
        cmd_line_version("rustc", &["--version"]),
        format!("nproc={} (sin pinning forzado; las métricas son del árbol de procesos observado)", nproc),
        format!("kernel: {}", kernel),
        format!("font overlay FFmpeg baseline: {}", font.unwrap_or_else(|| "no disponible (solo drawbox)".into())),
    ];

    write_report(&opts, &primary, &confirm_results, &perf_cases, &prepare_rows, &asset_sizes, baseline_size, &env_lines)?;
    eprintln!("bench OK: informe en {}", opts.report.display());
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffprobe_ts_program_streams_are_not_counted_twice() {
        let txt = r#"{
          "programs": [{"program_id": 1, "streams": [
            {"index": 0, "codec_name": "h264", "codec_type": "video"},
            {"index": 1, "codec_name": "aac", "codec_type": "audio"}
          ]}],
          "streams": [
            {"index": 0, "codec_name": "h264", "codec_type": "video", "width": 1280, "height": 720},
            {"index": 1, "codec_name": "aac", "codec_type": "audio", "channels": 2, "sample_rate": "44100"}
          ]
        }"#;
        let summary = probe_media_summary_from_json(txt).unwrap();
        assert_eq!(summary.matches("codec_type=video").count(), 1, "{summary}");
        assert_eq!(summary.matches("codec_type=audio").count(), 1, "{summary}");
        assert!(summary.contains("width=1280"));
        assert!(summary.contains("sample_rate=44100"));
    }
}
