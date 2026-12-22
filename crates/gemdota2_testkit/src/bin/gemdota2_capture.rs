//! Thin dev-only CLI runner for deterministic frame capture & Native-vs-Web parity.
use gemdota2_testkit::capture::{
    CameraTarget, CaptureBackend, CaptureBatching, CaptureError, CapturePerspective, FrameSpec,
    NativeHarness, ParityPolicy, PointerStep, WebHarness, assert_repeat_deterministic,
    attacks::ATTACK_STAGES, cases, compare_captures, save_capture_pair, save_comparison_artifacts,
};
use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
};

enum Subject {
    Replay(PathBuf),
    /// A staged attack, or all of them, a picture a tick.
    Attack(String),
}

struct Cli {
    subject: Subject,
    pack: PathBuf,
    out: PathBuf,
    case: Option<String>,
    tick: u32,
    fraction_q16: u16,
    perspective: CapturePerspective,
    viewport: [u32; 2],
    camera: CameraTarget,
    zoom_steps: i32,
    cursor: Option<[u32; 2]>,
    web: bool,
    web_pkg: Option<PathBuf>,
    repeat: bool,
}

fn usage() -> &'static str {
    "usage: gemdota2_capture (--replay FILE.drp | --attack ID|all) --pack DIR --out DIR \
     [--case ID|all | --tick N [--fraction N] [--perspective spectator|radiant|dire] \
     [--viewport WxH] [--focus-seat N | --focus-point X,Y] [--zoom N] [--cursor X,Y]] \
     [--web] [--web-pkg DIR] [--repeat]"
}

fn parse_args() -> Result<Cli, String> {
    let mut args = env::args().skip(1);
    let mut replay = None;
    let mut attack = None;
    let mut pack = None;
    let mut out = None;
    let mut case = None;
    let mut tick = 1080_u32;
    let mut fraction_q16 = 0_u16;
    let mut perspective = CapturePerspective::Spectator;
    let mut viewport = cases::DEFAULT_VIEWPORT;
    let mut camera = CameraTarget::FocusSeat(0);
    let mut zoom_steps = 0_i32;
    let mut cursor = None;
    let mut web = false;
    let mut web_pkg = None;
    let mut repeat = false;

    while let Some(arg) = args.next() {
        let mut next = |flag: &str| -> Result<String, String> {
            args.next()
                .ok_or_else(|| format!("missing value for {flag}\n{}", usage()))
        };
        match arg.as_str() {
            "--replay" => replay = Some(PathBuf::from(next("--replay")?)),
            "--attack" => attack = Some(next("--attack")?),
            "--pack" => pack = Some(PathBuf::from(next("--pack")?)),
            "--out" => out = Some(PathBuf::from(next("--out")?)),
            "--case" => case = Some(next("--case")?),
            "--tick" => tick = next("--tick")?.parse().map_err(|_| "invalid --tick")?,
            "--fraction" => {
                fraction_q16 = next("--fraction")?
                    .parse()
                    .map_err(|_| "invalid --fraction")?
            }
            "--perspective" => {
                perspective = match next("--perspective")?.as_str() {
                    "spectator" => CapturePerspective::Spectator,
                    "radiant" => CapturePerspective::Radiant,
                    "dire" => CapturePerspective::Dire,
                    other => return Err(format!("unknown perspective {other:?}")),
                };
            }
            "--viewport" => {
                let raw = next("--viewport")?;
                let (w, h) = raw.split_once('x').ok_or("expected WxH for --viewport")?;
                viewport = [
                    w.parse().map_err(|_| "bad width")?,
                    h.parse().map_err(|_| "bad height")?,
                ];
            }
            "--focus-seat" => {
                let seat: u8 = next("--focus-seat")?
                    .parse()
                    .map_err(|_| "invalid --focus-seat")?;
                camera = CameraTarget::FocusSeat(seat);
            }
            "--focus-point" => {
                let raw = next("--focus-point")?;
                let (x, y) = raw
                    .split_once(',')
                    .ok_or("expected X,Y for --focus-point")?;
                camera = CameraTarget::FocusPoint([
                    x.parse().map_err(|_| "bad X")?,
                    y.parse().map_err(|_| "bad Y")?,
                ]);
            }
            "--zoom" => zoom_steps = next("--zoom")?.parse().map_err(|_| "invalid --zoom")?,
            "--cursor" => {
                let raw = next("--cursor")?;
                let (x, y) = raw.split_once(',').ok_or("expected X,Y for --cursor")?;
                cursor = Some([
                    x.parse().map_err(|_| "bad cursor X")?,
                    y.parse().map_err(|_| "bad cursor Y")?,
                ]);
            }
            "--web" => web = true,
            "--web-pkg" => web_pkg = Some(PathBuf::from(next("--web-pkg")?)),
            "--repeat" => repeat = true,
            "-h" | "--help" => return Err(usage().to_owned()),
            other => return Err(format!("unexpected arg {other:?}\n{}", usage())),
        }
    }

    let subject = match (replay, attack) {
        (Some(replay), None) => Subject::Replay(replay),
        (None, Some(stage)) => Subject::Attack(stage),
        _ => return Err(format!("expected --replay or --attack\n{}", usage())),
    };
    Ok(Cli {
        subject,
        pack: pack.ok_or_else(|| format!("missing --pack\n{}", usage()))?,
        out: out.ok_or_else(|| format!("missing --out\n{}", usage()))?,
        case,
        tick,
        fraction_q16,
        perspective,
        viewport,
        camera,
        zoom_steps,
        cursor,
        web,
        web_pkg,
        repeat,
    })
}

fn attack_strips(wanted: &str, pack: &Path) -> Result<Vec<FrameSpec>, CaptureError> {
    let stages = ATTACK_STAGES.iter();
    let specs: Vec<_> = stages
        .filter(|stage| wanted == "all" || wanted == stage.id)
        .flat_map(|stage| stage.strip(pack))
        .collect();
    if specs.is_empty() {
        return Err(CaptureError::InvalidSpec(format!(
            "unknown attack {wanted:?}"
        )));
    }
    Ok(specs)
}

fn run(cli: Cli) -> Result<(), CaptureError> {
    let specs: Vec<FrameSpec> = match (cli.subject, cli.case.as_deref()) {
        (Subject::Attack(wanted), _) => attack_strips(&wanted, &cli.pack)?,
        (Subject::Replay(replay), Some("all")) => cases::all_cases()
            .iter()
            .map(|c| c.build_spec(&replay, &cli.pack))
            .collect(),
        (Subject::Replay(replay), Some(id)) => {
            let tc = cases::find_case(id)
                .ok_or_else(|| CaptureError::InvalidSpec(format!("unknown case {id:?}")))?;
            vec![tc.build_spec(&replay, &cli.pack)]
        }
        (Subject::Replay(replay), None) => {
            let mut pointer_steps = Vec::new();
            if let Some(px) = cli.cursor {
                pointer_steps.push(PointerStep::move_pixel(px, cases::TOOLTIP_SETTLE_NS));
            }
            vec![FrameSpec {
                id: format!("custom_t{}", cli.tick),
                scene: gemdota2_testkit::capture::CaptureScene::Match,
                replay_path: Some(replay),
                replay_bytes: None,
                pack_dir: cli.pack,
                tick: cli.tick,
                play_from_tick: None,
                fraction_q16: cli.fraction_q16,
                perspective: cli.perspective,
                viewport: cli.viewport,
                camera: cli.camera,
                zoom_steps: cli.zoom_steps,
                key_steps: Vec::new(),
                pointer_steps,
                batching: CaptureBatching::Indirect,
            }]
        }
    };

    let native = NativeHarness::new()?;
    let mut native_captures = Vec::with_capacity(specs.len());
    for spec in &specs {
        let cap = if cli.repeat {
            assert_repeat_deterministic(&native, spec)?
        } else {
            native.capture(spec)?
        };
        if let Some(tc) = cases::find_case(&spec.id) {
            let errs = tc.verify(&cap);
            if !errs.is_empty() {
                return Err(CaptureError::InvalidSpec(format!(
                    "case {} native invariant failure: {}",
                    spec.id,
                    errs.join("; ")
                )));
            }
        }
        native_captures.push(cap);
    }

    if !cli.web {
        for cap in &native_captures {
            let (png, json) = save_capture_pair(&cli.out, &cap.meta.id, cap)?;
            println!(
                "native {} -> {} + {} (draws={} quads={} rgba={})",
                cap.meta.id,
                png.display(),
                json.display(),
                cap.gpu.draw_count,
                cap.ui.quad_count,
                &cap.image.rgba_blake3[..12],
            );
        }
        return Ok(());
    }

    let web = match cli.web_pkg {
        Some(dir) => WebHarness::new(dir)?,
        None => WebHarness::discover()?,
    };
    let web_captures = web.capture_batch(&specs)?;
    if cli.repeat
        && let Some(first_spec) = specs.first()
    {
        assert_repeat_deterministic(&web, first_spec)?;
    }

    let policy = ParityPolicy::native_vs_web();
    let mut any_failed = false;
    for (nat, wb) in native_captures.iter().zip(&web_captures) {
        let cmp = compare_captures(nat, wb, &policy);
        let dir = save_comparison_artifacts(&cli.out, &nat.meta.id, nat, wb, &cmp)?;
        println!(
            "{}: pass={} struct_diffs={} equal={:.4}% max_diff={} ssim={:.6} dE_mean={:.4} dE_p95={:.4} -> {}",
            nat.meta.id,
            cmp.passed,
            cmp.structural_mismatches.len(),
            cmp.pixels.equal_ratio * 100.0,
            cmp.pixels.max_channel_diff,
            cmp.pixels.ssim,
            cmp.pixels.delta_e2000_mean,
            cmp.pixels.delta_e2000_p95,
            dir.display(),
        );
        if !cmp.passed {
            any_failed = true;
            for f in &cmp.failures {
                eprintln!("  FAIL {}: {f}", nat.meta.id);
            }
        }
    }
    if any_failed {
        return Err(CaptureError::Web(
            "one or more Native-vs-Web parity checks failed".into(),
        ));
    }
    Ok(())
}

fn main() -> ExitCode {
    let cli = match parse_args() {
        Ok(cli) => cli,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("capture failed: {err}");
            ExitCode::FAILURE
        }
    }
}
