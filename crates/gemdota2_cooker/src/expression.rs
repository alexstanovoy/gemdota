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
