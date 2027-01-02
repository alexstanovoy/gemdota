//! What the tooltips of effects say, against the rules of the simulator and against build 7029.
use super::{
    deterministic_capture::capture_out_dir,
    hud_demo::{hero, item, wait},
    hud_heroes::{demo_of, expect_that, panel, place_of, texts},
    screen::Screen,
};
use dotaoss_core::{Buff, ITEMS, Stat};
use dotaoss_proto::{Cheat, EffectId, EntityId, HeroId, ItemSlot, SlotId, Target, UnitView, Vec2};
use gemdota_engine::api::{
    Action, EffectAuditEntry, Gesture, Input, TickRate, all_effect_audit_entries,
};
use gemdota_testkit::{Client, Expected, Server, expect, panorama as real};
use gemdota_ui::{DocumentId, PanelId, Ratio, SpecialValue, Ui, Viewport};
use heatel::panorama::{Attribute, Layout, Panel, Stylesheet};
use std::collections::BTreeMap;

/// A label that prints a stock text with its numbers, as the tooltip's own does.
struct Printer {
    ui: Ui,
    label: PanelId,
}

impl Printer {
    fn new() -> Self {
        let label = Panel {
            kind: "Label".into(),
            id: Some("Text".into()),
            attributes: vec![Attribute {
                name: "html".into(),
                value: "true".into(),
            }],
            ..Panel::default()
        };
        let root = Panel {
            kind: "Panel".into(),
            children: vec![label],
            ..Panel::default()
        };
        let layout = Layout {
            root: Some(root),
            ..Layout::default()
        };
        let id = DocumentId::new(906).unwrap();
        let size = Viewport::new(1920, 1080).unwrap();
        let mut ui = Ui::from_styles(id, size, layout, |_| Ok(Stylesheet::default())).unwrap();
        ui.set_locale(real::install().locale.clone());
        let label = ui.resolve(ui.root(), "Text").unwrap();
        Self { ui, label }
    }

    fn print(&mut self, entry: &EffectAuditEntry) -> Option<String> {
        let description = entry.description.clone()?;
        let Self { ui, label } = self;
        ui.set_specials(*label, entry.level, entry.specials.clone())
            .unwrap();
        ui.set_token(*label, Some(description)).unwrap();
        ui.flush();
        // The tooltip has all of it in one line, as the game does.
        let text = ui.panel(*label).unwrap().text.as_deref();
        text.map(|text| text.replace('\n', " "))
    }
}

/// What the tooltip of one effect says, with the text of the game that it is made of.
struct Told {
    key: &'static str,
    raw: Option<String>,
    printed: Option<String>,
    specials: Vec<SpecialValue>,
}

const PROPERTY: &str = "MODIFIER_PROPERTY_";

/// Of every effect that a client is told of and that has words.
fn told() -> BTreeMap<EffectId, Told> {
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    Client::step(&mut player, &mut other);
    let now = player.now();
    let frame = player.app().sample(now).unwrap();
    let wearer = frame.hero(SlotId::of::<0>()).unwrap().observation();
    let locale = &real::install().locale;
    let mut printer = Printer::new();
    let entries = all_effect_audit_entries(locale, wearer, TickRate::new(30).unwrap());
    let told = entries.into_iter().map(|entry| {
        let told = Told {
            key: dotaoss_core::effect_def(entry.effect).unwrap().key,
            raw: entry
                .text
                .as_ref()
                .and_then(|key| locale.get(key))
                .map(|raw| raw.replace('\n', " ")),
            printed: printer.print(&entry),
            specials: entry.specials.clone(),
        };
        (entry.effect, told)
    });
    told.collect()
}

impl Told {
    /// The properties that the text names, and the number that stands for each.
    fn numbers(&self) -> Vec<(String, f64)> {
        let (Some(raw), Some(printed)) = (&self.raw, &self.printed) else {
            return Vec::new();
        };
        let mut raw = raw.as_str();
        let mut printed = printed.as_str();
        let mut numbers = Vec::new();
        while let Some(at) = raw.find(PROPERTY) {
            // The words right before the number, without its percent sign and letter.
            let before = &raw[..at - 1];
            let before = before
                .strip_suffix('%')
                .unwrap_or(before)
                .replace("%%", "%");
            let is_break = |c: char| matches!(c, '>' | '\n' | '%') || c.is_ascii_digit();
            let words = before.rsplit(is_break).next().unwrap();
            let start = printed.find(words).unwrap_or_else(|| {
                panic!("{}: {words:?} is not in {printed:?}", self.key);
            });
            printed = &printed[start + words.len()..];
            let is_of_number = |c: char| c.is_ascii_digit() || matches!(c, '-' | '.');
            let number = printed.trim_start_matches('%');
            let end = number.find(|c| !is_of_number(c)).unwrap_or(number.len());
            let number = number[..end].trim_end_matches('.');
            let end = raw[at..].find('%').unwrap();
            let property = raw[at + PROPERTY.len()..at + end].to_owned();
            let number = number.parse().unwrap_or_else(|_| {
                panic!(
                    "{}: {property} is {number:?} in {:?}",
                    self.key, self.printed
                );
            });
            numbers.push((property, number));
            raw = &raw[at + end + 1..];
        }
        numbers
    }
}

impl Told {
    /// The text with these numbers in the places of the properties that it names, one after another.
    fn with_numbers(&self, raw: &str, numbers: &str) -> String {
        let mut numbers = numbers.split(' ');
        let mut text = String::new();
        let mut rest = raw;
        while let Some(start) = rest.find('%') {
            text.push_str(&rest[..start]);
            let name = &rest[start + 1..];
            let end = name.find('%').expect("a percent sign that closes");
            let name = &name[..end];
            rest = &rest[start + end + 2..];
            if name.is_empty() {
                text.push('%');
            } else if name.contains(PROPERTY) {
                text.push_str(numbers.next().expect("a number for each property"));
            } else {
                let special = self.specials.iter().find(|special| *special.name == *name);
                text.push_str(&special.expect("a value of the script").levels[0]);
            }
        }
        text.push_str(rest);
        text.replace("<br>", " ")
    }
}

/// The stat of the simulator that a property is, and how many of it make one.
fn stat_of(property: &str) -> Option<(Stat, f64)> {
    Some(match property {
        "PHYSICAL_ARMOR_BONUS" => (Stat::Armor, 1.0),
        "ATTACKSPEED_BONUS_CONSTANT" => (Stat::AttackSpeed, 1.0),
        "MOVESPEED_BONUS_PERCENTAGE" => (Stat::MovePct, 1.0),
        "MOVESPEED_BONUS_CONSTANT" => (Stat::MoveFlat, 1.0),
        "MAGICAL_RESISTANCE_BONUS" => (Stat::MagicResistPct, 1.0),
        "BASEDAMAGEOUTGOING_PERCENTAGE" => (Stat::DamagePct, 1.0),
        "PREATTACK_BONUS_DAMAGE" => (Stat::Damage, 1.0),
        "HEALTH_REGEN_CONSTANT" => (Stat::HpRegen, 10.0),
        "MANA_REGEN_CONSTANT" => (Stat::ManaRegen, 100.0),
        "EVASION_CONSTANT" => (Stat::EvasionPct, 1.0),
        _ => return None,
    })
}

/// The number that a text has of a change, printed as the letter before the property says.
fn as_printed(raw: &str, property: &str, value: f64) -> f64 {
    let value = value.abs();
    if raw.contains(&format!("%f{PROPERTY}{property}%")) {
        (value * 10.0).round() / 10.0
    } else {
        value.trunc()
    }
}

/// Whatever an item lays on others or on its bearer is told by its row in the rules, and never by what
/// the item gives to who holds it, which is another number for most.
#[test]
fn an_effect_of_an_item_tells_what_its_row_in_the_rules_changes() {
    let told = told();
    let mut checked = 0;
    let mut wrong = Vec::new();
    let mut known = std::collections::BTreeSet::new();
    let ranged_or_not = |buff: Buff, stat| f64::from(buff.get(stat, 1));
    for item in &ITEMS {
        for row in item.modifiers {
            let Some(told) = told.get(&row.effect).filter(|_| known.insert(row.effect)) else {
                continue;
            };
            if dotaoss_core::effect_def(row.effect).unwrap().stat.is_some() {
                continue;
            }
            for (property, number) in told.numbers() {
                let Some((stat, one)) = stat_of(&property) else {
                    continue;
                };
                let value = ranged_or_not(row.buff, stat) / one;
                if value == 0.0 {
                    continue;
                }
                checked += 1;
                let wanted = as_printed(told.raw.as_deref().unwrap(), &property, value);
                if number.abs() != wanted {
                    wrong.push((told.key, property, number, wanted));
                }
            }
        }
    }
    eprintln!("{checked} numbers of effects of items");
    expect(
        (checked >= 15, wrong),
        Expected::contract("each number is that of the row", (true, Vec::new())),
    );
}

/// What build 7029 says, read off its tooltips.
#[test]
fn the_texts_are_word_for_word_those_of_the_game() {
    let told = told();
    let said = |key: &str| {
        let told = told.values().find(|told| told.key == key);
        told.and_then(|told| told.printed.clone())
            .unwrap_or_default()
    };
    let filmed = [
        ("modifier_item_assault_negative_armor", "Armor reduced by 5"),
        (
            "modifier_item_assault_positive",
            "Armor enhanced by 5. Attack speed increased by 30.",
        ),
        (
            "modifier_item_shivas_guard_aura",
            "Attack speed reduced by 40.",
        ),
        (
            "modifier_item_radiance_debuff",
            "Taking 60 damage per second.",
        ),
        (
            "modifier_desolator_buff",
            "Desolator attacks reduced your armor by 6.0.",
        ),
        (
            "modifier_item_mekansm_aura",
            "Provides 2.5 health regeneration.",
        ),
    ];
    let seen = filmed.map(|(key, _)| (key, said(key)));
    let filmed = filmed.map(|(key, text)| (key, text.to_owned()));
    expect(seen, Expected::contract("as filmed", filmed));
    // Its line was cut off by the edge of the picture.
    let vladmir = said("modifier_item_vladmir_aura");
    expect_that(
        &vladmir,
        vladmir.starts_with("Gaining 20% lifesteal, 18% dama")
            && vladmir.ends_with("and 1.0 mana regen."),
        "Vladmir's Offering as filmed",
    );
}

/// Where the rules have no table and no row, the number is the one that the script of the item or
/// ability has for what the text is about, at its first level.
#[test]
fn a_number_that_the_rules_do_not_have_is_that_of_the_script() {
    let told = told();
    let script = [
        (
            "modifier_item_veil_of_discord_debuff",
            "Spell damage taken increased by 8%.",
        ),
        (
            "modifier_item_bloodstone_aura",
            "Spell damage taken increased by 8%.",
        ),
        (
            "modifier_item_mage_slayer_debuff",
            "Dealing 40% less spell damage and taking physical damage over time.",
        ),
        (
            "modifier_item_caduceus_haste",
            "Movement speed increased by 20%.",
        ),
        (
            "modifier_item_swift_blink_buff",
            "Agility increased by 35. Movement speed increased by 40% and hero has phased movement.",
        ),
        (
            "modifier_smoke_of_deceit",
            "Invisible, moving 25% faster, and hidden from the minimap. Attacking or moving within \
             1025 range of an enemy hero or tower will break the invisibility.",
        ),
        (
            "modifier_lion_to_hell_and_back_buff",
            "Gaining 20% debuff duration.",
        ),
        ("modifier_mars_spear_stun", "Stunned for 1.3 seconds."),
        (
            "modifier_spirit_breaker_greater_bash_speed",
            "Greater Bash chance at 17%.",
        ),
        (
            "modifier_brewmaster_storm_wind_walk",
            "Invisible, movement speed increased by 25%.",
        ),
    ];
    let seen = script.map(|(key, _)| {
        let told = told.values().find(|told| told.key == key);
        let printed = told.and_then(|told| told.printed.clone());
        (key, printed.unwrap_or_default())
    });
    let script = script.map(|(key, text)| (key, text.to_owned()));
    expect(seen, Expected::contract("the number of the script", script));
}

/// None is left with an open place. Where a number is not known, the name of the effect stands alone.
#[test]
fn a_text_has_a_number_for_each_change_or_is_not_shown() {
    let told = told();
    let named = |told: &&Told| told.raw.as_ref().is_some_and(|raw| raw.contains(PROPERTY));
    let all = told.values().filter(named).count();
    let shown = told.values().filter(named);
    let shown: Vec<_> = shown.filter_map(|told| told.printed.as_deref()).collect();
    let is_open = |text: &&&str| text.contains('%') && text.contains(PROPERTY);
    let open: Vec<_> = shown.iter().filter(is_open).collect();
    eprintln!("{} of {all} texts with a change are shown", shown.len());
    expect(
        (all >= 440, shown.len() >= 305, open),
        Expected::contract("every number is told", (true, true, Vec::new())),
    );
}

fn select(screen: &mut Screen, id: EntityId) {
    let now = super::screen::at(screen.now);
    let shown = {
        let seen = screen.presenter.match_snapshot(now);
        seen.frame.as_ref().unwrap().presented()
    };
    let taken = screen.presenter.input(now, Input::Select(shown, id));
    taken.expect("select a hero");
    wait(screen, 12);
}

/// Points at the icon of an effect of the selected hero, whose tooltip has the title `name`, and returns
/// the icon and the tooltip.
fn point_at_effect(
    screen: &mut Screen,
    [key, name]: [&str; 2],
    id: HeroId,
    harmful: bool,
) -> [PanelId; 2] {
    let unit = hero(screen, id);
    let def = |id| dotaoss_core::effect_def(id).unwrap();
    let hud = screen.presenter.client().match_hud().unwrap().hud();
    let panels = if harmful {
        hud.debuff_panels()
    } else {
        hud.buff_panels()
    }
    .to_vec();
    let is_there = unit.effects.iter().any(|effect| def(effect.id).key == key);
    expect(
        (key, is_there),
        Expected::contract("the effect is on the hero", (key, true)),
    );
    let shown = panels
        .into_iter()
        .filter(|&id| screen.ui().panel(id).unwrap().geometry.visible);
    let shown: Vec<_> = shown.collect();
    for icon in shown {
        let [x, y, width, height] = place_of(screen.ui(), icon);
        let middle = [(x + width / 2) as u32, (y + height / 2) as u32];
        screen.hand(Gesture::Move, middle);
        wait(screen, 30);
        let ui = screen.ui();
        let tip = panel(ui, &["DOTATooltipBuffWindow"]);
        if ui.panel(tip).unwrap().geometry.visible
            && texts(ui, &["DOTATooltipBuffWindow"])
                .iter()
                .any(|text| text == name)
        {
            return [icon, tip];
        }
    }
    panic!("no icon tells of {name}");
}

/// Filmed at a real cast: a second and a half later the ring had run on, and the time was `4.0s` as before.
#[test]
fn the_time_of_an_effect_is_all_that_it_was_laid_for_while_its_ring_runs_down() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    let item = item("item_disperser");
    screen.act(Action::Setup(Cheat::Item { item }));
    let own = hero(&screen, HeroId::AXE).id;
    screen.act(Action::Use(ItemSlot::of::<0>(), Target::Unit(own)));
    let effect = ["modifier_item_disperser_movespeed_buff", "Dispersed"];
    let [icon, _] = point_at_effect(&mut screen, effect, HeroId::AXE, false);
    let time = |screen: &Screen| {
        let mut lines = texts(screen.ui(), &["DOTATooltipBuffWindow"]).into_iter();
        lines.find(|line| line.starts_with("Duration"))
    };
    // What is left by the ring, in percent, and how many green pixels it has.
    let ring = |screen: &Screen| {
        let ui = screen.ui();
        let ring = ui.resolve(icon, "CircularDuration").unwrap();
        let left = ui.panel(ring).unwrap().value.expect("a ring that runs");
        let colours = screen.colours(place_of(ui, icon));
        let is_green = |[red, green, blue]: &&[u8; 3]| *green > red.max(blue).saturating_add(30);
        (
            left.raw() * 100 / Ratio::ONE.raw(),
            colours.iter().filter(is_green).count(),
        )
    };
    screen.save("effect_time_first");
    let first = (time(&screen), ring(&screen));
    wait(&mut screen, 90);
    screen.save("effect_time_later");
    let later = (time(&screen), ring(&screen));
    let whole = Some("Duration 4.0s".to_owned());
    expect(
        (first.0, later.0),
        Expected::contract(
            "the tooltip has the whole time at both looks",
            (whole.clone(), whole),
        ),
    );
    let ((left, green), (later_left, later_green)) = (first.1, later.1);
    expect_that(
        (left, later_left),
        (left - later_left).abs_diff(37) <= 3,
        "a second and a half of four are gone from the ring",
    );
    expect_that(
        (green, later_green),
        later_green > 0 && later_green * 4 < green * 3,
        "and it is seen to be shorter",
    );
}

/// Verified against Dota 7029: buff/debuff duration rings empty clockwise from 12 o'clock,
/// so at half elapsed time the left half of `#CircularDuration` stays green while the right
/// half is emptied.
#[test]
fn buff_duration_ring_empties_clockwise_from_twelve_oclock() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    let item = item("item_disperser");
    screen.act(Action::Setup(Cheat::Item { item }));
    let own = hero(&screen, HeroId::AXE).id;
    screen.act(Action::Use(ItemSlot::of::<0>(), Target::Unit(own)));
    let effect = ["modifier_item_disperser_movespeed_buff", "Dispersed"];
    let [icon, _] = point_at_effect(&mut screen, effect, HeroId::AXE, false);
    // Move pointer away so tooltip doesn't obscure anything, wait until ~50% duration remains (4s total).
    screen.hand(Gesture::Move, [960, 300]);
    wait(&mut screen, 45);
    let ui = screen.ui();
    let [x, y, width, height] = place_of(ui, icon);
    let half_w = width / 2;
    let is_green = |[red, green, blue]: &&[u8; 3]| *green > red.max(blue).saturating_add(30);
    let left_green = screen
        .colours([x, y, half_w, height])
        .iter()
        .filter(is_green)
        .count();
    let right_green = screen
        .colours([x + half_w, y, width - half_w, height])
        .iter()
        .filter(is_green)
        .count();
    screen.save("buff_ring_cw");
    expect_that(
        (left_green, right_green),
        left_green > 100 && left_green > right_green * 4,
        "at ~50% elapsed the remaining green ring is on the left half (emptied clockwise from 12 o'clock)",
    );
}

/// The hero of the player holds one, and an enemy stands by: the two sides of the aura, each on the
/// hero that has it.
#[test]
fn the_aura_of_an_assault_cuirass_is_told_as_in_the_game() {
    let _gpu = super::gpu_permit();
    for (harmful, key, said) in [
        (
            false,
            "modifier_item_assault_positive",
            [
                "Assault Cuirass",
                "Armor enhanced by 5. Attack speed increased by 30.",
            ],
        ),
        (
            true,
            "modifier_item_assault_negative_armor",
            ["Assault Cuirass", "Armor reduced by 5"],
        ),
    ] {
        let mut screen = demo_of(HeroId::AXE);
        let own = hero(&screen, HeroId::AXE);
        let item = item("item_assault");
        screen.act(Action::Setup(Cheat::Item { item }));
        let wearer = if harmful {
            screen.act(Action::Setup(Cheat::CreateHero {
                hero: HeroId::JUGGERNAUT,
                enemy: true,
                at: own.pos,
            }));
            let foe = hero(&screen, HeroId::JUGGERNAUT).id;
            select(&mut screen, foe);
            HeroId::JUGGERNAUT
        } else {
            HeroId::AXE
        };
        wait(&mut screen, 60);
        let [_, tip] = point_at_effect(&mut screen, [key, said[0]], wearer, harmful);
        screen.save(if harmful {
            "assault_debuff"
        } else {
            "assault_buff"
        });
        let lines = texts(screen.ui(), &["DOTATooltipBuffWindow"]);
        expect_that(
            &lines,
            said.iter()
                .all(|text| lines.iter().any(|line| line == text)),
            "the tooltip has the name and the words of the game",
        );
        expect_that(
            &lines,
            lines
                .iter()
                .any(|line| line.starts_with("Duration 0.") && line.ends_with('s')),
            "and tells for how long an aura lays it each time, as the game does",
        );
        let [_, _, width, _] = place_of(screen.ui(), tip);
        expect_that(
            width,
            width >= 350,
            "it is as wide as the game's, 350 pixels and its arrow",
        );
        // White letters of the name on the dark ground of the game.
        let contents = screen.ui().resolve(tip, "BuffName").unwrap();
        let [x, y, width, height] = place_of(screen.ui(), contents);
        let colours = screen.colours([x, y, width.min(120), height]);
        let light = colours
            .iter()
            .filter(|c| c.iter().all(|&v| v > 200))
            .count();
        let dark = colours.iter().filter(|c| c.iter().all(|&v| v < 70)).count();
        expect_that(
            (light, dark),
            light > 60 && dark > light,
            "a white name on a dark ground",
        );
    }
}

/// The table of the client has the forms by their numbers, which the rules are free to change.
#[test]
fn the_forms_of_effects_have_the_numbers_of_the_rules() {
    use dotaoss_core::heroes::{
        crystal_maiden::stats::BrillianceAuraForm, drow_ranger::stats::PrecisionAuraForm,
        luna::stats::LunarBlessingForm, mirana::stats::MoonlightForm,
        ogre_magi::stats::BloodlustForm,
    };

    const TABLE: &str = include_str!("../../../gemdota_engine/data/effect_forms.tsv");
    let rows = TABLE.lines().filter(|line| !line.starts_with('#'));
    let rows = rows.map(|line| {
        let cells: Vec<_> = line.split('\t').collect();
        let [first, other] = [cells[2], cells[3]].map(|form| form.parse().expect(line));
        (cells[1], [first, other])
    });
    let forms: Vec<(&str, [u8; 2])> = vec![
        (
            "modifier_crystal_maiden_brilliance_aura_effect",
            [BrillianceAuraForm::Near, BrillianceAuraForm::Far].map(u8::from),
        ),
        (
            "modifier_drow_ranger_marksmanship_aura_bonus",
            [PrecisionAuraForm::Owner, PrecisionAuraForm::Ally].map(u8::from),
        ),
        (
            "modifier_luna_lunar_blessing_aura",
            [LunarBlessingForm::Own, LunarBlessingForm::Ally].map(u8::from),
        ),
        (
            "modifier_mirana_moonlight_shadow",
            [MoonlightForm::Own, MoonlightForm::Ally].map(u8::from),
        ),
        (
            "modifier_ogre_magi_bloodlust",
            [BloodlustForm::Own, BloodlustForm::Ally].map(u8::from),
        ),
    ];
    expect(
        rows.collect::<Vec<_>>(),
        Expected::contract("the forms of the rules", forms),
    );
}

/// A demo of a hero with an ally of the last level beside it, who has learned everything.
fn beside_an_ally(own: HeroId, ally: HeroId) -> Screen {
    let mut screen = demo_of(own);
    let at = hero(&screen, own).pos;
    screen.act(Action::Setup(Cheat::CreateHero {
        hero: ally,
        enemy: false,
        at: Vec2::from_ints(at.x.to_int() + 300, at.y.to_int()),
    }));
    wait(&mut screen, 60);
    let id = hero(&screen, ally).id;
    select(&mut screen, id);
    for cheat in [Cheat::Levels { count: 24 }, Cheat::MaxAbilities] {
        screen.act(Action::UnitCheat {
            cheat,
            skip_own_hero: false,
        });
    }
    wait(&mut screen, 60);
    screen
}

/// Puts the hero of the player at a corner of the lane, two thousand from where heroes start and from
/// the fountain.
fn go_far(screen: &mut Screen) {
    let at = dotaoss_core::map_data::DEMO_LANE_CORNERS[0];
    screen.act(Action::Setup(Cheat::Teleport { at }));
    wait(screen, 60);
}

/// What the tooltip of an effect on a hero says that ends with `words`, and the hero as it is then.
fn told_on(
    screen: &mut Screen,
    effect: [&str; 2],
    id: HeroId,
    words: &str,
) -> (Option<String>, UnitView) {
    let unit = hero(screen, id).id;
    select(screen, unit);
    point_at_effect(screen, effect, id, false);
    let mut lines = texts(screen.ui(), &["DOTATooltipBuffWindow"]).into_iter();
    (lines.find(|line| line.ends_with(words)), hero(screen, id))
}

/// She gives three times as much within 1200 of her, where she always is herself.
#[test]
fn the_aura_of_crystal_maiden_is_told_by_how_near_she_is() {
    let _gpu = super::gpu_permit();
    let mut screen = beside_an_ally(HeroId::AXE, HeroId::CRYSTAL_MAIDEN);
    let effect = [
        "modifier_crystal_maiden_brilliance_aura_effect",
        "Arcane Aura",
    ];
    let words = " mana regeneration.";
    let (on_her, _) = told_on(&mut screen, effect, HeroId::CRYSTAL_MAIDEN, words);
    let (near, ally) = told_on(&mut screen, effect, HeroId::AXE, words);
    go_far(&mut screen);
    let (far, ally_far) = told_on(&mut screen, effect, HeroId::AXE, words);
    // The match cuts off the last bits of each share, which no tooltip shows.
    let lost = (ally.mana_regen - ally_far.mana_regen).to_f32();
    let lost = format!("{lost:.1}");
    let adds = |number: &str| Some(format!("Adds {number}{words}"));
    expect(
        ([on_her, near, far], lost),
        Expected::contract(
            "as much as each has of it, and what Axe loses as he goes",
            ([adds("3.0"), adds("3.0"), adds("1.0")], "2.0".to_owned()),
        ),
    );
}

/// An ally who attacks from afar gets the half of what she gives to herself.
#[test]
fn the_aura_of_drow_ranger_is_told_as_the_share_that_each_has_of_it() {
    let _gpu = super::gpu_permit();
    let mut screen = beside_an_ally(HeroId::SNIPER, HeroId::DROW_RANGER);
    let effect = [
        "modifier_drow_ranger_marksmanship_aura_bonus",
        "Precision Aura",
    ];
    let words = " bonus agility.";
    let (on_her, _) = told_on(&mut screen, effect, HeroId::DROW_RANGER, words);
    let (on_ally, ally) = told_on(&mut screen, effect, HeroId::SNIPER, words);
    go_far(&mut screen);
    let without = hero(&screen, HeroId::SNIPER);
    let share = ally.attributes.agility - without.attributes.agility;
    expect_that(
        share,
        share.to_int() > 0,
        "Sniper loses his share as he goes out of her reach",
    );
    let grants = |share: i32| Some(format!("Granting {share}{words}"));
    expect(
        [on_her, on_ally],
        Expected::contract(
            "the whole points that each has of it",
            [grants((share + share).to_int()), grants(share.to_int())],
        ),
    );
}

/// The numbers in the text of each effect as build 7029 printed them on a bare hero of the first level,
/// laid by another of the first level with the first level of the ability or item it is of.
const FILMED: &str = include_str!("effect_texts.tsv");

/// The texts that read otherwise than filmed, with the numbers that they have to have.
const EXPLAINED: [(&str, &str); 24] = [
    // The cast hands its number to the effect. Those filmed were laid without one, and say 0.
    ("modifier_item_bloodslinger_debuff", "15"),
    ("modifier_item_crellas_crozier_movespeed_debuff", "6"),
    ("modifier_item_crellas_crozier_movespeed_buff", "6"),
    ("modifier_luna_moon_glaive_shield", "8"),
    ("modifier_juggernaut_bladeform_linger", "0 1"),
    ("modifier_zuus_static_field_slow", "80"),
    ("modifier_shadow_shaman_chicken_speed", "6"),
    ("modifier_bounty_hunter_wind_walk_slow", "100"),
    ("modifier_viper_poison_attack_slow", "3 4"),
    ("modifier_tusk_tag_team_attack_slow", "15"),
    ("modifier_windrunner_powershot_slow", "22"),
    ("modifier_kunkka_ghost_ship_damage_absorb", "8"),
    ("modifier_shukuchi_slow", "100"),
    ("modifier_templar_assassin_trap_slow", "20"),
    ("modifier_ringmaster_strongman_tonic_buff", "6"),
    ("modifier_visage_grave_chill_buff", "12 40"),
    ("modifier_meepo_geostrike_debuff", "2"),
    ("modifier_nevermore_necromastery", "1"),
    ("modifier_necrolyte_sadist_counter", "3 3"),
    ("modifier_bottle_regeneration", "40 22"),
    ("modifier_item_glimmer_cape_fade", "20"),
    // Filmed for the thirty seconds that it was laid for.
    ("modifier_mars_spear_stun", "1.3"),
    // Filmed on another hero, who gets the half of what Ursa does.
    ("modifier_ursa_enrage", "80 50"),
    // It wears off from the first moment on, and was filmed after that.
    ("modifier_shadow_demon_purge_slow", "100"),
];

/// The texts of effects that the game showed no icon for when they were laid by hand, with the numbers
/// of their scripts.
const UNSEEN: [(&str, &str); 45] = [
    ("modifier_item_assault_positive", "5 30"),
    ("modifier_item_dustofappearance", "20"),
    ("modifier_item_ethereal_blade_ethereal", "30"),
    ("modifier_item_harpoon_slow", "100"),
    ("modifier_item_invisibility_edge_windwalk", "16 175"),
    ("modifier_item_ring_of_basilius_effect", "1.0"),
    ("modifier_orb_of_corrosion_debuff", "18 8 2"),
    ("modifier_sven_warcry_barrier", "5 6"),
    ("modifier_axe_battle_hunger_self_movespeed", "0"),
    ("modifier_axe_culling_blade_permanent", "1.0"),
    ("modifier_earthshaker_enchant_totem_leap", "100"),
    ("modifier_luna_lunar_blessing_aura", "1"),
    ("modifier_juggernaut_bladeform", "0 1"),
    ("modifier_lina_fiery_soul", "7 1"),
    ("modifier_nevermore_presence", "2 4"),
    ("modifier_storm_spirit_electric_rave", "40"),
    ("modifier_phantom_assassin_stiflingdagger", "50"),
    ("modifier_queenofpain_shadow_strike", "25.0"),
    ("modifier_riki_blinkstrike_slow", "100"),
    ("modifier_slark_essence_shift", "3"),
    ("modifier_cold_feet", "4"),
    ("modifier_spirit_breaker_bulldoze_barrier", "8 40"),
    ("modifier_spirit_breaker_greater_bash_speed", "17"),
    ("modifier_rattletrap_junk_mail", "4"),
    ("modifier_bristleback_warpath", "2 12"),
    ("modifier_windrunner_focusfire", "18"),
    ("modifier_troll_warlord_fervor", "15"),
    ("modifier_lycan_summon_wolves_hightail", "100 20"),
    ("modifier_naga_siren_eelskin", "5"),
    ("modifier_necrolyte_reapers_scythe_respawn_time", "1 1"),
    ("modifier_undying_tombstone_zombie_deathlust", "35"),
    ("modifier_oracle_diviners_deck_death", "40"),
    ("modifier_oracle_diviners_deck_the_lovers", "40"),
    ("modifier_oracle_fates_edict_resistance", "100"),
    ("modifier_arc_warden_magnetic_field_attack_speed", "30 100"),
    ("modifier_arc_warden_runic_infusion", "1.5"),
    ("modifier_brewmaster_cinder_brew_ignite", "24"),
    ("modifier_brewmaster_liquid_courage_passive", "10"),
    ("modifier_grimstroke_scepter_buff", "25"),
    ("modifier_mars_arena_of_blood_buff", "0"),
    ("modifier_kez_grappling_claw_slow", "70"),
    ("modifier_largo_song_speed_burst_slowres", "70"),
    ("modifier_necronomicon_archer_aura", "5"),
    ("modifier_necronomicon_archer_purge", "100"),
    ("modifier_ogre_magi_frost_armor", "4"),
];

/// Every text that names a change and is shown at all reads as it was filmed. One that cannot be told
/// right shows the name of the effect alone.
#[test]
fn the_text_of_every_effect_reads_as_filmed_or_is_not_shown() {
    let filmed = FILMED.lines().map(|line| line.split_once('\t').unwrap());
    let mut wanted: BTreeMap<_, _> = filmed.collect();
    let seen = wanted.len();
    wanted.extend(EXPLAINED);
    let explained = wanted.len() - seen;
    wanted.extend(UNSEEN);
    let mut wrong = Vec::new();
    let mut alone = Vec::new();
    let mut shown = 0;
    for told in told().values() {
        let raw = told.raw.as_deref().filter(|raw| raw.contains(PROPERTY));
        let Some(raw) = raw else {
            continue;
        };
        let Some(printed) = &told.printed else {
            alone.push(told.key);
            continue;
        };
        shown += 1;
        let numbers = wanted.remove(told.key);
        let text = numbers.map(|numbers| told.with_numbers(raw, numbers));
        if text.as_ref() != Some(printed) {
            wrong.push((told.key, printed.clone(), text));
        }
    }
    if let Some(out) = capture_out_dir() {
        let line = |told: &Told| {
            let alone = "(the name alone)".to_owned();
            format!("{}\t{}\n", told.key, told.printed.clone().unwrap_or(alone))
        };
        let is_of_change = |told: &&Told| {
            told.raw
                .as_deref()
                .is_some_and(|raw| raw.contains(PROPERTY))
        };
        let lines: String = told().values().filter(is_of_change).map(line).collect();
        std::fs::write(out.join("effect_texts.tsv"), lines).expect("write what they say");
    }
    let left = EXPLAINED.iter().chain(&UNSEEN).map(|row| row.0);
    let left: Vec<_> = left.filter(|key| wanted.contains_key(key)).collect();
    eprintln!(
        "{shown} as in the game, {} by the name alone: {alone:?}",
        alone.len()
    );
    expect(
        (explained, wrong, left),
        Expected::contract("as filmed", (0, Vec::new(), Vec::new())),
    );
}

fn buff_ring_counts(screen: &Screen) -> [usize; 2] {
    let ui = screen.ui();
    let shown: Vec<_> = ui
        .panels()
        .iter()
        .filter(|p| p.kind == "DOTABuff" && ui.is_panel_shown(p.id))
        .collect();
    let red = shown
        .iter()
        .filter(|p| p.classes.iter().any(|c| c == "is_debuff"))
        .count();
    [red, shown.len() - red]
}

#[test]
#[ignore = "red: GD-G05-023: his own Ion Shell is shown in the red ring of a harm"]
fn his_own_ion_shell_is_shown_as_a_boon() {
    use super::duel::{Aim, Duel};
    let mut duel = Duel::against(HeroId::DARK_SEER, HeroId::AXE, [900, 0]);
    let [red_before, green_before] = buff_ring_counts(&duel.screen);
    duel.screen.forget();
    duel.cast("dark_seer_ion_shell", Aim::Own);
    let mut drawn = 0;
    for _ in 0..30 {
        duel.ticks(1);
        drawn = drawn.max(duel.screen.drawn("dark_seer_ion_shell"));
    }
    expect_that(drawn, drawn > 50, "Ion Shell is drawn");
    duel.expect_heard(&[("Hero_Dark_Seer.Ion_Shield_Start", 1)]);
    expect(
        buff_ring_counts(&duel.screen),
        Expected::contract(
            "Ion Shell cast on self appears as a green boon ring",
            [red_before, green_before + 1],
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-030: Weave on himself has the red ring of a harm"]
fn weave_on_himself_is_shown_as_a_boon() {
    use super::duel::{Aim, Duel};
    let mut duel = Duel::against(HeroId::DAZZLE, HeroId::AXE, [900, 0]);
    duel.friend = Some(duel.summon(HeroId::CRYSTAL_MAIDEN, false, [250, 200]));
    duel.ticks(60);
    duel.screen.forget();
    duel.cast("dazzle_shadow_wave", Aim::Friend);
    duel.ticks(25);
    duel.expect_heard(&[("Hero_Dazzle.Shadow_Wave", 1)]);
    expect(
        buff_ring_counts(&duel.screen),
        Expected::contract(
            "Weave on Dazzle himself appears as a green boon ring",
            [0, 1],
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-034: an effect of an item never says that nothing dispels it"]
fn an_effect_of_an_item_that_nothing_dispels_says_so() {
    use super::{
        duel::{Aim, Duel},
        hud_heroes::hover_panel,
    };
    let mut duel = Duel::alone(HeroId::SVEN);
    duel.give("item_crimson_guard");
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("item_crimson_guard", Aim::Nobody);
    duel.ticks(10);
    duel.expect_heard(&[("Item.CrimsonGuard.Cast", 1)]);
    let hud = duel
        .screen
        .presenter
        .client()
        .match_hud()
        .expect("hud")
        .hud();
    let buff_ids: Vec<PanelId> = hud
        .buff_panels()
        .iter()
        .chain(hud.debuff_panels())
        .copied()
        .filter(|&id| duel.screen.ui().panel(id).is_ok_and(|p| p.geometry.visible))
        .collect();
    let mut guard_tip = None;
    for id in buff_ids {
        hover_panel(&mut duel.screen, id);
        let tip = texts(duel.screen.ui(), &["DOTATooltipBuffWindow"])
            .join(" ")
            .to_ascii_lowercase();
        if tip.contains("guard cooldown") {
            guard_tip = Some(tip);
            break;
        }
    }
    let spent = guard_tip.expect("Guard Cooldown buff tooltip is shown on hover");
    expect_that(
        &spent,
        spent.contains("undispellable"),
        "Guard Cooldown buff tooltip says Undispellable",
    );
}

/// Hovering an active hero buff opens its tooltip, keeps the ability icon inside the circular
/// buff frame, and never displays a bogus "999+" stack counter.
#[test]
fn hovering_an_effect_opens_its_tooltip_within_its_ring_without_overflow_badge() {
    use super::{
        duel::{Aim, Duel},
        hud_heroes::{hero as hero_by_slug, hover_panel},
    };
    let mut duel = Duel::alone(hero_by_slug("bristleback"));
    duel.screen.forget();
    duel.cast("bristleback_quill_spray", Aim::Nobody);
    duel.ticks(15);
    duel.cast("bristleback_quill_spray", Aim::Nobody);
    duel.ticks(15);
    let hud = duel
        .screen
        .presenter
        .client()
        .match_hud()
        .expect("hud")
        .hud();
    let visible_buffs: Vec<PanelId> = hud
        .buff_panels()
        .iter()
        .copied()
        .filter(|&id| duel.screen.ui().panel(id).is_ok_and(|p| p.geometry.visible))
        .collect();
    expect_that(
        visible_buffs.len(),
        !visible_buffs.is_empty(),
        "Bristleback gains a visible Warpath buff icon",
    );
    let mut warpath_tip = None;
    let mut icon_inside_ring = false;
    let mut has_overflow_badge = false;
    for id in visible_buffs {
        hover_panel(&mut duel.screen, id);
        let ui = duel.screen.ui();
        let badge_texts = texts(ui, &["buffs"]);
        if badge_texts.iter().any(|t| t.contains("999+")) {
            has_overflow_badge = true;
        }
        let tip = texts(ui, &["DOTATooltipBuffWindow"]);
        if tip
            .iter()
            .any(|t| t.to_ascii_lowercase().contains("warpath"))
        {
            warpath_tip = Some(tip);
            let outer = place_of(ui, id);
            if let Ok(img) = ui.resolve(id, "BuffImage") {
                let inner = place_of(ui, img);
                icon_inside_ring = inner[0] >= outer[0].saturating_sub(2)
                    && inner[1] >= outer[1].saturating_sub(2)
                    && inner[0] + inner[2] <= outer[0] + outer[2] + 2
                    && inner[1] + inner[3] <= outer[1] + outer[3] + 2;
            }
            break;
        }
    }
    expect(
        (
            warpath_tip.as_ref().is_some_and(|t| t.len() >= 2),
            icon_inside_ring,
            has_overflow_badge,
        ),
        Expected::contract(
            "hovering Warpath opens its tooltip, keeps BuffImage within the buff ring, and shows no 999+ badge",
            (true, true, false),
        ),
    );
}

/// Repeated Quill Spray hits fold into a single debuff icon with the exact stack count rather than
/// spawning separate unstacked rows.
#[test]
fn quill_spray_stacks_fold_into_a_single_debuff_icon_with_count() {
    use super::{
        duel::{Aim, Duel},
        hud_heroes::{hero as hero_by_slug, hover_panel},
    };
    let mut duel = Duel::against(hero_by_slug("bristleback"), HeroId::AXE, [250, 0]);
    let foe = duel.foe.expect("enemy Axe");
    duel.screen.forget();
    for _ in 0..3 {
        duel.cast("bristleback_quill_spray", Aim::Nobody);
        duel.ticks(20);
    }
    select(&mut duel.screen, foe);
    let hud = duel
        .screen
        .presenter
        .client()
        .match_hud()
        .expect("hud")
        .hud();
    let visible_debuffs: Vec<PanelId> = hud
        .debuff_panels()
        .iter()
        .copied()
        .filter(|&id| duel.screen.ui().panel(id).is_ok_and(|p| p.geometry.visible))
        .collect();
    let mut quill_icons = Vec::new();
    for id in visible_debuffs {
        hover_panel(&mut duel.screen, id);
        let ui = duel.screen.ui();
        let tip = texts(ui, &["DOTATooltipBuffWindow"])
            .join(" ")
            .to_ascii_lowercase();
        if tip.contains("quill spray") {
            let stack = ui
                .resolve(id, "StackCount")
                .ok()
                .and_then(|s| ui.panel(s).ok())
                .filter(|p| p.geometry.visible)
                .and_then(|p| p.text.as_deref())
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            quill_icons.push(stack);
        }
    }
    expect(
        quill_icons,
        Expected::contract(
            "three Quill Spray hits show as one debuff icon with stack count 3",
            vec!["3".to_owned()],
        ),
    );
}
