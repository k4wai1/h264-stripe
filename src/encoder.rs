use crate::sha256::sha256_file_hex;
use crate::Result;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

pub const X264_COMMIT: &str = "0480cb05fa188d37ae87e8f4fd8f1aea3711f7ee";
pub const X264_PATCH_REL: &str = "patches/x264-strict-vertical-bounds.patch";
pub const RC_LOOKAHEAD: u32 = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderKind {
    Ffmpeg,
    X264Patched,
}

impl EncoderKind {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "ffmpeg" | "libx264" => Ok(Self::Ffmpeg),
            "x264-patched" | "x264" => Ok(Self::X264Patched),
            other => Err(format!("encoder inválido '{other}' (ffmpeg|x264-patched)")),
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::X264Patched => "x264-patched",
        }
    }
    pub fn strict_vertical_bounds(self) -> bool {
        self == Self::X264Patched
    }
}

#[derive(Debug, Clone)]
pub struct X264EncodeConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub gop: u32,
    pub level: String,
    pub preset: String,
    pub crf: Option<f64>,
    pub bitrate_kbps: Option<u32>,
    pub deblock_idc: u32,
    pub strict_vertical_bounds: bool,
    pub rc_lookahead: u32,
}

impl X264EncodeConfig {
    pub fn args(&self, out: &Path) -> Vec<String> {
        let mut a: Vec<String> = vec![
            "--demuxer".into(), "raw".into(),
            "--input-csp".into(), "i420".into(),
            "--input-res".into(), format!("{}x{}", self.width, self.height),
            "--fps".into(), format!("{}/1", self.fps),
            "--annexb".into(), "--no-progress".into(), "--threads".into(), "1".into(),
            "--preset".into(), self.preset.clone(),
            "--profile".into(), "high".into(),
            "--level".into(), self.level.clone(),
            "--bframes".into(), "0".into(),
            "--ref".into(), "1".into(),
            "--no-weightb".into(),
            "--weightp".into(), "0".into(),
            "--no-mbtree".into(),
            "--scenecut".into(), "0".into(),
            "--keyint".into(), self.gop.to_string(),
            "--min-keyint".into(), self.gop.to_string(),
            "--no-open-gop".into(),
            "--slices".into(), "1".into(),
            "--chroma-qp-offset".into(), "0".into(),
            "--8x8dct".into(),
            "--cabac".into(),
            "--rc-lookahead".into(), self.rc_lookahead.to_string(),
        ];
        if self.deblock_idc == 1 {
            a.push("--no-deblock".into());
        } else {
            a.extend(["--deblock".into(), "0:0".into()]);
        }
        if let Some(kbps) = self.bitrate_kbps {
            a.extend(["--bitrate".into(), kbps.to_string()]);
        } else {
            a.extend(["--crf".into(), format!("{}", self.crf.unwrap_or(18.0))]);
        }
        if self.strict_vertical_bounds {
            a.push("--strict-vertical-bounds".into());
        }
        a.extend(["-o".into(), out.to_string_lossy().to_string(), "-".into()]);
        a
    }
}

pub fn resolve_x264_bin_with(cli: Option<&Path>, env_value: Option<&str>, default: &Path) -> PathBuf {
    if let Some(p) = cli { return p.to_path_buf(); }
    if let Some(v) = env_value {
        if !v.is_empty() { return PathBuf::from(v); }
    }
    default.to_path_buf()
}

pub fn resolve_x264_bin(cli: Option<&Path>) -> PathBuf {
    let env = std::env::var("H264_STRIPE_X264").ok();
    let default = PathBuf::from("bin/x264-stripe-enc");
    resolve_x264_bin_with(cli, env.as_deref(), &default)
}

pub fn default_patch_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(X264_PATCH_REL)
}

pub fn encoder_metadata(kind: EncoderKind, bin: Option<&Path>) -> Result<(Option<String>, Option<String>, Option<String>)> {
    match kind {
        EncoderKind::Ffmpeg => Ok((None, None, None)),
        EncoderKind::X264Patched => {
            let bin = bin.ok_or("encoder x264-patched sin ruta de binario")?;
            if !bin.is_file() {
                return Err(format!("x264 binario no existe: {}", bin.display()));
            }
            let bin_hash = sha256_file_hex(bin)?;
            let patch = default_patch_path();
            if !patch.is_file() {
                return Err(format!("falta parche x264: {}", patch.display()));
            }
            let patch_hash = sha256_file_hex(&patch)?;
            Ok((Some(bin_hash), Some(patch_hash), Some(X264_COMMIT.to_string())))
        }
    }
}

fn read_log(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default().trim().to_string()
}

fn make_log(path: &Path) -> Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("log dir {}: {e}", parent.display()))?;
    }
    File::create(path).map_err(|e| format!("log {}: {e}", path.display()))
}

/// Runs FFmpeg producing rawvideo on stdout and feeds every byte to x264 stdin.
pub fn pipe_ffmpeg_to_x264(
    ffmpeg_args: &[String],
    x264_bin: &Path,
    x264_args: &[String],
    work_dir: &Path,
    tag: &str,
) -> Result<()> {
    if !x264_bin.is_file() {
        return Err(format!("x264 binario no existe: {}", x264_bin.display()));
    }
    let ff_log_path = work_dir.join(format!("{tag}.ffmpeg.log"));
    let x264_log_path = work_dir.join(format!("{tag}.x264.log"));
    let ff_log = make_log(&ff_log_path)?;
    let x264_log = make_log(&x264_log_path)?;

    let mut dec = Command::new("ffmpeg")
        .args(ffmpeg_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(ff_log))
        .spawn()
        .map_err(|e| format!("ffmpeg decode: {e}"))?;
    let mut enc = match Command::new(x264_bin)
        .args(x264_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::from(x264_log))
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            let _ = dec.kill();
            let _ = dec.wait();
            return Err(format!("x264 encode ({}): {e}", x264_bin.display()));
        }
    };

    let mut dec_out = dec.stdout.take().ok_or("ffmpeg sin stdout")?;
    let mut enc_in = enc.stdin.take().ok_or("x264 sin stdin")?;
    let copy_res = io::copy(&mut dec_out, &mut enc_in);
    drop(enc_in);
    if copy_res.is_err() {
        let _ = dec.kill();
    }
    let dec_status = dec.wait().map_err(|e| format!("esperando ffmpeg decode: {e}"))?;
    let enc_status = enc.wait().map_err(|e| format!("esperando x264: {e}"))?;

    if !dec_status.success() {
        return Err(format!(
            "ffmpeg decode falló ({:?}): {}",
            dec_status.code(),
            read_log(&ff_log_path)
        ));
    }
    if !enc_status.success() {
        return Err(format!(
            "x264 encode falló ({:?}): {}",
            enc_status.code(),
            read_log(&x264_log_path)
        ));
    }
    if let Err(e) = copy_res {
        return Err(format!("pipe ffmpeg->x264 falló: {e}"));
    }
    Ok(())
}

/// Reads VmRSS (kB) for a process from /proc; returns 0 if unavailable.
pub fn proc_rss_kb(pid: u32) -> u64 {
    let status = match fs::read_to_string(format!("/proc/{pid}/status")) {
        Ok(s) => s,
        Err(_) => return 0,
    };
    for line in status.lines() {
        if let Some(v) = line.strip_prefix("VmRSS:") {
            return v.split_whitespace().next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
        }
    }
    0
}

/// Reads Pss (kB) for a process from /proc/<pid>/smaps_rollup if available.
pub fn proc_pss_kb(pid: u32) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("Pss:") {
            return v.split_whitespace().next().and_then(|x| x.parse::<u64>().ok());
        }
    }
    None
}

#[derive(Debug, Clone, Copy, Default)]
pub struct X264RunStats {
    pub peak_rss_kb: u64,
}

/// Encodes an in-memory raw YUV420p chunk through x264 stdin and samples peak child RSS.
pub fn encode_raw_with_x264_stats(
    raw: &[u8],
    x264_bin: &Path,
    x264_args: &[String],
    work_dir: &Path,
    tag: &str,
) -> Result<X264RunStats> {
    if !x264_bin.is_file() {
        return Err(format!("x264 binario no existe: {}", x264_bin.display()));
    }
    let log_path = work_dir.join(format!("{tag}.x264.log"));
    let log = make_log(&log_path)?;
    let mut enc = Command::new(x264_bin)
        .args(x264_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log))
        .spawn()
        .map_err(|e| format!("x264 encode ({}): {e}", x264_bin.display()))?;
    let mut stdin = enc.stdin.take().ok_or("x264 sin stdin")?;
    let pid = enc.id();
    let mut peak_rss_kb = 0u64;
    let (status_res, write_res) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || -> io::Result<()> {
            stdin.write_all(raw)?;
            stdin.flush()
        });
        let status_res = loop {
            let rss = proc_rss_kb(pid);
            if rss > peak_rss_kb { peak_rss_kb = rss; }
            match enc.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => std::thread::sleep(Duration::from_millis(2)),
                Err(e) => break Err(format!("esperando x264: {e}")),
            }
        };
        let write_res = match writer.join() {
            Ok(r) => r.map_err(|e| format!("escribiendo raw a x264 stdin: {e}")),
            Err(_) => Err("writer x264 stdin paniqueó".to_string()),
        };
        (status_res, write_res)
    });
    let status = status_res?;
    if !status.success() {
        return Err(format!(
            "x264 encode falló ({:?}): {}",
            status.code(),
            read_log(&log_path)
        ));
    }
    write_res?;
    Ok(X264RunStats { peak_rss_kb })
}

/// Encodes an in-memory raw YUV420p chunk through x264 stdin.
pub fn encode_raw_with_x264(
    raw: &[u8],
    x264_bin: &Path,
    x264_args: &[String],
    work_dir: &Path,
    tag: &str,
) -> Result<()> {
    encode_raw_with_x264_stats(raw, x264_bin, x264_args, work_dir, tag).map(|_| ())
}

/// Helper to drain a reader to bytes, used only in tests if needed.
#[allow(dead_code)]
pub fn read_all(mut r: impl Read) -> io::Result<Vec<u8>> {
    let mut v = Vec::new();
    r.read_to_end(&mut v)?;
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_kind_parse_and_names() {
        assert_eq!(EncoderKind::parse("ffmpeg").unwrap(), EncoderKind::Ffmpeg);
        assert_eq!(EncoderKind::parse("x264-patched").unwrap(), EncoderKind::X264Patched);
        assert!(EncoderKind::parse("otro").is_err());
        assert_eq!(EncoderKind::X264Patched.as_str(), "x264-patched");
        assert!(EncoderKind::X264Patched.strict_vertical_bounds());
        assert!(!EncoderKind::Ffmpeg.strict_vertical_bounds());
    }

    #[test]
    fn x264_path_precedence_cli_env_default() {
        let default = Path::new("/def/x264");
        assert_eq!(resolve_x264_bin_with(Some(Path::new("/cli/x")), Some("/env/x"), default), PathBuf::from("/cli/x"));
        assert_eq!(resolve_x264_bin_with(None, Some("/env/x"), default), PathBuf::from("/env/x"));
        assert_eq!(resolve_x264_bin_with(None, Some(""), default), PathBuf::from("/def/x264"));
        assert_eq!(resolve_x264_bin_with(None, None, default), PathBuf::from("/def/x264"));
    }

    #[test]
    fn x264_args_contain_uniformity_and_strict_flag() {
        let cfg = X264EncodeConfig {
            width: 1280, height: 64, fps: 24, gop: 48, level: "3.2".into(),
            preset: "medium".into(), crf: Some(18.0), bitrate_kbps: None,
            deblock_idc: 2, strict_vertical_bounds: true, rc_lookahead: 40,
        };
        let args = cfg.args(Path::new("/tmp/out.h264"));
        for need in ["--demuxer", "raw", "--input-csp", "i420", "--annexb", "--threads",
                     "--bframes", "--ref", "--no-weightb", "--weightp", "--no-mbtree",
                     "--scenecut", "--keyint", "--min-keyint", "--no-open-gop", "--slices",
                     "--chroma-qp-offset", "--8x8dct", "--cabac", "--deblock", "--strict-vertical-bounds"] {
            assert!(args.iter().any(|a| a == need), "falta {need}: {args:?}");
        }
        assert!(args.windows(2).any(|w| w == ["--rc-lookahead", "40"]));
        assert_eq!(args.last().unwrap(), "-");
        let mut off = cfg.clone();
        off.deblock_idc = 1;
        assert!(off.args(Path::new("/tmp/o")).iter().any(|a| a == "--no-deblock"));
    }
}
