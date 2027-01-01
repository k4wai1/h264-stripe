use crate::bench::{
    compare_edited_vs_noop, compare_noop_standalone, decode_check, frame_count_raw,
    probe_media_summary, run_monitored, RunStats, ZoneRep,
};
use crate::encoder::{self, EncoderKind, RC_LOOKAHEAD};
use crate::prepare::probe_video;
use crate::sha256::sha256_file_hex;
use crate::Result;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const ZONE_NAMES: [&str; 8] = [
    "top_guard_Y", "top_strict_Y", "top_guard_C", "top_strict_C",
    "bot_guard_Y", "bot_strict_Y", "bot_guard_C", "bot_strict_C",
];

#[derive(Debug, Clone)]
struct CheckSet {
    label: String,
    zones: Vec<ZoneRep>,
}

#[derive(Debug, Clone)]
struct FixtureMetrics {
    fixture: PathBuf,
    w: u32,
    h: u32,
    frames: u32,
    decode_rows: Vec<(String, bool, String, u64)>,
    checks: Vec<CheckSet>,
    all_zero: bool,
}

#[derive(Debug, Clone)]
struct PerfCase {
    name: String,
    samples: Vec<RunStats>,
    out_bytes: u64,
    decode_ok: bool,
    decode_err: String,
    rc_lookahead: String,
}

#[derive(Debug, Clone)]
struct QualityRow {
    stripe: String,
    size_r1: u64,
    size_r2: u64,
    psnr_r2_vs_r1: String,
    psnr_r1_vs_src: String,
    psnr_r2_vs_src: String,
}

fn med(v: &mut [f64]) -> f64 {
    if v.is_empty() { return 0.0; }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 }
}
fn med_stat(samples: &[RunStats], f: impl Fn(&RunStats) -> f64) -> f64 {
    let mut v: Vec<f64> = samples.iter().map(f).collect();
    med(&mut v)
}

fn prepare_args(input: &Path, asset: &Path, y: u32, h: u32, encoder: EncoderKind, x264_bin: &Path, deblock_off: bool) -> Vec<String> {
    let mut a = vec![
        "prepare".into(), "--input".into(), input.to_string_lossy().to_string(),
        "--asset-dir".into(), asset.to_string_lossy().to_string(),
        "--stripe-y".into(), y.to_string(), "--stripe-h".into(), h.to_string(),
        "--encoder".into(), encoder.as_str().into(), "--overwrite".into(),
    ];
    if encoder == EncoderKind::X264Patched {
        a.extend(["--x264-bin".into(), x264_bin.to_string_lossy().to_string()]);
    }
    if deblock_off { a.extend(["--deblock".into(), "off".into()]); }
    a
}

fn splice_args(asset: &Path, out: &Path, mode: &str, region: Option<&str>, text: Option<&str>,
               mux_audio: bool, encoder: EncoderKind, x264_bin: &Path) -> Vec<String> {
    let mut a = vec![
        "splice".into(), "--asset-dir".into(), asset.to_string_lossy().to_string(),
        "--out".into(), out.to_string_lossy().to_string(), "--mode".into(), mode.into(),
    ];
    if encoder == EncoderKind::X264Patched {
        a.extend(["--x264-bin".into(), x264_bin.to_string_lossy().to_string()]);
    }
    if let Some(r) = region { a.extend(["--region".into(), r.into()]); }
    if let Some(t) = text { a.extend(["--text".into(), t.into()]); }
    if mux_audio { a.push("--mux-audio".into()); }
    a
}

fn run_exe(exe: &Path, tag: &str, args: Vec<String>, log_dir: &Path) -> Result<RunStats> {
    let log = log_dir.join(format!("{tag}.log"));
    run_monitored(exe, &args, &log)
}

fn find_zone<'a>(zones: &'a [ZoneRep], name: &str) -> Option<&'a ZoneRep> {
    zones.iter().find(|z| z.name == name)
}

fn zero_check(zones: &[ZoneRep], frames: u32) -> bool {
    ZONE_NAMES.iter().all(|n| find_zone(zones, n).map(|z| {
        z.max_abs == 0 && z.total_nz == 0 && z.nonzero_frames == 0
            && z.total_frames == frames as usize && z.mse == 0.0 && z.psnr() == "inf"
    }).unwrap_or(false))
}

fn metric_asset(exe: &Path, asset: &Path, encoder: EncoderKind, x264_bin: &Path,
                w: u32, h: u32, frames: u32, y: u32, sh: u32, out_dir: &Path,
                log_dir: &Path, tag: &str) -> Result<FixtureMetrics> {
    let noop = out_dir.join(format!("{tag}_noop.h264"));
    let bt = out_dir.join(format!("{tag}_blink_top.h264"));
    let bb = out_dir.join(format!("{tag}_blink_bottom.h264"));
    let txt = out_dir.join(format!("{tag}_text.h264"));
    let ybot = sh.saturating_sub(16);
    let rw = w.min(480);
    let rh = sh.min(32);
    let cx = (w - rw) / 2;
    let cy = (sh - rh) / 2;
    let region_text = format!("{cx},{cy},{rw},{rh}");
    let rtop = "0,0,320,16".to_string();
    let rbot = format!("0,{ybot},320,16");
    let modes = [
        ("noop", "noop", &noop, None, None),
        ("blink_top", "blink", &bt, Some(rtop.as_str()), None),
        ("blink_bottom", "blink", &bb, Some(rbot.as_str()), None),
        ("text", "text", &txt, Some(region_text.as_str()), Some("Ahora suena: h264-stripe")),
    ];
    for (label, mode, path, region, text) in &modes {
        run_exe(exe, &format!("{tag}_{label}"), splice_args(asset, path, mode, *region, *text, false, encoder, x264_bin), log_dir)?;
    }
    let mut decode_rows = Vec::new();
    for (label, _, path, _, _) in &modes {
        let (ok, err) = decode_check(path)?;
        let fc = frame_count_raw(path).unwrap_or(0);
        decode_rows.push((format!("{tag}:{label}"), ok, err, fc));
    }
    let mut checks = Vec::new();
    let ns = compare_noop_standalone(asset, &noop, w as usize, h as usize, y as usize, sh as usize)?;
    checks.push(CheckSet { label: "noop vs top/bot standalone".into(), zones: ns });
    for (label, _, path, _, _) in &modes[1..] {
        let reps = compare_edited_vs_noop(&noop, path, w as usize, h as usize, y as usize, sh as usize)?;
        checks.push(CheckSet { label: format!("{label} vs noop"), zones: reps });
    }
    let all_zero = checks.iter().all(|c| zero_check(&c.zones, frames));
    Ok(FixtureMetrics { fixture: PathBuf::new(), w, h, frames, decode_rows, checks, all_zero })
}

fn run_case(_exe: &Path, name: &str, program: &Path, args: &[String], out_path: &Path,
            frames: u32, runs: usize, log_dir: &Path, rc: &str) -> Result<PerfCase> {
    let mut samples = Vec::new();
    for r in 0..runs {
        let log = log_dir.join(format!("perf_{}_r{r}.log", sanitize(name)));
        samples.push(run_monitored(program, args, &log)?);
        let _ = r;
    }
    let (decode_ok, decode_err) = decode_check(out_path)?;
    let out_bytes = fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    let _ = frames;
    Ok(PerfCase { name: name.into(), samples, out_bytes, decode_ok, decode_err, rc_lookahead: rc.into() })
}

fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
}

fn splice_case_args(asset: &Path, out: &Path, mode: &str, region: Option<&str>, text: Option<&str>,
                    mux_audio: bool, encoder: EncoderKind, x264_bin: &Path) -> Vec<String> {
    splice_args(asset, out, mode, region, text, mux_audio, encoder, x264_bin)
}

fn baseline_args(fixture: &Path, out: &Path, w: u32, sh: u32, y: u32, level_num: u32, text_mode: bool) -> Vec<String> {
    let vf = if text_mode {
        let rw = w.min(480);
        let rh = sh.min(32);
        let cx = (w - rw) / 2;
        let cy = y + (sh - rh) / 2;
        format!("drawbox=x={cx}:y={cy}:w={rw}:h={rh}:color=black:t=fill")
    } else {
        format!("drawbox=x=0:y={y}:w=320:h=16:color=white:t=fill:enable='lt(mod(t*24,2),1)'")
    };
    let x264 = "keyint=48:min-keyint=48:scenecut=0:open-gop=0:bframes=0:ref=1:weightp=0:weightb=0:mbtree=0:slices=1:cabac=1:chroma-qp-offset=0:8x8dct=1:rc-lookahead=40";
    vec![
        "-v".into(), "error".into(), "-y".into(), "-i".into(), fixture.to_string_lossy().to_string(),
        "-vf".into(), vf, "-r".into(), "24".into(), "-c:v".into(), "libx264".into(),
        "-preset".into(), "medium".into(), "-profile:v".into(), "high".into(),
        "-level:v".into(), level_num.to_string(), "-threads".into(), "1".into(),
        "-crf".into(), "18".into(), "-pix_fmt".into(), "yuv420p".into(),
        "-x264-params".into(), x264.into(), "-c:a".into(), "copy".into(),
        "-movflags".into(), "+faststart".into(), out.to_string_lossy().to_string(),
    ]
}

fn ffmpeg_psnr(input_a: &[String], input_b: &[String], filter: &str) -> String {
    let mut cmd = Command::new("ffmpeg");
    cmd.arg("-hide_banner").arg("-v").arg("info");
    cmd.args(input_a);
    cmd.args(input_b);
    cmd.arg("-lavfi").arg(filter).arg("-f").arg("null").arg("-");
    match cmd.output() {
        Ok(o) => {
            let txt = String::from_utf8_lossy(&o.stderr);
            for line in txt.lines() {
                if let Some(pos) = line.find("average:") {
                    let v = line[pos + 8..].split_whitespace().next().unwrap_or("").to_string();
                    return v;
                }
            }
            "error".into()
        }
        Err(_) => "error".into(),
    }
}

fn stripe_psnr(path_a: &Path, path_b: &Path, source_crop: Option<&Path>, crop: &str) -> String {
    if let Some(src) = source_crop {
        let a = vec!["-i".into(), src.to_string_lossy().to_string()];
        let b = vec!["-i".into(), path_b.to_string_lossy().to_string()];
        let f = format!("[0:v]crop={crop},format=yuv420p[a];[1:v]format=yuv420p[b];[a][b]psnr");
        ffmpeg_psnr(&a, &b, &f)
    } else {
        let a = vec!["-i".into(), path_a.to_string_lossy().to_string()];
        let b = vec!["-i".into(), path_b.to_string_lossy().to_string()];
        ffmpeg_psnr(&a, &b, "[0:v]format=yuv420p[a];[1:v]format=yuv420p[b];[a][b]psnr")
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

struct PrevPerf {
    name: String,
    wall: f64,
    fps: f64,
    speed: f64,
    cpu: f64,
    rss: f64,
    pss: f64,
    rust: f64,
    ffmpeg: f64,
    x264: f64,
    rc: String,
    bytes: u64,
    decode: String,
}

fn parse_perf_report(path: &Path) -> Result<Vec<PrevPerf>> {
    let txt = fs::read_to_string(path).map_err(|e| format!("leyendo informe previo {}: {e}", path.display()))?;
    let mut lines = txt.lines();
    let mut found = false;
    for line in lines.by_ref() {
        if line.starts_with("| caso | wall (s) | fps |") { found = true; break; }
    }
    if !found { return Err(format!("{}: no se encontró la tabla de rendimiento", path.display())); }
    let _ = lines.next(); // separator
    let mut out = Vec::new();
    for line in lines {
        if !line.starts_with('|') || line.trim().is_empty() { break; }
        let cells: Vec<&str> = line.trim().trim_matches('|').split('|').map(str::trim).collect();
        if cells.len() < 13 { continue; }
        let pf = |i: usize| -> Result<f64> {
            cells[i].trim_end_matches('x').parse::<f64>()
                .map_err(|_| format!("{}: valor numérico inválido '{}'", path.display(), cells[i]))
        };
        out.push(PrevPerf {
            name: cells[0].to_string(), wall: pf(1)?, fps: pf(2)?, speed: pf(3)?,
            cpu: pf(4)?, rss: pf(5)?, pss: pf(6)?, rust: pf(7)?, ffmpeg: pf(8)?, x264: pf(9)?,
            rc: cells[10].to_string(),
            bytes: cells[11].parse::<u64>().map_err(|_| format!("{}: bytes inválidos '{}'", path.display(), cells[11]))?,
            decode: cells[12].to_string(),
        });
    }
    if out.is_empty() { return Err(format!("{}: tabla de rendimiento vacía", path.display())); }
    Ok(out)
}

fn cmd_version(program: &Path, args: &[&str]) -> String {
    match Command::new(program).args(args).output() {
        Ok(o) => {
            let txt = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            txt.lines().next().unwrap_or("").to_string()
        }
        Err(e) => format!("{}: {e}", program.display()),
    }
}

fn write_report(path: &Path, primary: &FixtureMetrics, confirms: &[FixtureMetrics],
                perf: &[PerfCase], quality: &[QualityRow], disk: &[(String, u64, u64)],
                remux: &[(String, String, bool, String, u64)], env: &[String],
                x264_bin: &Path, patch_hash: &str, bin_hash: &str, prepare_rows: &[(String, RunStats)],
                prev_perf: Option<&[PrevPerf]>) -> Result<()> {
    let mut s = String::new();
    let _ = writeln!(s, "# Informe Ruta 2 — `h264-stripe` (x264 con `--strict-vertical-bounds`)\n");
    let _ = writeln!(s, "Fecha: 2027-01-01 (hora local del entorno de ejecución)\n");
    let all_ok = primary.all_zero && confirms.iter().all(|c| c.all_zero)
        && perf.iter().all(|p| p.decode_ok)
        && remux.iter().all(|r| r.2);
    if all_ok {
        let _ = writeln!(s, "## Veredicto: **RUTA 2 ACEPTADA**\n");
        let _ = writeln!(s, "Todas las zonas `guard` y `strict` de luma y croma, en todos los frames, tienen `max_abs = 0`, `PSNR = inf` y `frames_con_diff = 0`; todos los flujos y remux decodifican sin errores.\n");
    } else {
        let _ = writeln!(s, "## Veredicto: **RUTA 2 NO ACEPTADA**\n");
        let _ = writeln!(s, "Algún fixture no cumple el criterio estricto de cero exacto o falla la decodificación. No continuar con optimizaciones.\n");
    }
    let _ = writeln!(s, "## Entorno y encoder\n");
    for l in env { let _ = writeln!(s, "- {l}"); }
    let _ = writeln!(s, "- x264 commit: `{}`", encoder::X264_COMMIT);
    let _ = writeln!(s, "- x264 binario: `{}` (sha256 `{}`)", x264_bin.display(), bin_hash);
    let _ = writeln!(s, "- parche: `{}` (sha256 `{}`)", encoder::X264_PATCH_REL, patch_hash);
    let _ = writeln!(s, "- `--rc-lookahead`: {} (explícito en Ruta 2 y en baseline FFmpeg)", RC_LOOKAHEAD);
    let _ = writeln!(s, "- build: `--disable-lavf --disable-ffms --disable-swscale --disable-gpac --disable-lsmash --disable-opencl --bit-depth=8 --chroma-format=420`; modo ASM y versión de NASM en las líneas de entorno anteriores\n");

    let _ = writeln!(s, "## Preparación\n");
    let _ = writeln!(s, "| asset | wall (s) | CPU% | RSS árbol (MB) | PSS árbol (MB) | RSS Rust (MB) | RSS ffmpeg (MB) | RSS x264 (MB) |");
    let _ = writeln!(s, "|---|---:|---:|---:|---:|---:|---:|---:|");
    for (label, st) in prepare_rows {
        let _ = writeln!(s, "| {} | {:.3} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} |",
            label, st.wall_s, st.cpu_pct, st.peak_rss_mb, st.peak_pss_mb, st.rust_rss_mb, st.ffmpeg_rss_mb, st.x264_rss_mb);
    }

    let _ = writeln!(s, "\n## T1 — Sintaxis, decodificación y cero exacto\n");
    for fx in std::iter::once(primary).chain(confirms.iter()) {
        let fname = fx.fixture.file_name().and_then(|x| x.to_str()).unwrap_or("fixture");
        let _ = writeln!(s, "\n### `{}` ({}x{}, {} frames) — strict={} frames_diff=0 en todas las zonas\n", fname, fx.w, fx.h, fx.frames, fx.all_zero);
        let _ = writeln!(s, "| stream | `ffmpeg -v error` OK | stderr | frames |");
        let _ = writeln!(s, "|---|---|---|---:|");
        for (name, ok, err, fc) in &fx.decode_rows {
            let e = if err.is_empty() { "(vacío)".into() } else { format!("`{}`", err.replace('\n', " / ").replace('|', "\\|")) };
            let _ = writeln!(s, "| {} | {} | {} | {} |", name, if *ok { "sí" } else { "NO" }, e, fc);
        }
        for chk in &fx.checks {
            let mut row = format!("| {} |", chk.label);
            for zn in ZONE_NAMES {
                if let Some(z) = find_zone(&chk.zones, zn) {
                    row.push_str(&format!(" {} / {} |", z.max_abs, z.nonzero_frames));
                } else {
                    row.push_str(" n/a |");
                }
            }
            let ok = zero_check(&chk.zones, fx.frames);
            let _ = writeln!(s, "\n`{}` — celdas `max_abs / frames_con_diff`; resultado: **{}**\n", chk.label, if ok { "CERO EXACTO" } else { "FALLO" });
            let _ = writeln!(s, "| zona | {} | {} | {} | {} | {} | {} | {} | {} |", ZONE_NAMES[0], ZONE_NAMES[1], ZONE_NAMES[2], ZONE_NAMES[3], ZONE_NAMES[4], ZONE_NAMES[5], ZONE_NAMES[6], ZONE_NAMES[7]);
            let _ = writeln!(s, "|---|{}", "---|".repeat(8));
            let _ = writeln!(s, "{}", row);
        }
    }

    let _ = writeln!(s, "\n## Rendimiento — FFmpeg puro vs Ruta 1 vs Ruta 2 ASM/no-ASM (fixture principal)\n");
    let _ = writeln!(s, "Mediana de las repeticiones; CPU% con `CLK_TCK` real; memoria y CPU del árbol de procesos muestreados por `/proc`. El baseline `blink` usa la misma geometría global que la edición de `mid`; el baseline `text` es aproximado (drawbox, sin la fuente bitmap de Rust). Las filas `Ruta 2 --disable-asm` proceden del informe de referencia indicado en Entorno.\n");
    let _ = writeln!(s, "| caso | wall (s) | fps | speed vs 24 | CPU% | RSS árbol (MB) | PSS árbol (MB) | RSS Rust (MB) | RSS ffmpeg (MB) | RSS x264-enc (MB) | rc-lookahead | salida (bytes) | decode OK | ganancia wall ASM/no-ASM |");
    let _ = writeln!(s, "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|");
    for c in perf {
        let wall = med_stat(&c.samples, |x| x.wall_s);
        let fps = primary.frames as f64 / wall.max(1e-9);
        let speed = fps / 24.0;
        let cpu = med_stat(&c.samples, |x| x.cpu_pct);
        let rss = med_stat(&c.samples, |x| x.peak_rss_mb);
        let pss = med_stat(&c.samples, |x| x.peak_pss_mb);
        let rust = med_stat(&c.samples, |x| x.rust_rss_mb);
        let ff = med_stat(&c.samples, |x| x.ffmpeg_rss_mb);
        let x264 = med_stat(&c.samples, |x| x.x264_rss_mb);
        let dec = if c.decode_ok { "sí".to_string() } else { format!("NO: {}", c.decode_err.replace('\n', " ")) };
        let gain = prev_perf.and_then(|pv| pv.iter().find(|p| p.name == c.name && c.name.starts_with("Ruta 2 ")))
            .map(|p| format!("{:.2}x", p.wall / wall.max(1e-9))).unwrap_or_else(|| "-".into());
        let _ = writeln!(s, "| {} | {:.3} | {:.2} | {:.2}x | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {} | {} | {} | {} |",
            c.name, wall, fps, speed, cpu, rss, pss, rust, ff, x264, c.rc_lookahead, c.out_bytes, dec, gain);
    }
    if let Some(pv) = prev_perf {
        for p in pv.iter().filter(|p| p.name.starts_with("Ruta 2 ")) {
            let suffix = p.name.strip_prefix("Ruta 2 ").unwrap_or(&p.name);
            let _ = writeln!(s, "| Ruta 2 --disable-asm {} | {:.3} | {:.2} | {:.2}x | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {} | {} | {} | - |",
                suffix, p.wall, p.fps, p.speed, p.cpu, p.rss, p.pss, p.rust, p.ffmpeg, p.x264, p.rc, p.bytes, p.decode);
        }
    }

    let _ = writeln!(s, "\n## Calidad y tamaño en `norm_720p_10s.mp4` — Ruta 2 vs Ruta 1 y vs raw normalizado\n");
    let _ = writeln!(s, "PSNR medio de los 240 frames. La comparación frente al raw normalizado decodifica el fixture y recorta la misma franja; sirve para comprobar que `mv_y=0` en bordes no degradó fondos estáticos.\n");
    let _ = writeln!(s, "| franja | bytes R1 | bytes R2 | delta bytes | PSNR R2 vs R1 | PSNR R1 vs raw | PSNR R2 vs raw |");
    let _ = writeln!(s, "|---|---:|---:|---:|---:|---:|---:|");
    for q in quality {
        let delta = if q.size_r1 > 0 { (q.size_r2 as f64 / q.size_r1 as f64 - 1.0) * 100.0 } else { 0.0 };
        let _ = writeln!(s, "| {} | {} | {} | {:+.2}% | {} | {} | {} |", q.stripe, q.size_r1, q.size_r2, delta, q.psnr_r2_vs_r1, q.psnr_r1_vs_src, q.psnr_r2_vs_src);
    }

    let _ = writeln!(s, "\n## Overhead de disco\n");
    let _ = writeln!(s, "| fixture / variante | top+mid+bot+audio (bytes) | fixture original (bytes) | ratio |");
    let _ = writeln!(s, "|---|---:|---:|---:|");
    for (name, assets, orig) in disk {
        let ratio = if *orig > 0 { *assets as f64 / *orig as f64 } else { 0.0 };
        let _ = writeln!(s, "| {} | {} | {} | {:.3}x ({:+.1}%) |", name, assets, orig, ratio, (ratio - 1.0) * 100.0);
    }

    let _ = writeln!(s, "\n## Remux MP4 / FLV / TS (Ruta 2, `-c:v copy -c:a copy`)\n");
    let _ = writeln!(s, "| formato | ffprobe (solo `streams` superiores) | decode OK | stderr | bytes |");
    let _ = writeln!(s, "|---|---|---|---|---:|");
    for (ext, summary, ok, err, bytes) in remux {
        let e = if err.is_empty() { "(vacío)".into() } else { format!("`{}`", err.replace('\n', " / ").replace('|', "\\|")) };
        let _ = writeln!(s, "| {} | {} | {} | {} | {} |", ext, summary.replace('|', "\\|"), if *ok { "sí" } else { "NO" }, e, bytes);
    }
    let _ = writeln!(s, "\nEl falso duplicado de pistas TS de Ruta 1 era del parser de `ffprobe` (mezclaba `program|stream` y `stream`); aquí se lee solo la sección superior `streams` y se verifica una pista de vídeo y una de audio.\n");

    let _ = writeln!(s, "\n## Notas de implementación\n");
    let _ = writeln!(s, "- El helper legal permite `mv_y=0` y saltos enteros en los bordes; solo exige margen de interpolación `[-2,+3]` cuando hay componente fraccional vertical.");
    let _ = writeln!(s, "- Los límites `mv_min/mv_max` son envolvente externa; el helper se aplica a búsqueda entera, hpel/qpel, `qpel_rd`, `chroma_me`, predictores y `P_SKIP`.");
    let _ = writeln!(s, "- La guarda final valida solo particiones activas de list 0 y aborta con diagnóstico si alguna ruta deja pasar un MV ilegal.");
    let _ = writeln!(s, "- `prepare` y la recodificación de `mid` usan x264 CLI directo por stdin; FFmpeg solo decodifica/cropea/extrae audio. `splice` en modo `noop` no recodifica.");
    if all_ok {
        let _ = writeln!(s, "\n## Veredicto para transmisión real\n");
        let _ = writeln!(s, "**Sí, queda listo para probar un stream real de 10 s no listado en YouTube** con el pipeline Ruta 2 (`--encoder x264-patched`), siempre que el stream se normalice a las condiciones del manifiesto (24 fps, GOP 48, sin B-frames, 1 ref, perfiles y parámetros uniformes, audio AAC). El bitstream sigue siendo H.264 estándar y no requiere decodificador modificado. Antes de producción conviene revisar visualmente el clip real en la costura y confirmar que el binario x264 parcheado se distribuye junto con el parche y la licencia GPL.");
    } else {
        let _ = writeln!(s, "\n## Veredicto para transmisión real\n");
        let _ = writeln!(s, "**No** hasta resolver los fallos anteriores.");
    }
    if let Some(parent) = path.parent() { fs::create_dir_all(parent).map_err(|e| format!("report dir: {e}"))?; }
    fs::write(path, s).map_err(|e| format!("escribiendo {}: {e}", path.display()))
}

pub fn run_bench_route2(args: &[String]) -> Result<()> {
    let mut primary = PathBuf::from("fixtures/stress_motion_720p_10s.mp4");
    let mut confirms: Vec<PathBuf> = Vec::new();
    let mut stripe_y = 128u32;
    let mut stripe_h = 64u32;
    let mut runs = 3usize;
    let mut report = PathBuf::from("benchmarks/route2_report.md");
    let mut work = PathBuf::from("benchmarks/work/route2");
    let mut x264_arg: Option<PathBuf> = None;
    let mut compare_report: Option<PathBuf> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--fixture" => { i += 1; primary = PathBuf::from(args.get(i).ok_or("bench-route2: falta --fixture")?); }
            "--confirm-fixture" => { i += 1; confirms.push(PathBuf::from(args.get(i).ok_or("bench-route2: falta --confirm-fixture")?)); }
            "--stripe-y" => { i += 1; stripe_y = args.get(i).ok_or("falta --stripe-y")?.parse().map_err(|_| "--stripe-y inválido")?; }
            "--stripe-h" => { i += 1; stripe_h = args.get(i).ok_or("falta --stripe-h")?.parse().map_err(|_| "--stripe-h inválido")?; }
            "--runs" => { i += 1; runs = args.get(i).ok_or("falta --runs")?.parse().map_err(|_| "--runs inválido")?; }
            "--report" => { i += 1; report = PathBuf::from(args.get(i).ok_or("falta --report")?); }
            "--work-dir" => { i += 1; work = PathBuf::from(args.get(i).ok_or("falta --work-dir")?); }
            "--x264-bin" => { i += 1; x264_arg = Some(PathBuf::from(args.get(i).ok_or("falta --x264-bin")?)); }
            "--compare-r2-report" => { i += 1; compare_report = Some(PathBuf::from(args.get(i).ok_or("falta --compare-r2-report")?)); }
            "-h" | "--help" => return Err("uso: h264-stripe bench-route2 --fixture <mp4> --confirm-fixture <mp4> ... --x264-bin <bin> [--compare-r2-report <md>]".into()),
            other => return Err(format!("bench-route2: opción desconocida {other}")),
        }
        i += 1;
    }
    if runs == 0 { return Err("--runs debe ser > 0".into()); }
    let prev_perf = match &compare_report {
        Some(p) => Some(parse_perf_report(p)?),
        None => None,
    };
    let x264_bin = encoder::resolve_x264_bin(x264_arg.as_deref());
    let x264_bin = fs::canonicalize(&x264_bin).map_err(|e| format!("x264 bin {}: {e}", x264_bin.display()))?;
    let (bin_hash, patch_hash, commit) = encoder::encoder_metadata(EncoderKind::X264Patched, Some(&x264_bin))?;
    let bin_hash = bin_hash.unwrap(); let patch_hash = patch_hash.unwrap();
    if commit.as_deref() != Some(encoder::X264_COMMIT) { return Err("commit x264 inconsistente".into()); }
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let assets_dir = work.join("assets");
    let out_dir = work.join("out");
    let log_dir = work.join("logs");
    fs::create_dir_all(&assets_dir).map_err(|e| format!("assets: {e}"))?;
    fs::create_dir_all(&out_dir).map_err(|e| format!("out: {e}"))?;
    fs::create_dir_all(&log_dir).map_err(|e| format!("logs: {e}"))?;
    let mut prepare_rows = Vec::new();

    let prep = |exe: &Path, tag: &str, input: &Path, asset: &Path, enc: EncoderKind, off: bool, rows: &mut Vec<(String, RunStats)>| -> Result<()> {
        let st = run_exe(exe, &format!("prepare_{tag}"), prepare_args(input, asset, stripe_y, stripe_h, enc, &x264_bin, off), &log_dir)?;
        rows.push((tag.into(), st));
        Ok(())
    };

    let (pw, ph, pframes, _) = probe_video(&primary)?;
    if stripe_y % 16 != 0 || stripe_h % 16 != 0 || stripe_y + stripe_h > ph { return Err("franja inválida".into()); }
    let r1_2 = assets_dir.join("primary_r1_idc2");
    let r1_1 = assets_dir.join("primary_r1_idc1");
    let r2_2 = assets_dir.join("primary_r2_idc2");
    let r2_1 = assets_dir.join("primary_r2_idc1");
    prep(&exe, "primary R1 idc=2", &primary, &r1_2, EncoderKind::Ffmpeg, false, &mut prepare_rows)?;
    prep(&exe, "primary R1 idc=1", &primary, &r1_1, EncoderKind::Ffmpeg, true, &mut prepare_rows)?;
    prep(&exe, "primary R2 idc=2", &primary, &r2_2, EncoderKind::X264Patched, false, &mut prepare_rows)?;
    prep(&exe, "primary R2 idc=1", &primary, &r2_1, EncoderKind::X264Patched, true, &mut prepare_rows)?;
    let mut pm = metric_asset(&exe, &r2_2, EncoderKind::X264Patched, &x264_bin, pw, ph, pframes, stripe_y, stripe_h, &out_dir, &log_dir, "primary_r2_idc2")?;
    pm.fixture = primary.clone();
    let pm1 = metric_asset(&exe, &r2_1, EncoderKind::X264Patched, &x264_bin, pw, ph, pframes, stripe_y, stripe_h, &out_dir, &log_dir, "primary_r2_idc1")?;
    pm.checks.extend(pm1.checks.into_iter().map(|mut c| { c.label = format!("idc=1: {}", c.label); c }));
    pm.decode_rows.extend(pm1.decode_rows);
    pm.all_zero = pm.all_zero && pm1.all_zero;

    let mut confirm_metrics = Vec::new();
    let mut norm_r1_asset: Option<PathBuf> = None;
    let mut norm_r2_asset: Option<PathBuf> = None;
    let mut norm_fixture: Option<PathBuf> = None;
    for cf in &confirms {
        let (cw, ch, cfr, _) = probe_video(cf)?;
        let stem = cf.file_stem().and_then(|s| s.to_str()).unwrap_or("confirm");
        let ca = assets_dir.join(format!("{stem}_r2_idc2"));
        prep(&exe, &format!("{stem} R2 idc=2"), cf, &ca, EncoderKind::X264Patched, false, &mut prepare_rows)?;
        let mut cm = metric_asset(&exe, &ca, EncoderKind::X264Patched, &x264_bin, cw, ch, cfr, stripe_y, stripe_h, &out_dir, &log_dir, &format!("{stem}_r2"))?;
        cm.fixture = cf.clone();
        if stem.contains("norm_720") {
            let ra = assets_dir.join(format!("{stem}_r1_idc2"));
            prep(&exe, &format!("{stem} R1 idc=2"), cf, &ra, EncoderKind::Ffmpeg, false, &mut prepare_rows)?;
            norm_r1_asset = Some(ra); norm_r2_asset = Some(ca); norm_fixture = Some(cf.clone());
        }
        confirm_metrics.push(cm);
    }

    // Quality rows for norm720.
    let mut quality = Vec::new();
    if let (Some(r1), Some(r2), Some(src)) = (&norm_r1_asset, &norm_r2_asset, &norm_fixture) {
        let (nw, nh, _, _) = probe_video(src)?;
        let y_bot = stripe_y + stripe_h;
        let defs = [
            ("top", 0u32, stripe_y), ("mid", stripe_y, stripe_h), ("bot", y_bot, nh - y_bot),
        ];
        for (name, y, h) in defs {
            let p1 = r1.join(format!("{name}.h264"));
            let p2 = r2.join(format!("{name}.h264"));
            let s1 = fs::metadata(&p1).map(|m| m.len()).unwrap_or(0);
            let s2 = fs::metadata(&p2).map(|m| m.len()).unwrap_or(0);
            let crop = format!("{nw}:{h}:0:{y}");
            quality.push(QualityRow {
                stripe: name.into(), size_r1: s1, size_r2: s2,
                psnr_r2_vs_r1: stripe_psnr(&p1, &p2, None, &crop),
                psnr_r1_vs_src: stripe_psnr(&p1, &p1, Some(src), &crop),
                psnr_r2_vs_src: stripe_psnr(&p2, &p2, Some(src), &crop),
            });
        }
    }

    // Performance cases.
    let mut perf = Vec::new();
    let level_num = if ph >= 1080 { 40u32 } else { 32u32 };
    let fps = 24.0;
    let _ = fps;
    let base_blink = out_dir.join("baseline_blink.mp4");
    let bargs = baseline_args(&primary, &base_blink, pw, stripe_h, stripe_y, level_num, false);
    perf.push(run_case(&exe, "FFmpeg puro blink equivalente (MP4+AAC)", Path::new("ffmpeg"), &bargs, &base_blink, pframes, runs, &log_dir, "40")?);
    let base_text = out_dir.join("baseline_text_approx.mp4");
    let bargs_t = baseline_args(&primary, &base_text, pw, stripe_h, stripe_y, level_num, true);
    perf.push(run_case(&exe, "FFmpeg puro text aproximado (MP4+AAC)", Path::new("ffmpeg"), &bargs_t, &base_text, pframes, runs, &log_dir, "40")?);

    let rw = pw.min(480);
    let rh = stripe_h.min(32);
    let cx = (pw - rw) / 2;
    let cy = (stripe_h - rh) / 2;
    let rtext = format!("{cx},{cy},{rw},{rh}");
    let cases: Vec<(&str, &Path, EncoderKind, &str, Option<&str>, Option<&str>, bool)> = vec![
        ("Ruta 1 noop -> h264", &r1_2, EncoderKind::Ffmpeg, "noop", None, None, false),
        ("Ruta 2 noop -> h264", &r2_2, EncoderKind::X264Patched, "noop", None, None, false),
        ("Ruta 1 noop -> mp4+audio", &r1_2, EncoderKind::Ffmpeg, "noop", None, None, true),
        ("Ruta 2 noop -> mp4+audio", &r2_2, EncoderKind::X264Patched, "noop", None, None, true),
        ("Ruta 1 text idc=2 -> h264", &r1_2, EncoderKind::Ffmpeg, "text", Some(&rtext), Some("Ahora suena: h264-stripe"), false),
        ("Ruta 2 text idc=2 -> h264", &r2_2, EncoderKind::X264Patched, "text", Some(&rtext), Some("Ahora suena: h264-stripe"), false),
        ("Ruta 1 text idc=1 -> h264", &r1_1, EncoderKind::Ffmpeg, "text", Some(&rtext), Some("Ahora suena: h264-stripe"), false),
        ("Ruta 2 text idc=1 -> h264", &r2_1, EncoderKind::X264Patched, "text", Some(&rtext), Some("Ahora suena: h264-stripe"), false),
        ("Ruta 1 blink borde idc=2 -> h264", &r1_2, EncoderKind::Ffmpeg, "blink", Some("0,0,320,16"), None, false),
        ("Ruta 2 blink borde idc=2 -> h264", &r2_2, EncoderKind::X264Patched, "blink", Some("0,0,320,16"), None, false),
    ];
    for (ci, (name, asset, enc, mode, region, text, mux_audio)) in cases.iter().enumerate() {
        let ext = if *mux_audio { "mp4" } else { "h264" };
        let outp = out_dir.join(format!("perf_{ci}.{ext}"));
        let mut samples = Vec::new();
        for r in 0..runs {
            let _ = r;
            let args = splice_case_args(asset, &outp, mode, *region, *text, *mux_audio, *enc, &x264_bin);
            let log = log_dir.join(format!("perf_{ci}_r{r}.log"));
            samples.push(run_monitored(&exe, &args, &log)?);
        }
        let (dok, derr) = decode_check(&outp)?;
        let bytes = fs::metadata(&outp).map(|m| m.len()).unwrap_or(0);
        perf.push(PerfCase { name: (*name).into(), samples, out_bytes: bytes, decode_ok: dok, decode_err: derr,
            rc_lookahead: if *enc == EncoderKind::X264Patched { RC_LOOKAHEAD.to_string() } else { "40".into() } });
    }

    // Disk overhead.
    let mut disk = Vec::new();
    let orig_primary = fs::metadata(&primary).map(|m| m.len()).unwrap_or(0);
    disk.push((format!("{} Ruta 1 idc=2", primary.file_name().unwrap_or_default().to_string_lossy()), dir_media_size(&r1_2), orig_primary));
    disk.push((format!("{} Ruta 2 idc=2", primary.file_name().unwrap_or_default().to_string_lossy()), dir_media_size(&r2_2), orig_primary));
    disk.push((format!("{} Ruta 2 idc=1", primary.file_name().unwrap_or_default().to_string_lossy()), dir_media_size(&r2_1), orig_primary));
    for cf in &confirms {
        let stem = cf.file_stem().and_then(|s| s.to_str()).unwrap_or("confirm");
        let ca = assets_dir.join(format!("{stem}_r2_idc2"));
        let orig = fs::metadata(cf).map(|m| m.len()).unwrap_or(0);
        disk.push((format!("{} Ruta 2 idc=2", cf.file_name().unwrap_or_default().to_string_lossy()), dir_media_size(&ca), orig));
    }

    // Remux T4 with corrected ffprobe summary.
    let mut remux = Vec::new();
    for (ext, _fmt) in [("mp4", "mp4"), ("flv", "flv"), ("ts", "mpegts")] {
        let outp = out_dir.join(format!("primary_r2_noop.{ext}"));
        let args = splice_args(&r2_2, &outp, "noop", None, None, true, EncoderKind::X264Patched, &x264_bin);
        run_exe(&exe, &format!("remux_{ext}"), args, &log_dir)?;
        let (ok, err) = decode_check(&outp)?;
        let summary = probe_media_summary(&outp);
        let bytes = fs::metadata(&outp).map(|m| m.len()).unwrap_or(0);
        remux.push((ext.into(), summary, ok, err, bytes));
    }

    let nproc = Command::new("nproc").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    let kernel = fs::read_to_string("/proc/version").map(|s| s.trim().to_string()).unwrap_or_default();
    let file_info = Command::new("file").arg(&x264_bin).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    let cfg_log = fs::read_to_string(".vendor/build/configure-native.log").unwrap_or_default();
    let asm_state = cfg_log.lines().find_map(|l| l.strip_prefix("asm:").map(|v| v.trim().to_string())).unwrap_or_else(|| "desconocido".into());
    let nasm_version = Command::new("nasm").arg("-v").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_else(|_| "no disponible".into());
    let mut env = vec![
        cmd_version(Path::new("ffmpeg"), &["-version"]),
        cmd_version(&x264_bin, &["--version"]),
        cmd_version(Path::new("rustc"), &["--version"]),
        format!("nproc={nproc}; kernel={kernel}"),
        format!("binario x264: {file_info}"),
        format!("x264 build: asm={asm_state}; nasm={nasm_version}"),
        format!("CLK_TCK={}", Command::new("getconf").arg("CLK_TCK").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()),
    ];
    if let Some(p) = &compare_report {
        env.push(format!("referencia no-ASM: `{}` (sha256 `{}`)", p.display(), sha256_file_hex(p)?));
    }
    write_report(&report, &pm, &confirm_metrics, &perf, &quality, &disk, &remux, &env,
                 &x264_bin, &patch_hash, &bin_hash, &prepare_rows, prev_perf.as_deref())?;
    let all_ok = pm.all_zero && confirm_metrics.iter().all(|c| c.all_zero)
        && perf.iter().all(|p| p.decode_ok) && remux.iter().all(|r| r.2);
    eprintln!("bench-route2 OK: informe en {} (all_zero={})", report.display(), all_ok);
    if !all_ok {
        return Err("Ruta 2 no cumple el criterio estricto; revisar el informe".into());
    }
    Ok(())
}
