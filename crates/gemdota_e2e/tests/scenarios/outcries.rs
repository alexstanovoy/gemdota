//! The number of a critical blow and the word for one that misses, as the effects of the game write
//! them over whom they were struck at, in a fight on the simulation of the demo.
use super::{
    hud_demo::{item, wait},
    hud_gameplay::{beside, find, pixel},
    hud_heroes::{demo_of, expect_that},
    inspection::with_frame,
    screen::{Screen, at},
    squads::{BARE, tap},
};
use dotaoss_proto::{Cheat, EntityId, HeroId, Target, Team, UnitView, Vec2};
use gemdota_engine::api::{Action, Input};
use gemdota_testkit::{Expected, expect};

/// Frames of ten seconds, in which dozens of blows are struck.
const LONG: usize = 600;

/// Where words over a unit are looked for.
struct Look {
    /// How far before the unit and how high over the ground the middle of it is, in units of the world.
    before: i32,
    over: i32,
    /// Half its width and its height, in pixels.
    reach: [usize; 2],
}

/// A hero of the demo and one of the enemy beside them who does not fall.
struct Fight {
    screen: Screen,
    foe: EntityId,
    place: Vec2,
}

impl Fight {
    fn of([hero, foe]: [HeroId; 2], own: &[&str], theirs: &[&str]) -> Self {
        let mut screen = demo_of(hero);
        let origin = with_frame(&screen, |frame| {
            let mut units = frame.units();
            let hero = units.find(|unit| unit.observation().hero == Some(hero));
            hero.expect("the own hero").position()
        });
        screen.act(Action::Setup(Cheat::Levels { count: 24 }));
        screen.act(Action::Setup(Cheat::MaxAbilities));
        for key in own {
            screen.act(Action::Setup(Cheat::Item { item: item(key) }));
        }
        screen.act(Action::Setup(Cheat::CreateHero {
            hero: foe,
            enemy: true,
            at: beside(origin, 180),
        }));
        wait(&mut screen, 20);
        let is_foe = |unit: &UnitView| unit.hero == Some(foe) && unit.team == Team::Dire;
        let (foe, place) = find(&screen, is_foe).expect("the enemy");
        let stamp = with_frame(&screen, |frame| frame.presented());
        let selected = screen
            .presenter
            .input(at(screen.now), Input::Select(stamp, foe));
        selected.expect("select the enemy");
        for cheat in [
            Cheat::Levels { count: 24 },
            Cheat::Invulnerable { on: false },
        ] {
            screen.act(Action::UnitCheat {
                cheat,
                skip_own_hero: false,
            });
        }
        for key in theirs {
            screen.act(Action::UnitCheat {
                cheat: Cheat::Item { item: item(key) },
                skip_own_hero: false,
            });
        }
        screen.presenter.focus_point(at(screen.now), origin);
        wait(&mut screen, 20);
        Self { screen, foe, place }
    }

    /// How many pixels there have the pure red that both words are written in. The bar of an enemy has
    /// it too.
    fn red(&self, look: &Look) -> usize {
        let place = self.place + Vec2::from_ints(0, -look.before);
        let [x, y] = pixel(&self.screen, place, look.over).map(|along| along as usize);
        let [wide, high] = look.reach;
        let colours = self
            .screen
            .colours([x - wide, y.saturating_sub(high), 2 * wide, 2 * high]);
        let is_red = |[red, green, blue]: &[u8; 3]| *red > 200 && *green < 45 && *blue < 45;
        colours.iter().filter(|colour| is_red(colour)).count()
    }

    /// Strikes at the enemy until so much more is red than at some time before, and tells the most that
    /// it ever grew by. A bar that empties only takes from it.
    fn strike(&mut self, look: &Look, wanted: usize) -> usize {
        self.screen.order(Action::Attack(Target::Unit(self.foe)));
        let mut least = self.red(look);
        let mut most_more = 0;
        for _ in 0..LONG {
            self.screen.settle();
            let red = self.red(look);
            least = least.min(red);
            most_more = most_more.max(red - least);
            if most_more > wanted {
                wait(&mut self.screen, 6);
                break;
            }
        }
        most_more
    }
}

#[test]
fn a_critical_blow_writes_its_number_in_red_over_whom_it_struck() {
    /// Of the 500 that three digits and their bolt have.
    const NUMBER: usize = 250;
    let _gpu = super::gpu_permit();
    let heroes = [HeroId::JUGGERNAUT; 2];
    let mut fight = Fight::of(heroes, &["item_greater_crit"], &[]);
    // It rises from here to behind the bar.
    let look = Look {
        before: 20,
        over: 158,
        reach: [70, 22],
    };
    let red = fight.strike(&look, NUMBER);
    fight.screen.save("critical_blow");
    expect_that(red, red > NUMBER, "a red number under the bar of the enemy");
}

/// When the words of critical blows that are in the air were thrown up.
fn words(screen: &Screen) -> Vec<i64> {
    let live = screen.presenter.client().live_effects();
    let words = live.filter(|effect| {
        effect.tree.definition.path.ends_with("/msg_crit.vpcf") && !effect.is_let_go()
    });
    words.map(|effect| effect.start.at.micros()).collect()
}

/// The match stands still behind the menu, so a number that was in the air is not over by the time
/// the menu closes. It would come up once more, from its middle.
#[test]
fn a_number_that_the_menu_covered_does_not_come_up_again_after_it() {
    let _gpu = super::gpu_permit();
    let heroes = [HeroId::JUGGERNAUT; 2];
    let mut fight = Fight::of(heroes, &["item_greater_crit"], &[]);
    let look = Look {
        before: 20,
        over: 158,
        reach: [70, 22],
    };
    fight.strike(&look, 250);
    let screen = &mut fight.screen;
    tap(screen, "F9", BARE);
    wait(screen, 10);
    let paused = words(screen).len();
    let now = at(screen.now);
    screen.presenter.client_mut().open_dashboard_over_match(now);
    wait(screen, 20);
    screen.save("menu_over_a_critical_blow");
    let covered = words(screen).len();
    screen.click(&["ReturnToGameButton"], 20);
    screen.save("critical_blow_after_the_menu");
    expect_that(
        (paused, covered),
        paused > 0 && covered == 0,
        "the number stands in the air in a pause, and the menu covers it",
    );
    expect(
        words(screen).len(),
        Expected::contract("it was seen, and does not come up again", 0),
    );
}

#[test]
fn a_blow_that_misses_writes_so_where_the_game_does() {
    /// Of the 500 that the word and its arc have.
    const WORD: usize = 300;
    let _gpu = super::gpu_permit();
    let evades = ["item_butterfly"; 3];
    let heroes = [HeroId::LINA, HeroId::JUGGERNAUT];
    let mut fight = Fight::of(heroes, &[], &evades);
    // The word stands under the bar, by the point it was filmed at and what its effect adds to that.
    let look = Look {
        before: 64,
        over: 109 + 64 + 15,
        reach: [60, 20],
    };
    let red = fight.strike(&look, WORD);
    fight.screen.save("missed_blow");
    expect_that(red, red > WORD, "the red word under the bar of the enemy");
}
