//! What a face does by itself: the scenes heroes play on their portraits.
use super::{Install, UnitTemplate, install::compiled};
use crate::{Error, Result};
use gemdota2_assets::{Expression, ExpressionControl, ExpressionMove};
use heatel::{Resource, face::Scene};

/// What the face of a unit does. Portraits in `portraits.txt` have a `PortraitPlayIdleExpression` that
/// is off wherever it is written, and the game plays the scene on those too.
pub(super) fn of(install: &Install, unit: &UnitTemplate) -> Result<Option<Expression>> {
    let path = unit.idle_expression.as_deref().map(compiled);
    let Some(path) = path.filter(|path| install.contains(path)) else {
        return Ok(None);
    };
    install.resource(&path, read).map(Some)
}

fn read(scene: &Resource<'_>) -> Result<Expression> {
    let data = scene
        .data()
        .ok_or(Error::Invalid("a scene without data"))??;
    let scene = Scene::read(&data)?;
    let moves = scene.events.into_iter().map(|event| ExpressionMove {
        span: [event.start, event.end],
        ramp: event
            .ramp
            .into_iter()
            .map(|key| [key.x, key.y, key.slope_in, key.slope_out])
            .collect(),
        controls: event
            .tracks
            .into_iter()
            .map(|track| ExpressionControl {
                name: track.name,
                range: [track.min, track.max],
                keys: track.samples.into_iter().map(<[f32; 2]>::from).collect(),
            })
            .collect(),
    });
    Ok(Expression {
        looping: scene.looping.map(<[f32; 2]>::from),
        moves: moves.collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;
    use gemdota2_anim::face::{Scene as AnimScene, SceneControl, SceneMove};
    use heatel::sound::token;
    use std::collections::BTreeMap;

    #[test]
    fn idle_expressions_stay_within_authored_bounds_for_every_hero() {
        let install =
            Install::open(std::env::var_os("DOTA_DIR").expect("DOTA_DIR")).expect("open install");
        let catalog = Catalog::read(&install).expect("read catalog");
        let mut checked = 0usize;
        for unit in catalog.iter().filter(|u| u.hero.is_some()) {
            let Some(expr) = of(&install, unit).expect("cook expression") else {
                continue;
            };
            checked += 1;
            let moves = expr.moves.iter().map(|part| SceneMove {
                span: part.span,
                ramp: &part.ramp,
                controls: part.controls.iter().map(|control| SceneControl {
                    name: &control.name,
                    range: control.range,
                    keys: &control.keys,
                }),
            });
            let scene = AnimScene::new(expr.looping, moves).expect("valid expression scene");

            let mut bounds: BTreeMap<u32, (String, f32, f32)> = BTreeMap::new();
            let mut end_time = 0.0f32;
            for part in &expr.moves {
                end_time = end_time.max(part.span[1]);
                for control in &part.controls {
                    let key = token(&control.name);
                    let [lo_r, hi_r] = control.range;
                    for &[_, raw] in &control.keys {
                        let mapped = lo_r + raw.clamp(0.0, 1.0) * (hi_r - lo_r);
                        bounds
                            .entry(key)
                            .and_modify(|(_, lo, hi)| {
                                *lo = lo.min(mapped);
                                *hi = hi.max(mapped);
                            })
                            .or_insert_with(|| (control.name.clone(), mapped, mapped));
                    }
                }
            }

            let steps = ((end_time * 60.0).ceil() as usize).clamp(60, 2400);
            for step in 0..=steps {
                let t = step as f32 / 60.0;
                scene.play(t, &mut |flex| {
                    let val = flex.value_millionths as f32 / 1e6;
                    if let Some((name, lo, hi)) = bounds.get(&flex.controller) {
                        assert!(
                            val >= lo - 0.005 && val <= hi + 0.005,
                            "{} track `{name}` overshot authored [{lo:.3}, {hi:.3}] at t={t:.2}s: got {val:.3}",
                            unit.name
                        );
                    }
                });
            }
        }
        assert!(
            checked >= 50,
            "expected >=50 hero idle expressions, checked {checked}"
        );
    }
}
