//! Every frame while the settings are opened and closed over the menu and over a match. The screens
//! take turns with one glyph atlas of the GPU, and what they need loads while they are shown. Each
//! frame must look as if its screen had always been alone with the atlas, and show no box in the
//! place of a letter.
use super::{
    deterministic_capture::{capture_out_dir, native_harness, playable_showcase_pack_dir},
    screen::{Screen, at},
};
use dotaoss_proto::HeroId;
use gemdota2_engine::api::Phase;
use gemdota2_present::Presenter;
use gemdota2_testkit::{Expected, expect};

/// Longer than any transition of the window or of what is behind it.
const FRAMES: usize = 45;

#[derive(Clone, Copy, Debug)]
enum Behind {
    Menu,
    Match,
}

fn screen(size: [u32; 2]) -> Screen {
    Screen::new(playable_showcase_pack_dir(native_harness()), size)
}

/// What is wrong with the frames while the settings open and close: the number of the frame, how
/// many of its pixels are not those of the same frame laid out afresh, and how many letters are boxes.
fn wrong_frames(behind: Behind, size: [u32; 2]) -> Vec<(usize, usize, usize)> {
    let _gpu = super::gpu_permit();
    let mut screens = [screen(size), screen(size)];
    for screen in &mut screens {
        for _ in 0..12 {
            screen.settle();
        }
        if matches!(behind, Behind::Match) {
            screen.play_demo(HeroId::SHADOW_FIEND);
        }
    }
    let mut wrong = Vec::new();
    let mut frame = 0;
    for (open, frames) in [(false, 3), (true, FRAMES), (false, FRAMES)] {
        for screen in &mut screens {
            screen.presenter.open_settings(open);
        }
        for _ in 0..frames {
            let [shown, afresh] = &mut screens;
            shown.stream();
            let reset = afresh.presenter.client_mut().reset_ui_surfaces();
            reset.expect("lay out the screens again");
            afresh.stream();
            let pictures = [shown.picture(), afresh.picture()];
            let [a, b] = [0, 1].map(|i| pictures[i].as_chunks::<4>().0);
            let stale = a.iter().zip(b).filter(|(a, b)| a != b).count();
            let boxes = shown.boxes();
            if stale > 0 || boxes > 0 {
                wrong.push((frame, stale, boxes));
                if let Some(out) = capture_out_dir() {
                    for (name, picture) in ["shown", "afresh"].iter().zip(&pictures) {
                        let name = format!("settings_{behind:?}_{}_{frame:03}_{name}.raw", size[1]);
                        std::fs::write(out.join(name), picture).expect("write the picture");
                    }
                }
            }
            frame += 1;
        }
    }
    wrong
}

/// The frames of a cold start with boxes for letters, when the settings are opened as soon as there
/// is anything to see behind them and closed again.
fn boxed_frames_after_a_cold_start(behind: Behind) -> Vec<(usize, usize)> {
    let _gpu = super::gpu_permit();
    let mut screen = screen([1280, 720]);
    let mut boxed = Vec::new();
    let mut watch = |screen: &mut Screen| {
        screen.starve();
        let boxes = screen.boxes();
        if boxes > 0 {
            boxed.push((screen.frame, boxes));
        }
    };
    let mut until = |screen: &mut Screen, is_reached: fn(&Presenter) -> bool| {
        while !is_reached(&screen.presenter) && screen.frame < 4000 {
            watch(screen);
        }
        expect(
            is_reached(&screen.presenter),
            Expected::contract("the screen appears", true),
        );
    };
    until(&mut screen, |presenter| {
        let shown = presenter.active_ui();
        shown.is_some_and(|ui| ui.resolve(ui.root(), "DOTASettingsRebornButton").is_ok())
    });
    if matches!(behind, Behind::Match) {
        let now = at(screen.now);
        let launched = screen.presenter.launch_demo(now, HeroId::SHADOW_FIEND);
        launched.expect("launch the demo");
        until(&mut screen, |presenter| presenter.phase() == Phase::Playing);
    }
    for open in [true, false, true, false] {
        screen.presenter.open_settings(open);
        for _ in 0..FRAMES {
            watch(&mut screen);
        }
    }
    boxed
}

fn expect_whole_frames(behind: Behind, size: [u32; 2]) {
    expect(
        wrong_frames(behind, size),
        Expected::contract(
            "every glyph of every frame is there, and that of its own screen",
            Vec::new(),
        ),
    );
}

#[test]
fn no_frame_shows_a_wrong_glyph_while_the_settings_open_and_close_over_the_menu() {
    expect_whole_frames(Behind::Menu, [1280, 720]);
}

#[test]
fn no_frame_shows_a_wrong_glyph_while_the_settings_open_and_close_over_a_match() {
    expect_whole_frames(Behind::Match, [1280, 720]);
}

#[test]
fn no_frame_shows_a_wrong_glyph_when_large_letters_fill_the_atlas_over_the_menu() {
    expect_whole_frames(Behind::Menu, [2560, 1440]);
}

#[test]
fn no_frame_shows_a_wrong_glyph_when_large_letters_fill_the_atlas_over_a_match() {
    expect_whole_frames(Behind::Match, [2560, 1440]);
}

#[test]
fn no_letter_is_a_box_when_the_settings_open_before_their_fonts_are_there() {
    let boxed = [Behind::Menu, Behind::Match].map(boxed_frames_after_a_cold_start);
    expect(
        boxed,
        Expected::contract("no letter is ever drawn as a box", [Vec::new(), Vec::new()]),
    );
}

/// How much two parts of a picture look alike, whatever their brightness and contrast: 1 when they do.
fn likeness(a: &[f32], b: &[f32]) -> f32 {
    let mean = |values: &[f32]| values.iter().sum::<f32>() / values.len() as f32;
    let [mean_a, mean_b] = [mean(a), mean(b)];
    let [mut both, mut only_a, mut only_b] = [0.0_f32; 3];
    for (a, b) in a.iter().zip(b) {
        let [a, b] = [a - mean_a, b - mean_b];
        both += a * b;
        only_a += a * a;
        only_b += b * b;
    }
    both / (only_a * only_b).sqrt().max(f32::EPSILON)
}

/// A part of a picture, so many pixels wide, seen through a Gaussian blur, without `edge` pixels of
/// its sides.
fn blurred(pixels: &[f32], width: usize, sigma: f32, edge: usize) -> Vec<f32> {
    let height = pixels.len() / width;
    let reach = if sigma > 0.0 { edge as i32 } else { 0 };
    let spread = (2.0 * sigma * sigma).max(1e-6);
    let weigh = |step: i32| libm::expf(-(step * step) as f32 / spread);
    let weights: Vec<f32> = (-reach..=reach).map(weigh).collect();
    let total: f32 = weights.iter().sum();
    let along = |pixels: &[f32], at: usize, stride: usize| {
        let first = at - reach as usize * stride;
        let near = weights.iter().enumerate();
        near.map(|(i, weight)| weight * pixels[first + i * stride])
            .sum::<f32>()
            / total
    };
    let mut across = vec![0.0; pixels.len()];
    for y in 0..height {
        for x in edge..width - edge {
            across[y * width + x] = along(pixels, y * width + x, 1);
        }
    }
    let inner = |at: usize, side: usize| (edge..side - edge).contains(&at);
    let places =
        (0..pixels.len()).filter(|at| inner(at % width, width) && inner(at / width, height));
    places.map(|at| along(&across, at, width)).collect()
}

/// What stands out from its surroundings in a part of the screen seen from so far away that it is
/// `size` as large: letters do, what is out of focus behind them does not.
fn outlines(picture: &[f32], width: usize, size: f32, [x, y, w, h]: [usize; 4]) -> Vec<f32> {
    const NEAR: isize = 3;
    let middle = [width as f32, (picture.len() / width) as f32].map(|side| side / 2.0);
    let at = |x: isize, y: isize| {
        let [x, y] = [(x as f32, middle[0]), (y as f32, middle[1])]
            .map(|(at, middle)| (at + 0.5 - middle) / size + middle - 0.5);
        let [left, top] = [x, y].map(|at| at as usize);
        let [across, down] = [x - left as f32, y - top as f32];
        let row = |y: usize| {
            let row = &picture[y * width + left..][..2];
            row[0] + (row[1] - row[0]) * across
        };
        row(top) + (row(top + 1) - row(top)) * down
    };
    let places = (0..w * h).map(|i| [(x + i % w) as isize, (y + i / w) as isize]);
    places
        .map(|[x, y]| {
            let near = [(-NEAR, 0), (NEAR, 0), (0, -NEAR), (0, NEAR)];
            let around = near.map(|(dx, dy)| at(x + dx, y + dy));
            at(x, y) - around.iter().sum::<f32>() / 4.0
        })
        .collect()
}

/// The window goes away as a whole: its letters stay whole while they get fainter and smaller, until
/// after a quarter of a second nothing of them is left.
#[test]
fn the_letters_of_the_settings_stay_whole_while_the_window_fades() {
    const SIZE: [u32; 2] = [1920, 1080];
    /// The right column of keys, behind which the menu is empty.
    const KEYS: [usize; 4] = [1130, 440, 360, 200];
    const LEAVES: usize = 15;
    let _gpu = super::gpu_permit();
    let mut screen = screen(SIZE);
    for _ in 0..60 {
        screen.settle();
    }
    screen.presenter.open_settings(true);
    for _ in 0..FRAMES {
        screen.settle();
    }
    let everything = [0, 0, SIZE[0] as usize, SIZE[1] as usize];
    let open = screen.brightness(everything);
    // The window ends forty pixels further than it was from an eye a thousand pixels away.
    let sizes = (0..=80).map(|step| 1.0 - 0.0005 * step as f32);
    let sizes: Vec<_> = sizes
        .map(|size| outlines(&open, SIZE[0] as usize, size, KEYS))
        .collect();
    screen.presenter.open_settings(false);
    let mut broken = Vec::new();
    let mut strengths = Vec::new();
    for frame in 0..=LEAVES {
        screen.settle();
        let shown = outlines(&screen.brightness(everything), SIZE[0] as usize, 1.0, KEYS);
        let best = sizes
            .iter()
            .map(|size| (likeness(&shown, size), size))
            .max_by(|(a, _), (b, _)| a.total_cmp(b));
        let (alike, size) = best.expect("sizes to compare with");
        let product = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
        let strength = product(&shown, size) / product(size, size);
        strengths.push(strength);
        let boxes = screen.boxes();
        if boxes > 0 || (strength > 0.1 && alike < 0.8) {
            broken.push((frame, boxes, (alike * 1000.0) as u32));
        }
    }
    expect(
        broken,
        Expected::contract("whole letters in every frame", Vec::new()),
    );
    // From frame to frame letters land differently on the pixels, which counts more than one step.
    let brighter = strengths.windows(4).position(|near| near[3] >= near[0]);
    expect(
        brighter,
        Expected::contract("no frame is as strong as the third before it", None),
    );
    expect(
        [0, LEAVES / 2, LEAVES].map(|frame| (strengths[frame] * 4.0).round() as i32),
        Expected::contract("strong, about half as strong, gone", [3, 2, 0]),
    );
}

/// Once the settings are gone, the menu behind them still turns from blurred to sharp. On the way it
/// must look like itself out of focus. Drawn too coarsely, its small letters are blocks.
#[test]
fn the_letters_of_the_menu_never_turn_into_blocks_while_the_settings_close() {
    /// The blur reaches three times its deviation, which is no more than six pixels.
    const EDGE: usize = 18;
    let _gpu = super::gpu_permit();
    let mut screen = screen([1920, 1080]);
    for _ in 0..60 {
        screen.settle();
    }
    let ui = screen.ui();
    let panels = ui.descendants(ui.root()).expect("the menu").iter();
    let mut shown = panels.filter(|panel| panel.geometry.visible);
    let summary = shown.find(|panel| panel.name.as_deref() == Some("QueueSummary"));
    let bounds = summary.expect("a queue has a summary").geometry.bounds();
    let [x, y, width, height] = ui
        .viewport()
        .physical(bounds)
        .map(|edge| edge.raw() as usize / 64);
    let part = [x - EDGE, y - EDGE, width + 2 * EDGE, height + 2 * EDGE];
    let sharp = screen.brightness(part);
    let softer = (0..=24).map(|step| blurred(&sharp, part[2], step as f32 / 4.0, EDGE));
    let softer: Vec<_> = softer.collect();
    screen.presenter.open_settings(true);
    for _ in 0..FRAMES {
        screen.settle();
    }
    screen.save("settings");
    screen.presenter.open_settings(false);
    let mut blocks = Vec::new();
    let mut fading = 0;
    for frame in 0..FRAMES {
        screen.settle();
        screen.save(&format!("settings_close_{frame:02}"));
        if screen.presenter.fading_ui().is_some() {
            fading += 1;
            continue;
        }
        let shown = screen.brightness([x, y, width, height]);
        let likeness = softer.iter().map(|softer| likeness(&shown, softer));
        let best = likeness.fold(0.0, f32::max);
        if best < 0.94 {
            blocks.push((frame, (best * 1000.0) as u32));
        }
    }
    expect(
        blocks,
        Expected::contract("every frame shows the letters, only softer", Vec::new()),
    );
    expect(
        fading < FRAMES / 2,
        Expected::contract("the window is gone long before the last frame", true),
    );
}
