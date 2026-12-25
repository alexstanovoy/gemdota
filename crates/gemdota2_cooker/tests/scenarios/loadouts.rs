use gemdota2_assets::Tier;
use gemdota2_cooker::Plan;
use heatel_dota::items_game::{default_wearables, read_hero_items};

#[test]
fn all_enabled_default_parts_match_the_stock_item_file_in_order() {
    let install = super::install();
    let units = super::catalog();
    let registry = super::cosmetics();
    let source = read_hero_items(&install.read("scripts/items/items_game.txt").unwrap()).unwrap();
    let mut bad = Vec::new();
    let mut parts = 0;
    for unit in units.iter().filter(|v| v.hero.is_some()) {
        let mut plan = Plan::new(Tier::Bc, 0);
        let appearance = match registry.assemble(install, unit, &[], &mut plan) {
            Ok(value) => value,
            Err(e) => {
                bad.push((&unit.name, e));
                continue;
            }
        };
        let expected = default_wearables(&source, &unit.name)
            .map(|item| item.id.parse::<u32>().unwrap())
            .collect::<Vec<_>>();
        let actual = appearance
            .equipment
            .iter()
            .filter(|e| e.wearable.is_some())
            .map(|e| e.selection.id())
            .collect::<Vec<_>>();
        assert_eq!(actual, expected, "{}", unit.name);
        parts += actual.len();
        plan.appearance(appearance).unwrap();
    }
    assert!(
        bad.is_empty(),
        "{} failures: {:?}",
        bad.len(),
        &bad[..bad.len().min(6)]
    );
    assert_eq!(parts, 580);
}

#[test]
fn every_other_unit_with_a_body_has_a_look() {
    let install = super::install();
    let registry = super::cosmetics();
    let mut bad = Vec::new();
    for unit in super::catalog().iter().filter(|v| v.hero.is_none()) {
        let has_body = |model: &str| install.contains_resource(model);
        if !unit.model.as_deref().is_some_and(has_body) {
            continue;
        }
        let mut plan = Plan::new(Tier::Bc, 0);
        if let Err(error) = registry.assemble(install, unit, &[], &mut plan) {
            bad.push((&unit.name, error));
        }
    }
    assert!(bad.is_empty(), "{} failures: {bad:?}", bad.len());
}
