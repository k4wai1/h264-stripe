use h264_stripe::prepare::{prepare, PrepareOptions};
use h264_stripe::splice::{splice, SpliceOptions};
use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn geometry_validation_rejects_non_multiple_of_16() {
    let mut opts = PrepareOptions::default_for("no-existe.mp4", "/tmp/no-se-debe-crear", 130, 64);
    opts.overwrite = true;
    let err = prepare(&opts).unwrap_err();
    assert!(err.contains("múltiplos de 16"), "error inesperado: {err}");
    assert!(!Path::new("/tmp/no-se-debe-crear").exists());
}

#[test]
fn prepare_noop_splice_on_fixture_720p() {
    let fixture = Path::new("fixtures/norm_720p_10s.mp4");
    if !fixture.exists() {
        eprintln!("fixture ausente, test de integración omitido");
        return;
    }
    let tmp = std::env::temp_dir().join(format!("h264-stripe-it-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let mut opts = PrepareOptions::default_for(fixture, &tmp, 128, 64);
    opts.overwrite = true;
    let m = prepare(&opts).expect("prepare debe funcionar");
    assert_eq!(m.frame_count, 240);
    assert_eq!(m.stripes.len(), 3);
    assert_eq!(m.mb_w, 80);
    assert_eq!(m.mb_h, 45);
    assert_eq!(m.crop_bottom, 0);
    let out = tmp.join("noop.h264");
    let mut sopts = SpliceOptions::noop(&tmp, out.to_string_lossy().to_string());
    sopts.chunk_frames = 48;
    splice(&sopts).expect("splice noop debe funcionar");
    let res = Command::new("ffmpeg")
        .args(["-v", "error", "-i", out.to_str().unwrap(), "-f", "null", "-"])
        .output()
        .expect("ffmpeg");
    assert!(res.status.success(), "decode falló: {}", String::from_utf8_lossy(&res.stderr));
    assert!(res.stderr.is_empty(), "stderr no vacío: {}", String::from_utf8_lossy(&res.stderr));
    let _ = fs::remove_dir_all(&tmp);
}
