//! What the systems of a compiled particle tree draw, and with what.

use super::{
    ParticleModel, particle_texture, projected_renderer_sprite, renderer_models, renderer_sprite,
};
use gemdota2_assets::{AssetState, Assets, Link, Pack, SourceParticle, Texture, texture::Class};
use gemdota2_draw::{SpriteDraw, StatusDetail, StatusDraw, overlay::srgb_to_linear};
use gemdota2_particles::{
    Renderer,
    bridge::{AssetId, SystemDefinition},
};
use heatel::{kv3::Value, particle as source};
use std::{iter, sync::Arc};

/// A compiled particle tree and everything it draws.
#[derive(Clone, Debug)]
pub struct ParticleTree {
    pub definition: Arc<SystemDefinition>,
    /// In order of system, then renderer.
    pub sprites: Arc<[SystemSprite]>,
    /// The models its particles draw, by their slot in the tree's asset table.
    pub models: Arc<[(AssetId, ParticleModel)]>,
    /// What its status effects paint their bearer with.
    pub paints: Arc<[SystemPaint]>,
}

/// A status effect of a tree and the pictures it paints with.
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
    /// Whether the script has no colour for the shine, which then is that of the particle, and none
    /// for the rim, which is that of its glow.
    pub takes_color: bool,
    pub takes_glow: bool,
    /// The pictures are the presenter's to resolve, what its particle has the evaluator's.
    pub draw: StatusDraw,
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
            paints: Vec::new(),
        };
        parts.visit(&definition);
        Self {
            definition,
            sprites: parts.sprites.into(),
            models: parts.models.into(),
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

fn status_draw(look: &source::StatusEffectInit, least_untinted: f32) -> StatusDraw {
    use source::Detail2Combo as Mode;
    let color = |color: Option<[f32; 3]>, scale| {
        let color = color.unwrap_or([1.0; 3]).map(srgb_to_linear);
        color.map(|part| part * scale)
    };
    StatusDraw {
        strength: 1.0,
        warp: None,
        warp_weight: look.color_warp_intensity,
        detail: None,
        detail_mode: match look.detail2_combo {
            Mode::Add => StatusDetail::Add,
            Mode::AddSelfIllum => StatusDetail::AddSelfIllum,
            Mode::Mod2x => StatusDetail::Mod2x,
            Mode::Mul => StatusDetail::Multiply,
            Mode::Crossfade => StatusDetail::Crossfade,
            _ => StatusDetail::None,
        },
        detail_weight: look.detail2_blend_factor,
        detail_scale: look.detail2_scale,
        detail_turn: 0.0,
        rim: color(look.rim_light_color, look.rim_light_scale),
        specular: color(look.specular_color, 1.0),
        specular_scale: look.specular_scale,
        specular_exponent: look.specular_exponent,
        least_specular: look.specular_blend_to_full,
        least_exponent: look.specular_exponent_blend_to_full,
        least_metal: look.metalness_blend_to_full,
        least_self_illum: look.self_illum_blend_to_full,
        ambient: look.ambient_scale,
        least_untinted,
    }
}

struct Parts<'a> {
    class: Class,
    pack: &'a Pack,
    assets: &'a Assets,
    /// Systems visited so far, which numbers the tree in preorder.
    systems: u32,
    sprites: Vec<SystemSprite>,
    models: Vec<(AssetId, ParticleModel)>,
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
            let paint = self.paint(definition, &stage.function);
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

    /// What a status effect says of the color of its shine, which nothing but its file has.
    fn least_untinted(&self, path: &str) -> f32 {
        const CLASS: &str = "C_INIT_StatusEffect";
        let read = || {
            let link = Link::<SourceParticle>::source_particle(path).ok()?;
            let AssetState::Ready(file) = self.assets.get(self.pack.key(link)?) else {
                return None;
            };
            let resource = heatel::Resource::parse(&file.bytes).ok()?;
            let data = resource.kv3(b"DATA")?.ok()?.root;
            let mut initializers = data.get("m_Initializers")?.as_array()?.iter();
            let class = |part: &Value| part.get("_class").and_then(Value::as_str) == Some(CLASS);
            let look = initializers.find(|part| class(part))?;
            look.get("m_flReflectionsTintByBaseBlendToNone")?.as_f64()
        };
        read().map_or(0.0, |share| share as f32)
    }

    fn paint(&self, definition: &SystemDefinition, renderer: &Renderer) -> Option<SystemPaint> {
        let source::Renderer::StatusEffect(pictures) = &renderer.class else {
            return None;
        };
        let look = definition.status.as_deref()?;
        let texture = |path: &Option<String>| particle_texture(path.as_deref()?, self.class);
        Some(SystemPaint {
            system: 0,
            renderer: 0,
            warp: texture(&pictures.texture_color_warp),
            detail: texture(&pictures.texture_detail2),
            takes_color: look.specular_color.is_none(),
            takes_glow: look.rim_light_color.is_none(),
            draw: status_draw(look, self.least_untinted(&definition.path)),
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
        bridge::{self, AssetKind, Decoded, Resources},
    };
    use heatel::kv3::{Document, Object};
    use std::collections::BTreeSet;

    const BEAM: &str = "materials/particle/beam.vtex";
    const NOISE: &str = "materials/particle/noise.vtex";

    /// A system of one particle, whose card adds a noise to a beam.
    struct NoisyBeam;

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
                ("_class", Value::from("C_OP_RenderSprites")),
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

    /// The textures of the cards a panel draws of it when its pack has those of `loaded`.
    fn panel_cards(loaded: &[&str]) -> Vec<(Link<Texture>, Option<Link<Texture>>)> {
        let definition = bridge::compile("beam.vpcf", &NoisyBeam).unwrap().definition;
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
        let cards = draws.iter().map(|draw| (draw.texture, draw.layer));
        cards.collect()
    }

    #[test]
    fn a_panel_draws_a_card_that_has_a_second_texture() {
        let [beam, noise] = [BEAM, NOISE].map(|path| particle_texture(path, Class::Hero).unwrap());
        assert_eq!(panel_cards(&[BEAM, NOISE]), [(beam, Some(noise))]);
        assert_eq!(panel_cards(&[BEAM]), [(beam, None)]);
    }
}
