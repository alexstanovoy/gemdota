//! A duel in the local demo that is played by hand: every step is what a person does with the
//! keyboard and the mouse, or what the demo tools do for them, and the simulation does the rest.
use super::{advance_ns, sound::Ear};
use crate::{PresentError, Presenter};
use dotaoss_proto::{Cheat, HeroId, SlotId, Target, Team, UnitView, Vec2};
use gemdota2_client::{HostEvent, Modifiers};
use gemdota2_engine::api::{Action, Gesture, Input, Instant};
use gemdota2_ui::Pointer;
use serde::{Deserialize, Serialize};

const TICK_NANOS: u64 = 33_333_334;
/// How high above its foot a unit is clicked, in world units.
const WAIST: i64 = 64;

/// What the pointer is put on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuelPlace {
    Hero,
    Enemy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuelStep {
    /// Let so many ticks go by.
    Wait(u32),
    /// Go on until a number of this kind is on screen, for so many ticks at most.
    Await {
        kind: String,
        #[serde(default)]
        critical: bool,
        ticks: u32,
    },
    /// A tool of the demo that names no unit.
    Cheat(Cheat),
    /// Bring in an enemy this far from the hero.
    Enemy {
        hero: u16,
        beside: [i32; 2],
    },
    /// Leave so many hundredths of its health to whatever stands there.
    Wound {
        place: DuelPlace,
        health: u8,
    },
    Key {
        code: String,
        #[serde(default)]
        alt: bool,
    },
    Point(DuelPlace),
    /// Press and let go the left button where the pointer is.
    Click,
    /// Resolve a UI panel by hierarchical path and click its center with the left button.
    ClickPanel(Vec<String>),
}

impl DuelStep {
    #[must_use]
    pub fn key(code: &str) -> Self {
        Self::Key {
            code: code.to_owned(),
            alt: false,
        }
    }

    #[must_use]
    pub fn click_panel(path: &[&str]) -> Self {
        Self::ClickPanel(path.iter().map(|s| (*s).to_owned()).collect())
    }
}

/// Draws a frame of the match at a moment.
type Draw<'a> = dyn FnMut(&mut Presenter, Instant) -> Result<(), PresentError> + 'a;

pub(super) struct Duel<'a> {
    pub presenter: &'a mut Presenter,
    /// Every tick is drawn, as a client does while a person plays.
    pub draw: &'a mut Draw<'a>,
    pub ear: &'a mut Ear,
    pub at: Instant,
    pub pixel: [u32; 2],
}

fn missing(what: &str) -> PresentError {
    PresentError::Capture(format!("the duel has no {what}"))
}

impl Duel<'_> {
    pub fn play(&mut self, steps: &[DuelStep]) -> Result<(), PresentError> {
        steps.iter().try_for_each(|step| self.step(step))
    }

    fn ticks(&mut self, count: u32) -> Result<(), PresentError> {
        for _ in 0..count {
            self.at = advance_ns(self.at, TICK_NANOS)?;
            (self.draw)(self.presenter, self.at)?;
            self.ear.hear(self.presenter, TICK_NANOS);
        }
        Ok(())
    }

    fn wait_for(&mut self, kind: &str, critical: bool, ticks: u32) -> Result<(), PresentError> {
        for _ in 0..ticks {
            let shown = super::snapshot_floaters(self.presenter.client());
            let wanted = shown
                .iter()
                .any(|number| number.kind == kind && (number.critical || !critical));
            if wanted {
                return Ok(());
            }
            self.ticks(1)?;
        }
        let told = [DuelPlace::Hero, DuelPlace::Enemy].map(|place| match self.unit(place) {
            Ok(unit) => format!(
                "{place:?} at {},{} with {} of {} health",
                unit.pos.x.to_int(),
                unit.pos.y.to_int(),
                unit.hp,
                unit.max_hp
            ),
            Err(error) => error.to_string(),
        });
        Err(missing(&format!("{kind} number: {}", told.join("; "))))
    }

    fn step(&mut self, step: &DuelStep) -> Result<(), PresentError> {
        match step {
            DuelStep::Wait(count) => return self.ticks(*count),
            DuelStep::Await {
                kind,
                critical,
                ticks,
            } => return self.wait_for(kind, *critical, *ticks),
            DuelStep::Cheat(cheat) => self.cheat(*cheat)?,
            DuelStep::Enemy { hero, beside } => {
                let at = self.beside(*beside)?;
                self.cheat(Cheat::CreateHero {
                    hero: HeroId(*hero),
                    enemy: true,
                    at,
                })?;
            }
            DuelStep::Wound { place, health } => self.wound(*place, *health)?,
            DuelStep::Key { code, alt } => self.key(code, *alt)?,
            DuelStep::Point(place) => {
                self.pixel = self.pixel_of(*place)?;
                self.pointer(Gesture::Move)?;
            }
            DuelStep::Click => {
                self.pointer(Gesture::Down)?;
                self.ticks(1)?;
                self.pointer(Gesture::Up)?;
            }
            DuelStep::ClickPanel(path) => {
                let ui = self
                    .presenter
                    .active_ui()
                    .ok_or_else(|| missing("mounted UI"))?;
                self.pixel = super::resolve_panel_point(ui, path, None)?;
                self.pointer(Gesture::Move)?;
                self.ticks(1)?;
                self.pointer(Gesture::Down)?;
                self.ticks(1)?;
                self.pointer(Gesture::Up)?;
            }
        }
        self.ticks(1)
    }

    fn cheat(&mut self, cheat: Cheat) -> Result<(), PresentError> {
        let snap = self.presenter.match_snapshot(self.at);
        let frame = snap.frame.as_ref().ok_or_else(|| missing("picture"))?;
        let stamp = frame.presented();
        let given = Input::Play(stamp, Action::Setup(cheat));
        self.presenter.input(self.at, given)
    }

    fn wound(&mut self, place: DuelPlace, health: u8) -> Result<(), PresentError> {
        let unit = self.unit(place)?;
        self.cheat(Cheat::SetVitals {
            target: Target::Unit(unit.id),
            vitals: dotaoss_proto::CheatVitals::Hp(dotaoss_proto::CheatHp::clamped(
                unit.max_hp * i32::from(health) / 100,
            )),
        })
    }

    fn key(&mut self, code: &str, alt: bool) -> Result<(), PresentError> {
        for down in [true, false] {
            let key = HostEvent::Key {
                code,
                modifiers: Modifiers {
                    alt,
                    ctrl: false,
                    shift: false,
                },
                down,
                repeat: false,
            };
            // The client may turn the order it stands for down, and says so on screen.
            drop(self.presenter.on_event(self.at, key));
        }
        Ok(())
    }

    fn pointer(&mut self, gesture: Gesture) -> Result<(), PresentError> {
        let moved = self
            .presenter
            .on_pointer(self.at, Pointer::Mouse, gesture, self.pixel, false);
        moved.map(drop)
    }

    fn hero(&self) -> Result<UnitView, PresentError> {
        let snap = self.presenter.match_snapshot(self.at);
        let frame = snap.frame.as_ref().ok_or_else(|| missing("picture"))?;
        let hero = frame
            .hero(SlotId::of::<0>())
            .ok_or_else(|| missing("hero"))?;
        Ok(hero.observation().clone())
    }

    fn unit(&self, place: DuelPlace) -> Result<UnitView, PresentError> {
        let hero = self.hero()?;
        if place == DuelPlace::Hero {
            return Ok(hero);
        }
        let snap = self.presenter.match_snapshot(self.at);
        let frame = snap.frame.as_ref().ok_or_else(|| missing("picture"))?;
        let enemies = frame.units().map(|unit| unit.observation());
        let enemies =
            enemies.filter(|unit| unit.team == Team::Dire && unit.hp > 0 && unit.hero.is_some());
        let nearest = enemies.min_by_key(|unit| unit.pos.distance_squared(hero.pos));
        nearest.cloned().ok_or_else(|| missing("enemy"))
    }

    fn beside(&self, [x, y]: [i32; 2]) -> Result<Vec2, PresentError> {
        let at = self.hero()?.pos;
        Ok(Vec2::from_ints(at.x.to_int() + x, at.y.to_int() + y))
    }

    fn pixel_of(&self, place: DuelPlace) -> Result<[u32; 2], PresentError> {
        let at = self.unit(place)?.pos;
        let pixel = self.presenter.client().pixel_of(self.at, at, WAIST);
        pixel.ok_or_else(|| missing("such place on screen"))
    }
}
