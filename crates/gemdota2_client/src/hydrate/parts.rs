//! What the systems of a compiled particle tree draw, and with what.

use super::{
    ModelSlots, ParticleModel, particle_texture, projected_renderer_sprite, renderer_models,
    renderer_sprite,
};
use gemdota2_assets::{Assets, Link, Material, Pack, Texture, texture::Class};
use gemdota2_draw::SpriteDraw;
use gemdota2_particles::{
    Renderer,
    bridge::{AssetId, SystemDefinition},
};
use heatel::particle as source;
use std::{iter, sync::Arc};

/// A compiled particle tree and everything it draws.
#[derive(Clone, Debug)]
pub struct ParticleTree {
    pub definition: Arc<SystemDefinition>,
    /// In order of system, then renderer.
    pub sprites: Arc<[SystemSprite]>,
    /// The models its particles draw.
    pub models: Arc<[(ModelSlots, ParticleModel)]>,
    /// Materials used by `C_OP_RenderBlobs` metaball renderers.
    pub blob_materials: Arc<[(AssetId, Link<Material>)]>,
    /// What its status effects paint their bearer with.
    pub paints: Arc<[SystemPaint]>,
}

/// A status effect of a tree and the pictures it paints with. How it does is up to its particle.
#[derive(Clone, Copy, Debug)]
pub struct SystemPaint {
    /// The system's place in the tree's preorder.
    pub system: u32,
    /// The renderer's place in its system's declaration.
    pub renderer: u32,
    /// A table of colours by the colour a body has.
    pub warp: Option<Link<Texture>>,
    /// Laid over the body.
    pub detail: Option<Link<Texture>>,
}

/// One renderer of a tree and the textures it draws with.
#[derive(Clone, Copy, Debug)]
pub struct SystemSprite {
    /// The system's place in the tree's preorder.
    pub system: u32,
    /// The renderer's place in its system's declaration.
    pub renderer: u32,
    pub texture: Link<Texture>,
    pub layer: Option<Link<Texture>>,
    /// The pages are the presenter's to resolve, the count and clock the evaluator's.
    pub draw: SpriteDraw,
}

impl ParticleTree {
    pub(super) fn new(
        definition: Arc<SystemDefinition>,
        class: Class,
        pack: &Pack,
        assets: &Assets,
    ) -> Self {
        let mut parts = Parts {
            class,
            pack,
            assets,
            systems: 0,
            sprites: Vec::new(),
            models: Vec::new(),
            blob_materials: Vec::new(),
            paints: Vec::new(),
        };
        parts.visit(&definition);
        Self {
            definition,
            sprites: parts.sprites.into(),
            models: parts.models.into(),
            blob_materials: parts.blob_materials.into(),
            paints: parts.paints.into(),
        }
    }

    /// Every texture it draws with.
    pub fn textures(&self) -> impl Iterator<Item = Link<Texture>> {
        let sprites = self.sprites.iter();
        sprites.flat_map(|sprite| iter::once(sprite.texture).chain(sprite.layer))
    }

    /// Every picture its status effects paint bodies with.
    pub fn status_pictures(&self) -> impl Iterator<Item = Link<Texture>> {
        let paints = self.paints.iter();
        paints.flat_map(|paint| paint.warp.into_iter().chain(paint.detail))
    }
}

struct Parts<'a> {
    class: Class,
    pack: &'a Pack,
    assets: &'a Assets,
    /// Systems visited so far, which numbers the tree in preorder.
    systems: u32,
    sprites: Vec<SystemSprite>,
    models: Vec<(ModelSlots, ParticleModel)>,
    blob_materials: Vec<(AssetId, Link<Material>)>,
    paints: Vec<SystemPaint>,
}

impl Parts<'_> {
    fn visit(&mut self, definition: &SystemDefinition) {
        let system = self.systems;
        self.systems += 1;
        for stage in &definition.renderers {
            for model in renderer_models(&stage.function, self.class) {
                if !self.models.contains(&model) {
                    self.models.push(model);
                }
            }
            if let (Some(blob), Some(slot)) =
                (&stage.function.blobs, stage.function.blob_material())
                && let Ok(link) = Link::material(&blob.material, self.class)
            {
                let pair = (slot, link);
                if !self.blob_materials.contains(&pair) {
                    self.blob_materials.push(pair);
                }
            }
            if let Some((texture, layer, draw)) = self.sprite(&stage.function) {
                self.sprites.push(SystemSprite {
                    system,
                    renderer: stage.ordinal as u32,
                    texture,
                    layer,
                    draw,
                });
            }
            let ordinal = stage.ordinal as u32;
            let paint = self.paint(&stage.function);
            self.paints.extend(paint.map(|paint| SystemPaint {
                system,
                renderer: ordinal,
                ..paint
            }));
        }
        for child in &definition.children {
            self.visit(&child.definition);
        }
    }

    fn paint(&self, renderer: &Renderer) -> Option<SystemPaint> {
        let source::Renderer::StatusEffect(pictures) = &renderer.class else {
            return None;
        };
        let texture = |path: &Option<String>| particle_texture(path.as_deref()?, self.class);
        Some(SystemPaint {
            system: 0,
            renderer: 0,
            warp: texture(&pictures.texture_color_warp),
            detail: texture(&pictures.texture_detail2),
        })
    }

    fn sprite(
        &self,
        renderer: &Renderer,
    ) -> Option<(Link<Texture>, Option<Link<Texture>>, SpriteDraw)> {
        if let Some(sprite) = renderer_sprite(renderer) {
            let layer = match sprite.layer {
                Some(path) => Some(particle_texture(path, self.class)?),
                None => None,
            };
            return Some((
                particle_texture(sprite.texture, self.class)?,
                layer,
                sprite.draw,
            ));
        }
        let (texture, draw) =
            projected_renderer_sprite(renderer, self.class, self.pack, self.assets)?;
        Some((texture, None, draw))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::{ParticleRenderSink, render_sim_into};
    use gemdota2_particles::{
        ControlPoints, CpuParticleSim, EffectId, GameTime, Start,
        bridge::{self, AssetId, AssetKind, Decoded, Resources},
    };
    use heatel::kv3::{Document, Object, Value};
    use std::collections::BTreeSet;

    const BEAM: &str = "materials/particle/beam.vtex";
    const NOISE: &str = "materials/particle/noise.vtex";

    const CARDS: &str = "C_OP_RenderSprites";

    /// A system of one particle, whose renderer adds a noise to a beam.
    struct NoisyBeam {
        renderer: &'static str,
    }

    impl Resources for NoisyBeam {
        fn system(&self, _: &str) -> Result<Decoded, String> {
            let emitter = Object::from([
                ("_class", Value::from("C_OP_InstantaneousEmitter")),
                ("m_nParticlesToEmit", Value::Int(1)),
            ]);
            let blend = Value::from("SPRITECARD_TEXTURE_BLEND_ADD");
            let textures = Value::Array(vec![
                Object::from([("m_hTexture", Value::from(BEAM))]).into(),
                Object::from([
                    ("m_hTexture", Value::from(NOISE)),
                    ("m_nTextureBlendMode", blend),
                ])
                .into(),
            ]);
            let renderer = Object::from([
                ("_class", Value::from(self.renderer)),
                ("m_vecTexturesInput", textures),
            ]);
            let root = Object::from([
                ("m_flConstantLifespan", Value::Float(10.0)),
                ("m_nBehaviorVersion", Value::Int(12)),
                ("m_Emitters", Value::Array(vec![emitter.into()])),
                ("m_Renderers", Value::Array(vec![renderer.into()])),
            ]);
            let document = Document {
                format: [0; 16],
                root: root.into(),
            };
            Decoded::from_document(document).map_err(|error| error.to_string())
        }

        fn resolve(&self, _: AssetKind, path: &str) -> Option<AssetId> {
            AssetId::new(path.len() as u32)
        }
    }

    /// The textures of what a panel draws of it when its pack has those of `loaded`.
    fn drawn_on_a_panel(
        renderer: &'static str,
        loaded: &[&str],
    ) -> Vec<(Link<Texture>, Option<Link<Texture>>)> {
        let beam = bridge::compile("beam.vpcf", &NoisyBeam { renderer });
        let definition = beam.unwrap().definition;
        let start = Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(1).unwrap(),
            variation: 0,
            held: true,
        };
        let points = ControlPoints::default();
        let mut sim = CpuParticleSim::new(definition, start, &points);
        sim.advance(GameTime::from_micros(100_000), &points)
            .unwrap();
        let loaded: BTreeSet<_> = loaded
            .iter()
            .filter_map(|path| particle_texture(path, Class::Hero))
            .collect();
        let mut draws = Vec::new();
        render_sim_into(
            &sim,
            &loaded,
            &mut ParticleRenderSink {
                state: &mut Default::default(),
                birth_index: &mut Vec::new(),
                rows: &mut Vec::new(),
                draws: &mut draws,
                draws_dropped: &mut 0,
            },
        );
        let textures = draws.iter().map(|draw| (draw.texture, draw.layer));
        textures.collect()
    }

    #[test]
    fn a_panel_draws_a_card_that_has_a_second_texture() {
        let [beam, noise] = [BEAM, NOISE].map(|path| particle_texture(path, Class::Hero).unwrap());
        let drawn = |loaded| drawn_on_a_panel(CARDS, loaded);
        assert_eq!(drawn(&[BEAM, NOISE]), [(beam, Some(noise))]);
        assert_eq!(drawn(&[BEAM]), [(beam, None)]);
    }

    /// The smoke at the eyes of Terrorblade is of trails. A decal needs ground to lie on.
    #[test]
    fn a_panel_draws_trails_and_ropes_but_no_decals() {
        let beam = particle_texture(BEAM, Class::Hero).unwrap();
        let drawn = |renderer| drawn_on_a_panel(renderer, &[BEAM]);
        assert_eq!(drawn("C_OP_RenderTrails"), [(beam, None)]);
        assert_eq!(drawn("C_OP_RenderRopes"), [(beam, None)]);
        assert_eq!(drawn("C_OP_RenderProjected"), []);
    }
}
