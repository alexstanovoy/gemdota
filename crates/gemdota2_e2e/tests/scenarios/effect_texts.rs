//! What the tooltips of effects say, against the rules of the simulator and against build 7029.
use super::{
    hud_demo::{hero, item, wait},
    hud_heroes::{demo_of, expect_that, panel, place_of, texts},
    screen::Screen,
};
use dotaoss_core::{Buff, ITEMS, Stat};
use dotaoss_proto::{Cheat, EffectId, EntityId, HeroId, SlotId};
use gemdota2_engine::api::{
    Action, EffectAuditEntry, Gesture, Input, TickRate, all_effect_audit_entries,
};
use gemdota2_testkit::{Client, Expected, Server, expect, panorama as real};
use gemdota2_ui::{DocumentId, PanelId, Ui, Viewport};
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
}

const PROPERTY: &str = "MODIFIER_PROPERTY_";

/// Of every effect that a client is told of and that has words.
fn told() -> BTreeMap<EffectId, Told> {
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    Client::step(&mut player, &mut other);
    let now = player.now();
    let frame = player.app().sample(now).unwrap();
    let wearer = frame.hero(SlotId(0)).unwrap().observation();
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
        (checked >= 30, wrong),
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
            "modifier_item_assault_positive_armor",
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
            "modifier_elder_titan_natural_order_magic_resistance",
            "Reducing base magic damage resistance by 40%.",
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

/// No text names a change of nothing, and none is left with an open place.
#[test]
fn a_text_has_a_number_for_each_change_or_is_not_shown() {
    let told = told();
    let named = |told: &&Told| told.raw.as_ref().is_some_and(|raw| raw.contains(PROPERTY));
    let all = told.values().filter(named).count();
    let shown: Vec<_> = told
        .values()
        .filter(named)
        .filter(|t| t.printed.is_some())
        .collect();
    let mut wrong = Vec::new();
    for told in &shown {
        let printed = told.printed.as_deref().unwrap();
        let is_open = printed.contains(PROPERTY);
        if is_open || told.numbers().iter().any(|&(_, number)| number == 0.0) {
            wrong.push((told.key, printed));
        }
    }
    let untold = told.values().filter(named);
    let untold = untold.filter(|told| told.printed.is_none());
    let untold: Vec<_> = untold.map(|told| told.key).collect();
    eprintln!("{} of {all} texts with a change are shown", shown.len());
    eprintln!("the rules have no number for {}", untold.join(", "));
    expect(
        (all >= 440, shown.len() >= 356, wrong),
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

/// Points at the icon of an effect of the selected hero and returns the tooltip.
fn point_at_effect(screen: &mut Screen, key: &str, id: HeroId, harmful: bool) -> PanelId {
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
    let name = "Assault Cuirass";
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
            return tip;
        }
    }
    panic!("no icon tells of {name}");
}

/// The hero of the player holds one, and an enemy stands by: the two sides of the aura, each on the
/// hero that has it.
#[test]
fn the_aura_of_an_assault_cuirass_is_told_as_in_the_game() {
    let _gpu = super::gpu_permit();
    for (harmful, key, said) in [
        (
            false,
            "modifier_item_assault_positive_armor",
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
        let tip = point_at_effect(&mut screen, key, wearer, harmful);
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
            "and tells how long an aura still lasts, as the game does",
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
