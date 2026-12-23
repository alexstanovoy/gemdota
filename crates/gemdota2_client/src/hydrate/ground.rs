//! What the stock effects draw around a place, made to follow the ground there.
use super::ParticleTree;
use crate::effects::{RING_PIECES, lay_reach};
use gemdota2_assets::dota_7029_constants::{
    AIM_LANDING_PARTICLE, AIM_LANDING_RIM, CAST_RANGE_PARTICLE,
};
use gemdota2_draw::{RopeShape, SpriteDraw, SpriteOrientation, SpriteShape, TextureMix};
use gemdota2_particles::{
    Initializer, Operator, Renderer, ScalarField, ScalarInput, ScalarMapping, Vec3, VectorInput,
    bridge::{SystemDefinition, Update},
    emit::Mode,
    geometry::Ground,
};
use heatel::particle::{Renderer as StockRenderer, TraceMiss};
use std::sync::Arc;

/// Have what the stock `system` draws around a place follow the ground there.
pub(super) fn lay_on_ground(system: &str, tree: &mut ParticleTree) {
    match system {
        CAST_RANGE_PARTICLE => lay_reach(tree),
        AIM_LANDING_PARTICLE => lay_landing(tree),
        _ => {}
    }
}

/// How far over the ground the pieces of the circle lie, and from how far over and under them the
/// ground is looked for. The stock ring of a reach has the same.
const OVER_GROUND: f32 = 24.0;
const LOOKS_FROM: f32 = 384.0;

/// Stock projects the circle where a leap lands onto the ground. A flat card would run through each
/// rise, so it is made of pieces on the ground that have the rim of the same picture.
fn lay_landing(tree: &mut ParticleTree) {
    let Some(root) = Arc::get_mut(&mut tree.definition) else {
        return;
    };
    // The systems of a tree are numbered from its root on, and none of these has children.
    for (system, child) in (1..).zip(&mut root.children) {
        let Some(circle) = Arc::get_mut(&mut child.definition) else {
            continue;
        };
        if circle
            .renderers
            .iter()
            .any(|stage| is_projected(&stage.function))
            && lay_rim(circle)
        {
            let mut sprites = tree.sprites.to_vec();
            let sprites_of = sprites.iter_mut().filter(|sprite| sprite.system == system);
            sprites_of.for_each(|sprite| sprite.draw = rim(sprite.draw));
            tree.sprites = sprites.into();
        }
    }
}

fn is_projected(renderer: &Renderer) -> bool {
    matches!(renderer.class, StockRenderer::Projected(_))
}

/// Put the points of the rim where the one card was, as wide as the rim is in its picture. Tells
/// whether the circle is made of what is known here.
fn lay_rim(circle: &mut SystemDefinition) -> bool {
    let [inner, outer] = AIM_LANDING_RIM;
    let (mut radius, mut spin) = (None, None);
    for stage in &mut circle.operators {
        let Update::Particle(operator) = &mut stage.function else {
            continue;
        };
        match &mut **operator {
            Operator::Set {
                field: ScalarField::Radius,
                input,
                ..
            } => radius = Some(input),
            operator @ Operator::Spin { .. } => spin = Some(operator),
            _ => {}
        }
    }
    let mut places = circle.initializers.iter_mut();
    let place = places.find_map(|stage| match &stage.function {
        Initializer::Sphere(sphere) => sphere.point.map(|cp| (cp, &mut stage.function)),
        _ => None,
    });
    let (Some(radius), Some(spin), Some((cp, place))) = (radius, spin, place) else {
        return false;
    };
    let middle = scaled(radius, (inner + outer) / 2.0);
    *radius = scaled(radius, (outer - inner) / 2.0);
    // A circle looks the same however it is turned.
    *spin = Operator::Ground(Box::new(on_ground()));
    *place = Initializer::RingWave {
        cp,
        even_per_turn: Some(ScalarInput::literal(RING_PIECES as f32)),
        radius: middle,
        thickness: ScalarInput::literal(0.0),
        speed: [0.0; 2].map(ScalarInput::literal),
        angles: Box::new([0.0; 3].map(ScalarInput::literal)),
        level_velocity: true,
    };
    circle.max_particles = RING_PIECES as usize;
    for stage in &mut circle.emitters {
        if let Mode::Burst { count, .. } = &mut stage.function.mode {
            *count = ScalarInput::literal(RING_PIECES as f32);
        }
    }
    true
}

/// What `input` gives, times `by`.
fn scaled(input: &ScalarInput, by: f32) -> ScalarInput {
    let mut input = input.clone();
    match &mut input.mapping {
        ScalarMapping::Remap { output, .. } => *output = output.map(|value| value * by),
        ScalarMapping::Mult(factor) => *factor *= by,
        mapping => *mapping = ScalarMapping::Mult(by),
    }
    input
}

/// Each piece leans with the ground that it lies on.
fn on_ground() -> Ground {
    Ground {
        offset: ScalarInput::literal(OVER_GROUND),
        direction: VectorInput::Literal(Vec3::NEG_Z),
        distance: ScalarInput::literal(2.0 * LOOKS_FROM),
        trace_offset: LOOKS_FROM,
        miss: TraceMiss::Nothing,
        set_normal: true,
        radius_offset: 0.0,
        scale_by_radius: false,
        previous_only: false,
        lerp: 0.0,
        references: [None; 2],
        tolerance: 0.0,
        lerp_cp: None,
        preserve_offset: None,
        stops_at_water: false,
    }
}

/// The draw of the pieces: across them runs the picture of the whole card from its middle to the
/// right, where its rim is.
fn rim(card: SpriteDraw) -> SpriteDraw {
    let [inner, outer] = AIM_LANDING_RIM;
    let mut draw = SpriteDraw {
        orientation: SpriteOrientation::ParticleNormal,
        uv: [0.0, 0.0, 1.0, 1.0],
        ..card
    };
    draw.look.shape = SpriteShape::Rope(RopeShape {
        closed: true,
        pieces: 1,
        // So long that every piece is at the start of it, half a picture from its middle.
        texture_length: f32::MAX,
        texture_offset: 0.0,
        texture_scroll: 0.0,
    });
    draw.look.base = TextureMix {
        scale: [2.0 / (outer - inner), 1.0],
        offset: [(inner + outer) / 4.0, 0.5],
        ..card.look.base
    };
    draw
}
