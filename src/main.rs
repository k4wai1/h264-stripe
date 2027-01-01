use h264_stripe::encoder::{self, EncoderKind};
use h264_stripe::inspect::{inspect_asset, inspect_input};
use h264_stripe::prepare::{prepare, PrepareOptions};
use h264_stripe::splice::{splice, EditMode, MuxEngine, SpliceOptions};
use h264_stripe::overlay::{Region, TextBg};
use h264_stripe::Result;
use std::path::PathBuf;

fn usage() {
    eprintln!("h264-stripe — H.264 stripe prepare/splice/inspect/bench\n\nUso:\n  h264-stripe inspect (--input <archivo> | --asset-dir <dir>) [--json]\n  h264-stripe prepare --input <src> --asset-dir <dir> --stripe-y <px> --stripe-h <px> [opciones]\n  h264-stripe splice --asset-dir <dir> --out <archivo|-> [--encoder ffmpeg|x264-patched] [--x264-bin <ruta>] [--decoder-bin <ruta>] [--mode noop|text|blink] [--region x,y,w,h] [--text ...] [--text-bg opaque|transparent] [--text-outline] [--mux-audio] [--audio <archivo.aac>] [--mux-engine ffmpeg|rust] [--mux-format flv|mp4|ts] [--no-deblock|--deblock-idc2] [--mid-preset medium|faster|veryfast|superfast] [--mid-rc-lookahead N] [--chunk-frames N] [--loop N] [--dynamic-text] [--rand-seed <u64>] [--loop-audio] [--telemetry] [--no-pacing]\n  h264-stripe bench --fixture <mp4> --stripe-y <px> --stripe-h <px> [--runs N] [--report <md>]\n  h264-stripe bench-route2 --fixture <mp4> --confirm-fixture <mp4> --x264-bin <bin> [--runs N] [--report <md>]\n\nOpciones de splice destacadas:\n  --rand-seed <u64>  Semilla reproducible de {{rand10}} (A-Z0-9, 10 chars; sin seed usa reloj+PID).\n                     {{rand10}} se expande por cada chunk global de 2 s (también en cada --loop)\n                     aunque no se pase --dynamic-text.\n  --loop-audio       Solo con --mux-engine rust: al EOF de ADTS rebobina el mismo archivo y\n                     valida que la AudioSpecificConfig coincida; no reemite AACPacketType=0.\n                     Granularidad 44.1 kHz: 431 tramas*1024/44100 ≈10.0078 s por cada 10 s.");
}

fn need<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str> {
    *i += 1;
    args.get(*i).map(|s| s.as_str()).ok_or_else(|| format!("falta valor para {flag}"))
}

fn parse_region_flex(s: &str) -> Result<Region> {
    if s.contains('=') {
        let mut x=None; let mut y=None; let mut w=None; let mut h=None;
        for part in s.split(',') {
            let (k,v)=part.split_once('=').ok_or_else(|| format!("region inválida '{s}'"))?;
            let val=v.trim().parse::<usize>().map_err(|_| format!("region inválida '{s}'"))?;
            match k.trim() { "x"=>x=Some(val), "y"=>y=Some(val), "w"=>w=Some(val), "h"=>h=Some(val), _=>{} }
        }
        let r=Region{x:x.ok_or("region: falta x")?, y:y.ok_or("region: falta y")?, w:w.ok_or("region: falta w")?, h:h.ok_or("region: falta h")?};
        if r.w==0 || r.h==0 { return Err("region: w y h > 0".into()); }
        Ok(r)
    } else {
        Region::parse(s)
    }
}

fn cmd_prepare(args: &[String]) -> Result<()> {
    let mut input=None; let mut asset=None; let mut yy=None; let mut hh=None;
    let mut opts = PrepareOptions::default_for("", "", 0, 0);
    let mut i=0;
    while i<args.len() {
        match args[i].as_str() {
            "--input" => input=Some(PathBuf::from(need(args,&mut i,"--input")?)),
            "--asset-dir" => asset=Some(PathBuf::from(need(args,&mut i,"--asset-dir")?)),
            "--stripe-y" => yy=Some(need(args,&mut i,"--stripe-y")?.parse::<u32>().map_err(|_| "--stripe-y inválido")?),
            "--stripe-h" => hh=Some(need(args,&mut i,"--stripe-h")?.parse::<u32>().map_err(|_| "--stripe-h inválido")?),
            "--fps" => opts.fps=need(args,&mut i,"--fps")?.parse::<u32>().map_err(|_| "fps inválido")?,
            "--gop" => opts.gop=need(args,&mut i,"--gop")?.parse::<u32>().map_err(|_| "gop inválido")?,
            "--audio-bitrate" => opts.audio_bitrate=need(args,&mut i,"--audio-bitrate")?.to_string(),
            "--audio-sample-rate" => opts.audio_sample_rate=need(args,&mut i,"--audio-sample-rate")?.parse::<u32>().map_err(|_| "sample rate inválido")?,
            "--audio-channels" => opts.audio_channels=need(args,&mut i,"--audio-channels")?.parse::<u32>().map_err(|_| "channels inválido")?,
            "--level" => opts.level=need(args,&mut i,"--level")?.to_string(),
            "--preset" => opts.preset=need(args,&mut i,"--preset")?.to_string(),
            "--crf" => { opts.crf=Some(need(args,&mut i,"--crf")?.parse::<f64>().map_err(|_| "crf inválido")?); opts.bitrate_kbps=None; }
            "--bitrate" => { let v=need(args,&mut i,"--bitrate")?; let n=v.trim_end_matches('k').trim_end_matches('K').parse::<u32>().map_err(|_| "bitrate inválido")?; opts.bitrate_kbps=Some(n); opts.crf=None; }
            "--maxrate" | "--bufsize" => { let _=need(args,&mut i,"opción")?; }
            "--deblock" => {
                let v=need(args,&mut i,"--deblock")?;
                opts.deblock_idc=match v { "boundary"|"idc2"|"2" => 2, "off"|"idc1"|"1" => 1, _ => return Err("--deblock debe ser boundary|off".into()) };
            }
            "--repeat-sps-pps-every-idr" => { let _=need(args,&mut i,"--repeat-sps-pps-every-idr")?; }
            "--overwrite" => opts.overwrite=true,
            "--encoder" => opts.encoder=EncoderKind::parse(need(args,&mut i,"--encoder")?)?,
            "--x264-bin" => opts.x264_bin=Some(PathBuf::from(need(args,&mut i,"--x264-bin")?)),
            "-h" | "--help" => { usage(); return Ok(()); }
            other => return Err(format!("prepare: opción desconocida {other}")),
        }
        i+=1;
    }
    opts.input=input.ok_or("prepare: falta --input")?;
    opts.asset_dir=asset.ok_or("prepare: falta --asset-dir")?;
    opts.stripe_y=yy.ok_or("prepare: falta --stripe-y")?;
    opts.stripe_h=hh.ok_or("prepare: falta --stripe-h")?;
    let m=prepare(&opts)?;
    eprintln!("prepare OK: {} frames, {}x{} codificado {}x{} crop_bottom={} level={} deblock_idc={} encoder={} strict={}",
        m.frame_count, m.logical_w, m.logical_h, m.coded_w, m.coded_h, m.crop_bottom, m.level, m.deblock_idc, m.encoder, m.strict_vertical_bounds);
    for st in &m.stripes { eprintln!("  franja {}: {} ({}x{}, mb_y={}, first_mb={})", st.name, st.file, st.visible_h, st.visible_h, st.mb_y, st.first_mb); }
    Ok(())
}

fn cmd_splice(args: &[String]) -> Result<()> {
    let mut asset=None; let mut out=None; let mut opts=SpliceOptions::noop("", "");
    let mut i=0;
    while i<args.len() {
        match args[i].as_str() {
            "--asset-dir" => asset=Some(PathBuf::from(need(args,&mut i,"--asset-dir")?)),
            "--out" => out=Some(need(args,&mut i,"--out")?.to_string()),
            "--mode" => {
                let v=need(args,&mut i,"--mode")?;
                opts.mode=match v { "noop"|"none"=>EditMode::Noop, "text"|"texto"=>EditMode::Text, "blink"|"parpadeo"|"bar"=>EditMode::Blink, _=>return Err(format!("--mode inválido '{v}' (noop|text|blink)")) };
            }
            "--region" => opts.region=Some(parse_region_flex(need(args,&mut i,"--region")?)?),
            "--text" => opts.text=Some(need(args,&mut i,"--text")?.to_string()),
            "--mux-audio" => opts.mux_audio=true,
            "--audio" => opts.audio_path=Some(PathBuf::from(need(args,&mut i,"--audio")?)),
            "--mux-engine" => opts.mux_engine=MuxEngine::parse(need(args,&mut i,"--mux-engine")?)?,
            "--mux-format" => opts.mux_format=Some(need(args,&mut i,"--mux-format")?.to_string()),
            "--repeat-sps-pps-every-idr" => {
                // acepta flag sola o con valor true/false
                if let Some(v)=args.get(i+1) { if *v=="true" { opts.repeat_sps_pps_every_idr=true; i+=1; } else if *v=="false" { opts.repeat_sps_pps_every_idr=false; i+=1; } else { opts.repeat_sps_pps_every_idr=true; } } else { opts.repeat_sps_pps_every_idr=true; }
            }
            "--no-deblock" => opts.deblock_override=Some(1),
            "--deblock-idc2" => opts.deblock_override=Some(2),
            "--text-bg" => opts.text_bg=TextBg::parse(need(args,&mut i,"--text-bg")?)?,
            "--text-outline" => {
                if let Some(v)=args.get(i+1) {
                    if *v=="true" { opts.text_outline=true; i+=1; }
                    else if *v=="false" { opts.text_outline=false; i+=1; }
                    else { opts.text_outline=true; }
                } else { opts.text_outline=true; }
            }
            "--loop" => {
                let v=need(args,&mut i,"--loop")?.parse::<u32>().map_err(|_| "--loop inválido")?;
                if v==0 { return Err("--loop debe ser > 0".into()); }
                opts.loops=v;
            }
            "--dynamic-text" => opts.dynamic_text=true,
            "--rand-seed" => opts.rand_seed=Some(need(args,&mut i,"--rand-seed")?.parse::<u64>().map_err(|_| "--rand-seed inválido (u64)")?),
            "--loop-audio" => opts.loop_audio=true,
            "--telemetry" => opts.telemetry=true,
            "--no-pacing" => opts.pacing=false,
            "--chunk-frames" => opts.chunk_frames=need(args,&mut i,"--chunk-frames")?.parse::<u32>().map_err(|_| "chunk-frames inválido")?,
            "--mid-preset" => opts.mid_preset=Some(encoder::parse_mid_preset(need(args,&mut i,"--mid-preset")?)?),
            "--mid-rc-lookahead" => opts.mid_rc_lookahead=Some(encoder::parse_mid_rc_lookahead(need(args,&mut i,"--mid-rc-lookahead")?)?),
            "--delay" => { let _=need(args,&mut i,"--delay")?; }
            "--keep-intermediate" => opts.keep_intermediate=true,
            "--encoder" => opts.encoder=Some(EncoderKind::parse(need(args,&mut i,"--encoder")?)?),
            "--x264-bin" => opts.x264_bin=Some(PathBuf::from(need(args,&mut i,"--x264-bin")?)),
            "--decoder-bin" => opts.decoder_bin=Some(PathBuf::from(need(args,&mut i,"--decoder-bin")?)),
            "--overlay-file" | "--edit" => { let _=need(args,&mut i,"opción")?; }
            "-h" | "--help" => { usage(); return Ok(()); }
            other => return Err(format!("splice: opción desconocida {other}")),
        }
        i+=1;
    }
    opts.asset_dir=asset.ok_or("splice: falta --asset-dir")?;
    opts.out=out.ok_or("splice: falta --out")?;
    if opts.mode==EditMode::Noop { opts.region=None; opts.text=None; }
    splice(&opts)?;
    eprintln!("splice OK: {} (modo {:?})", opts.out, opts.mode);
    Ok(())
}

fn cmd_inspect(args: &[String]) -> Result<()> {
    let mut input=None; let mut asset=None; let mut json=false;
    let mut i=0;
    while i<args.len() {
        match args[i].as_str() {
            "--input" => input=Some(PathBuf::from(need(args,&mut i,"--input")?)),
            "--asset-dir" => asset=Some(PathBuf::from(need(args,&mut i,"--asset-dir")?)),
            "--json" => json=true,
            "-h" | "--help" => { usage(); return Ok(()); }
            other => return Err(format!("inspect: opción desconocida {other}")),
        }
        i+=1;
    }
    if let Some(d)=asset { inspect_asset(&d, json) }
    else if let Some(f)=input { inspect_input(&f, json) }
    else { Err("inspect: falta --input o --asset-dir".into()) }
}

fn cmd_bench(_args: &[String]) -> Result<()> {
    h264_stripe::bench::run_bench(&std::env::args().skip(2).collect::<Vec<_>>())
}

fn cmd_bench_route2(_args: &[String]) -> Result<()> {
    h264_stripe::bench_route2::run_bench_route2(&std::env::args().skip(2).collect::<Vec<_>>())
}

fn real_main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() { usage(); return Err("uso: falta comando".into()); }
    match args[0].as_str() {
        "inspect" => cmd_inspect(&args[1..]),
        "prepare" => cmd_prepare(&args[1..]),
        "splice" => cmd_splice(&args[1..]),
        "bench" => cmd_bench(&args[1..]),
        "bench-route2" => cmd_bench_route2(&args[1..]),
        "-h" | "--help" | "help" => { usage(); Ok(()) }
        "version" | "--version" => { println!("h264-stripe {}", env!("CARGO_PKG_VERSION")); Ok(()) }
        other => Err(format!("comando desconocido '{other}'")),
    }
}

fn main() {
    match real_main() {
        Ok(()) => std::process::exit(0),
        Err(e) => {
            eprintln!("error: {e}");
            let code = if e.contains("falta ") || e.contains("opción desconocida") || e.contains("inválid") || e.contains("uso:") || e.contains("desconocido") { 2 }
                else if e.contains("SPS") || e.contains("PPS") || e.contains("slice") || e.contains("incompatible") || e.contains("no soportado") || e.contains("bitstream") { 3 }
                else { 1 };
            std::process::exit(code);
        }
    }
}
