//! The camps of neutral units: each a trigger of the map with a box for its body, which build 7029
//! shows while Alt is held and spawns nobody in while somebody is about.
use super::{
    Install,
    fields::{Fields, wide},
    world::entity_vec3,
};
use crate::{Error, Result};
use gemdota2_assets::CampBox;
use heatel::{kv3::Value, world::EntityLump};

const CAMP_NAME: &str = "neutralcamp_";

/// The camps of a map, moved by `sim_offset` to where the match has them.
pub(super) fn camp_boxes(
    install: &Install,
    lumps: &[EntityLump],
    sim_offset: [i32; 2],
) -> Result<Vec<CampBox>> {
    let entities = lumps.iter().flat_map(|lump| &lump.entities);
    let camps = entities.filter(|entity| {
        entity.text("classname") == Some("trigger_multiple")
            && entity
                .text("targetname")
                .is_some_and(|name| name.contains(CAMP_NAME))
    });
    let mut boxes = Vec::new();
    for camp in camps {
        let invalid = || Error::Invalid("camp of neutrals");
        let model = camp.text("model").ok_or_else(invalid)?;
        let origin = entity_vec3(camp, "origin").ok_or_else(invalid)?;
        // A turned box would not lie along the axes. The game has none.
        if entity_vec3(camp, "angles").is_some_and(|angles| angles != [0.0; 3]) {
            return Err(invalid());
        }
        let [low, high] = install.resource(model, body_bounds)?.ok_or_else(invalid)?;
        let place = |corner: [f64; 3]| -> Result<[i32; 2]> {
            let along = |axis: usize| -> Result<i32> {
                let from_origin = wide(corner[axis] as f32, 16)?;
                let place = wide(origin[axis] as f32, 16)? + from_origin + (1 << 15);
                let whole = i32::try_from(place >> 16).map_err(|_| invalid())?;
                Ok(whole + sim_offset[axis])
            };
            Ok([along(0)?, along(1)?])
        };
        boxes.push(CampBox {
            min: place(low)?,
            max: place(high)?,
        });
    }
    boxes.sort_by_key(|camp| camp.min);
    Ok(boxes)
}

/// The corners of the box around the hulls of a model.
fn body_bounds(resource: &heatel::Resource<'_>) -> Result<Option<[[f64; 3]; 2]>> {
    let Some(document) = resource.kv3(b"PHYS").transpose()? else {
        return Ok(None);
    };
    let list = |value: &Value, key| {
        let list = value.get(key).and_then(Value::as_array);
        list.unwrap_or_default().to_vec()
    };
    let parts = list(&document.root, "m_parts").into_iter();
    let hulls = parts.flat_map(|part| {
        let shape = part.get("m_rnShape");
        shape
            .map(|shape| list(shape, "m_hulls"))
            .unwrap_or_default()
    });
    let bounds = hulls.filter_map(|hull| {
        let bounds = hull.get("m_Hull")?.get("m_Bounds")?;
        Some([
            entity_vec3(bounds, "m_vMinBounds")?,
            entity_vec3(bounds, "m_vMaxBounds")?,
        ])
    });
    Ok(bounds.reduce(|[low, high], [other_low, other_high]| {
        [
            [0, 1, 2].map(|axis| low[axis].min(other_low[axis])),
            [0, 1, 2].map(|axis| high[axis].max(other_high[axis])),
        ]
    }))
}
