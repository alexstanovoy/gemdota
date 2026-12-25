//! A scene whose model is turned by hand, as `allowrotation` lets it. The rates are those of the
//! `sf_loadout_rotate_*` variables of build 7029.
use crate::{LayoutUnit, PanelId, Ui, UiTime, geometry::div_round};

/// 1/65536 of a degree, counterclockwise as seen from above.
type Angle = i64;

const DEGREE: Angle = 1 << 16;
/// How far the model turns for each pixel of the page the pointer goes to the right.
const TURN_PER_PIXEL: Angle = DEGREE / 2;
/// How fast one step of the wheel has it spin, in a frame.
const SPIN_PER_STEP: Angle = 6 * DEGREE;
/// By how much it spins slower in each frame.
const SPIN_LOSS: Angle = DEGREE * 19 / 100;
/// The game has no such limit, but ten steps of the wheel already turn the model 26 times around.
const SPIN_MAX: Angle = 60 * DEGREE;
/// In every frame it comes nearer to where it is turned to, by 8 parts in as many as there are
/// frames in a second.
const APPROACH: Angle = 8;
const FRAMES_PER_SECOND: u64 = 60;
/// What cannot be seen anymore ends the approach, which has no end of its own.
const CLOSE_ENOUGH: Angle = DEGREE / 64;
/// Any spin is over by then, and all of the approach after it.
const MAX_FRAMES: u64 = 512;

const _: () = assert!(SPIN_MAX / SPIN_LOSS < 320);

/// How a scene is turned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Turntable {
    /// Whose model it was that was turned.
    unit: Option<String>,
    wanted: Angle,
    shown: Angle,
    spin: Angle,
}

/// The pointer holds a scene, whose model turns with it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Hold {
    scene: usize,
    x: LayoutUnit,
}

impl Turntable {
    /// How far the model is turned, in 1/64 of a degree, within a full circle.
    pub(crate) fn yaw_q6(&self) -> i32 {
        div_round(self.shown, DEGREE / 64).rem_euclid(360 * 64)
    }

    /// Another model stands as it was made to, however the one before was turned.
    fn stand(&mut self, unit: &str) {
        if self.unit.as_deref() != Some(unit) {
            *self = Self {
                unit: Some(unit.to_owned()),
                ..Self::default()
            };
        }
    }

    fn drag(&mut self, by: LayoutUnit) {
        self.spin = 0;
        self.wanted +=
            Angle::from(by.raw()) * TURN_PER_PIXEL / Angle::from(LayoutUnit::px(1).raw());
    }

    fn push(&mut self, steps: i32) {
        let spin = self.spin + Angle::from(steps) * SPIN_PER_STEP;
        self.spin = spin.clamp(-SPIN_MAX, SPIN_MAX);
    }

    fn rests(&self) -> bool {
        self.spin == 0 && self.shown == self.wanted
    }

    fn step(&mut self) {
        let loss = SPIN_LOSS.min(self.spin.abs());
        self.spin -= self.spin.signum() * loss;
        self.wanted += self.spin;
        let left = self.wanted - self.shown;
        if self.spin == 0 && left.abs() < CLOSE_ENOUGH {
            self.shown = self.wanted;
        } else {
            self.shown += left * APPROACH / FRAMES_PER_SECOND as Angle;
        }
    }
}

/// How many frames of the game begin between two instants, however many are drawn here.
fn frames_between(before: UiTime, now: UiTime) -> u64 {
    let frame = |at: UiTime| {
        let seconds = at.as_micros() / 1_000_000;
        let micros = at.as_micros() % 1_000_000;
        seconds * FRAMES_PER_SECOND + micros * FRAMES_PER_SECOND / 1_000_000
    };
    frame(now).saturating_sub(frame(before))
}

impl Ui {
    /// The unit that stands in a scene from now on.
    pub(crate) fn stand_on_turntable(&mut self, scene: usize, unit: &str) {
        if let Some(turntable) = &mut self.rows[scene].turntable {
            turntable.stand(unit);
        }
    }

    pub(crate) fn turn_scenes(&mut self, before: UiTime) {
        let frames = frames_between(before, self.time).min(MAX_FRAMES);
        for &scene in &self.turntables {
            let row = &mut self.rows[scene];
            let Some(turntable) = &mut row.turntable else {
                continue;
            };
            let yaw = turntable.yaw_q6();
            for _ in 0..frames {
                if turntable.rests() {
                    break;
                }
                turntable.step();
            }
            if turntable.yaw_q6() != yaw {
                self.changed.push(row.id);
            }
        }
    }

    /// The scene that is turned from where the pointer is over `hit`. A scene that lets the pointer
    /// through leaves it to the panel that takes it, such as the page around it.
    fn turned_from(&self, hit: PanelId) -> Option<usize> {
        self.turntables.iter().copied().find(|&scene| {
            let mut holder = Some(scene);
            while let Some(panel) = holder.filter(|&panel| !self.nodes[panel].hit) {
                holder = self.rows[panel].parent.map(PanelId::index);
            }
            let is_around = |panel: usize| (panel..self.nodes[panel].end).contains(&hit.index());
            self.rows[scene].geometry.visible && holder.is_some_and(is_around)
        })
    }

    /// Takes hold of the scene that is turned from over `hit`, where no control is.
    pub(crate) fn hold_scene(&self, hit: PanelId, x: LayoutUnit) -> Option<Hold> {
        self.turned_from(hit).map(|scene| Hold { scene, x })
    }

    pub(crate) fn turn_held_scene(&mut self, hold: &mut Hold, x: LayoutUnit) {
        if let Some(turntable) = &mut self.rows[hold.scene].turntable
            && x != hold.x
        {
            turntable.drag(x - hold.x);
            hold.x = x;
        }
    }

    /// Has the scene spin that is turned from over `hit`. Whether there is one.
    pub(crate) fn spin_scene(&mut self, hit: PanelId, steps: i32) -> bool {
        let scene = self.turned_from(hit);
        let turntable = scene.and_then(|scene| self.rows[scene].turntable.as_mut());
        let Some(turntable) = turntable else {
            return false;
        };
        turntable.push(steps);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DocumentId, Pointer, PointerEvent, Viewport, input::ActionId};
    use heatel::panorama::{Attribute, Layout, Panel as Xml, StyleInclude, parse_css};

    fn panel(id: &str, attributes: &[(&str, &str)], children: Vec<Xml>) -> Xml {
        let attribute = |&(name, value): &(&str, &str)| Attribute {
            name: name.into(),
            value: value.into(),
        };
        Xml {
            kind: "Panel".into(),
            id: Some(id.into()),
            attributes: attributes.iter().map(attribute).collect(),
            children,
            ..Xml::default()
        }
    }

    /// A page of 800 by 600 pixels with a scene that lets the pointer through, as the loadout has it,
    /// and a button over it. Beside the page there is a menu.
    struct Stage {
        ui: Ui,
        now: u64,
        scene: PanelId,
    }

    impl Stage {
        fn new() -> Self {
            const CSS: &str = "
                #Root { width: 1280px; height: 720px; }
                #Page { width: 800px; height: 600px; }
                #Scene { width: 100%; height: 100%; }
                #Button, #Words { width: 100px; height: 50px; }
                #Words { x: 200px; }
                #Menu { x: 900px; width: 200px; height: 200px; }
            ";
            let through = [("hittest", "false"), ("allowrotation", "true")];
            let over = vec![panel("Button", &[], vec![]), panel("Words", &[], vec![])];
            let page = vec![panel("Scene", &through, vec![]), panel("Over", &[], over)];
            let root = vec![panel("Page", &[], page), panel("Menu", &[], vec![])];
            let layout = Layout {
                styles: vec![StyleInclude {
                    path: "a.css".into(),
                }],
                root: Some(panel("Root", &[], root)),
                ..Layout::default()
            };
            let document = DocumentId::new(9).expect("a document");
            let viewport = Viewport::new(1920, 1080).expect("a viewport");
            let sheet = parse_css(CSS).expect("a style sheet");
            let mut ui = Ui::from_styles(document, viewport, layout, |_| Ok(sheet.clone()))
                .expect("a page with a scene");
            let button = ui.resolve(ui.root(), "Button").expect("the button");
            ui.bind_action(button, Some(ActionId::new(1, 0)))
                .expect("a button that does something");
            let scene = ui.resolve(ui.root(), "Scene").expect("the scene");
            ui.set_scene_unit(scene, Some("one_hero"))
                .expect("a hero in it");
            ui.flush();
            Self { ui, now: 0, scene }
        }

        fn send(&mut self, event: fn([LayoutUnit; 2]) -> PointerEvent, [x, y]: [i32; 2]) {
            let point = [LayoutUnit::px(x), LayoutUnit::px(y)];
            let at = UiTime::from_micros(self.now);
            let taken = self.ui.pointer(at, Pointer::Mouse, event(point));
            taken.expect("a movement of the hand");
        }

        fn wait(&mut self, micros: u64, frame: u64) {
            let end = self.now + micros;
            while self.now < end {
                self.now = (self.now + frame).min(end);
                let shown = self.ui.present(UiTime::from_micros(self.now));
                shown.expect("a frame");
            }
        }

        fn drag(&mut self, from: [i32; 2], by: [i32; 2]) {
            self.send(PointerEvent::Down, from);
            let end = [from[0] + by[0], from[1] + by[1]];
            self.send(PointerEvent::Move, end);
            self.send(PointerEvent::Up, end);
            // Whoever has let go turns nothing any more.
            self.send(PointerEvent::Move, [end[0] + 300, end[1]]);
        }

        /// How far the model is turned, in 1/64 of a degree.
        fn yaw(&self) -> i32 {
            let scene = self.ui.panel(self.scene).expect("the scene");
            let turntable = scene.turntable.as_ref().expect("it can be turned");
            turntable.yaw_q6()
        }

        fn stand(&mut self, unit: &str) {
            self.ui.set_scene_unit(self.scene, None).expect("nobody");
            let stands = self.ui.set_scene_unit(self.scene, Some(unit));
            stands.expect("a hero in the scene");
        }
    }

    const FREE: [i32; 2] = [400, 300];
    const FRAME: u64 = 16_667;
    const A_WHILE: u64 = 3_000_000;

    #[test]
    fn the_model_turns_half_a_degree_for_each_pixel_the_pointer_goes_to_the_side() {
        let turned = [[100, 0], [-100, 0], [400, 0], [0, 200], [720, 40]].map(|by| {
            let mut stage = Stage::new();
            stage.drag(FREE, by);
            stage.wait(A_WHILE, FRAME);
            stage.yaw()
        });
        assert_eq!(turned, [50, 310, 200, 0, 0].map(|degrees| 64 * degrees));
    }

    /// As in the films of the game: 13% of what is left in each frame, so that half of the way is behind
    /// it after five.
    #[test]
    fn the_model_follows_the_hand_a_little_later() {
        let mut stage = Stage::new();
        stage.drag(FREE, [100, 0]);
        let way = [(); 6].map(|()| {
            stage.wait(FRAME, FRAME);
            stage.yaw()
        });
        let wanted: [i32; 6] = [427, 796, 1117, 1395, 1635, 1844];
        let is_near = |(ours, wanted): (&i32, i32)| ours.abs_diff(wanted) <= 2;
        assert!(way.iter().zip(wanted).all(is_near), "{way:?}");
    }

    #[test]
    fn a_step_of_the_wheel_spins_the_model_a_quarter_around_and_one_back_brings_it_back() {
        let mut stage = Stage::new();
        stage.send(PointerEvent::Move, FREE);
        assert!(stage.ui.wheel(-1));
        stage.wait(A_WHILE, FRAME);
        // 91.76 degrees to the left.
        let down = stage.yaw();
        assert!((360 * 64 - down).abs_diff(5873) <= 6, "{down}");
        assert!(stage.ui.wheel(1));
        stage.wait(A_WHILE, FRAME);
        assert!(stage.yaw().min(360 * 64 - stage.yaw()) <= 6);
    }

    #[test]
    fn the_model_is_as_far_after_a_second_however_many_frames_are_drawn() {
        let turned = [4_167, 6_944, 16_667, 100_000, 1_000_000].map(|frame| {
            let mut stage = Stage::new();
            stage.send(PointerEvent::Move, FREE);
            assert!(stage.ui.wheel(2));
            stage.wait(1_000_000, frame);
            stage.yaw()
        });
        assert_eq!(turned, [turned[0]; 5]);
        assert!(turned[0] > 0);
    }

    #[test]
    fn a_wheel_that_is_turned_and_turned_comes_to_rest_all_the_same() {
        let mut stage = Stage::new();
        stage.send(PointerEvent::Move, FREE);
        for _ in 0..50 {
            assert!(stage.ui.wheel(100));
        }
        stage.wait(10_000_000, 10_000_000);
        let scene = stage.ui.panel(stage.scene).expect("the scene");
        assert!(scene.turntable.as_ref().is_some_and(Turntable::rests));
    }

    #[test]
    fn a_hold_stops_the_spin() {
        let mut stage = Stage::new();
        stage.send(PointerEvent::Move, FREE);
        assert!(stage.ui.wheel(1));
        stage.wait(FRAME, FRAME);
        stage.drag(FREE, [2, 0]);
        stage.wait(A_WHILE, FRAME);
        // One frame of the spin, 5.81 degrees, and one for the two pixels.
        assert!(stage.yaw().abs_diff(436) <= 2, "{}", stage.yaw());
    }

    /// The game turns the hero also from the words over the scene, which do nothing when they are
    /// pressed.
    #[test]
    fn only_what_does_nothing_when_pressed_lets_the_scene_be_turned() {
        let turned = [[210, 10], [10, 10], [950, 50]].map(|from| {
            let mut stage = Stage::new();
            stage.drag(from, [100, 0]);
            stage.wait(A_WHILE, FRAME);
            stage.yaw()
        });
        assert_eq!(turned, [50 * 64, 0, 0], "words, a button, a menu beside");
    }

    #[test]
    fn a_scene_that_is_not_shown_is_not_turned() {
        let mut stage = Stage::new();
        let visible = stage.ui.set_visible(stage.scene, false);
        visible.expect("a scene to hide");
        stage.drag(FREE, [100, 0]);
        stage.send(PointerEvent::Move, FREE);
        assert!(!stage.ui.wheel(1));
        stage.wait(A_WHILE, FRAME);
        assert_eq!(stage.yaw(), 0);
    }

    #[test]
    fn another_model_stands_as_it_was_made_and_the_same_one_as_it_was_left() {
        let mut stage = Stage::new();
        stage.drag(FREE, [100, 0]);
        stage.wait(A_WHILE, FRAME);
        stage.stand("one_hero");
        let same = stage.yaw();
        stage.stand("another_hero");
        let other = stage.yaw();
        stage.stand("one_hero");
        assert_eq!([same, other, stage.yaw()], [50 * 64, 0, 0]);
    }

    #[test]
    fn a_turned_scene_says_so_to_whoever_draws_it() {
        let mut stage = Stage::new();
        stage.ui.flush();
        let before = stage.ui.revision;
        stage.wait(A_WHILE, FRAME);
        assert_eq!(stage.ui.revision, before, "nothing moves");
        stage.drag(FREE, [100, 0]);
        let before = stage.ui.revision;
        stage.wait(5 * FRAME, FRAME);
        assert_eq!(stage.ui.revision, before + 5, "a frame at a time");
    }
}
