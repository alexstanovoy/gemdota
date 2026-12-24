//! The marks that players set on the ground for each other, as the ping wheel of the game has them.
use super::{Install, install::compiled};
use crate::Result;
use gemdota2_assets::PingLook;
use heatel::kv3::Value;

const WHEEL: &str = "scripts/ping_wheel.vdata";

/// Every mark of the wheel, by its number. There are none in an install without a wheel.
pub(super) fn looks(install: &Install) -> Result<Vec<PingLook>> {
    let path = compiled(WHEEL);
    if !install.contains(&path) {
        return Ok(Vec::new());
    }
    install.resource(&path, |wheel| {
        let data = wheel.kv3(b"DATA").transpose()?;
        let marks = data.as_ref().and_then(|data| data.root.as_object());
        let marks = marks.into_iter().flat_map(|marks| marks.iter());
        let mut looks: Vec<_> = marks.filter_map(|(_, mark)| look(mark)).collect();
        looks.sort_by_key(|look| look.number);
        Ok(looks)
    })
}

fn look(mark: &Value) -> Option<PingLook> {
    let shape = mark.get("m_particleInfo")?;
    let size = |name: &str| {
        shape
            .get(name)
            .and_then(Value::as_f64)
            .map(|size| size as f32)
    };
    let colour = mark.get("color")?.as_array()?;
    let mut parts = colour.iter().map(Value::as_i64);
    let mut part = || u8::try_from(parts.next()??).ok();
    let [red, green, blue, opacity] = [part()?, part()?, part()?, part()?];
    Some(PingLook {
        number: u8::try_from(mark.get("nID")?.as_i64()?).ok()?,
        system: mark.get("sParticle")?.as_str()?.to_owned(),
        // One that is not there stands for the colour of whose mark it is.
        colour: (opacity > 0).then_some([red, green, blue]),
        radius: size("m_flRadius")?,
        seconds: size("m_flDuration")?,
        lift: size("m_flVerticalOffset")?,
        lift_over_unit: size("m_flBonusVerticalOffsetFromTargetEntity").unwrap_or(0.0),
    })
}
