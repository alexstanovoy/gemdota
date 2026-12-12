use super::{Install, Plan, catalog::brads, fields::wide};
use crate::{
    Error, Result,
    texture::Class,
    world::{Emitter, Grass, Override, Placement, Point, World},
};
use heatel::{
    Budget,
    world::{GrassFile, PlacementSource, WorldDescriptors},
};

impl Plan {
    /// Import the descriptors once. Use the same model/VMAT tasks for terrain,
    /// overlays, props and active model entities as for animated units.
    pub fn place(&mut self, install: &Install, data: &WorldDescriptors) -> Result<World> {
        let mut placements = Vec::with_capacity(data.geometry.placements.len());
        for prop in &data.geometry.placements {
            let overrides = prop
                .material_overrides
                .iter()
                .map(|slot| {
                    Ok(Override {
                        mesh: index(slot.mesh)?,
                        draw: slot.draw_call.map(index).transpose()?,
                        material: self.material(&slot.material, Class::World)?,
                        tint: slot.linear_tint,
                    })
                })
                .collect::<Result<_>>()?;
            placements.push(Placement {
                model: self.model(&prop.model, Class::World)?,
                transform: prop.transform,
                tint: prop.tint,
                skin: prop.skin.clone(),
                layer: prop.layer.clone(),
                class: prop.classname.clone(),
                draw: prop.draw_call.map(index).transpose()?,
                overrides,
                overlay: matches!(
                    prop.source,
                    PlacementSource::SceneObject { overlay: true, .. }
                ),
            });
        }
        let mut grass = Vec::new();
        for path in data
            .geometry
            .nodes
            .iter()
            .filter_map(|node| node.grass.as_ref())
        {
            let bytes = install.read(path)?;
            let file = GrassFile::read(&bytes, &mut Budget::new(128 << 20))?;
            let materials = file
                .materials
                .iter()
                .map(|slot| {
                    slot.as_ref()
                        .map(|path| self.material(path, Class::World))
                        .transpose()
                })
                .collect::<Result<_>>()?;
            grass.push(Grass {
                tiles: self.map_data(path)?,
                materials,
            });
        }
        let mut particles = Vec::new();
        for entry in &data.particles {
            let [pitch, yaw, roll] = entry.angles;
            particles.push(Emitter {
                effect: self.particle(&entry.effect, Class::World)?,
                start_active: entry.start_active,
                origin: triple(entry.origin)?,
                angles: [
                    brads(pitch as f32)?,
                    brads(yaw as f32)?,
                    brads(roll as f32)?,
                ],
                control: entry
                    .control_point
                    .map(|(index, value)| -> Result<_> {
                        Ok(Point {
                            index,
                            value: triple(value)?,
                        })
                    })
                    .transpose()?,
            });
        }
        let sky = data
            .environment
            .sky
            .as_ref()
            .filter(|path| path.ends_with(".vmat"))
            .map(|path| self.material(path, Class::World))
            .transpose()?;
        Ok(World {
            placements,
            grass,
            particles,
            sky,
        })
    }
}

fn index(n: usize) -> Result<u32> {
    u32::try_from(n).map_err(|_| Error::Limit("world index"))
}
fn triple([x, y, z]: [f64; 3]) -> Result<[i64; 3]> {
    Ok([
        wide(x as f32, 16)?,
        wide(y as f32, 16)?,
        wide(z as f32, 16)?,
    ])
}
