//! Which initializers of a system never run, as earlier ones have written all that they write.

use super::decode::{field, is_tools_only};
use heatel::{
    kv3::{Document, Value},
    particle::Field,
};

/// From this version of its behavior on, every initializer of a system runs.
const FIRST_THAT_OVERRIDES: i64 = 6;

/// Takes away the initializers that never run. In a system of an old version, one ahead of the
/// place `m_nFirstMultipleOverride_BackwardCompat` names only runs if it writes a field that none
/// has written yet.
pub(super) fn drop_overridden(document: &mut Document) {
    let Value::Object(root) = &mut document.root else {
        return;
    };
    let number = |key| root.get(key).and_then(Value::as_i64);
    let Some(items) = root.get("m_Initializers").and_then(Value::as_array) else {
        return;
    };
    if number("m_nBehaviorVersion").unwrap_or(0) >= FIRST_THAT_OVERRIDES {
        return;
    }
    // Without a place, or with a negative one, the rule is for all of them.
    let first = number("m_nFirstMultipleOverride_BackwardCompat").map(usize::try_from);
    let first = first.and_then(Result::ok).unwrap_or(items.len());
    let mut given = 0;
    let mut kept = Vec::with_capacity(items.len());
    for (place, item) in items.iter().enumerate() {
        let is_off = is_tools_only(item) || is_set(item, "m_bDisableOperator");
        let own = written(item).filter(|_| !is_off);
        if own.is_some_and(|own| place < first && own & !given == 0) {
            continue;
        }
        if !may_rest(item) {
            given |= own.unwrap_or(0);
        }
        kept.push(item.clone());
    }
    root.insert("m_Initializers", Value::Array(kept));
}

/// Whether there are births it takes no part in, which leaves its fields to a later one.
fn may_rest(item: &Value) -> bool {
    const KEYS: [&str; 7] = [
        "m_flOpStrength",
        "m_flOpStartFadeInTime",
        "m_flOpEndFadeInTime",
        "m_flOpStartFadeOutTime",
        "m_flOpEndFadeOutTime",
        "m_flOpFadeOscillatePeriod",
        "m_nOpEndCapState",
    ];
    KEYS.iter().any(|key| item.get(key).is_some())
}

fn is_set(item: &Value, key: &str) -> bool {
    item.get(key).and_then(Value::as_bool) == Some(true)
}

/// What the initializers of a class write.
#[derive(Clone, Copy, Default)]
struct Writes {
    always: &'static [Field],
    /// The key that names a field, and the one it is where an author names none.
    named: Option<(&'static str, Field)>,
    /// With the place of a particle it writes the one before.
    has_both_places: bool,
    /// The keys that switch a field on.
    switched: &'static [(&'static str, Field)],
}

const PLACES: [Field; 2] = [Field::POSITION, Field::POSITION_PREVIOUS];

/// The fields an initializer writes, a bit for each. Nothing for a class that is not known.
fn written(item: &Value) -> Option<u64> {
    let class = item.get("_class")?.as_str()?.strip_prefix("C_INIT_")?;
    let writes = writes(class)?;
    let named = match writes.named {
        Some((key, absent)) => Some(field(item, key, absent)?),
        None => None,
    };
    let is_place = writes.has_both_places && named == Some(Field::POSITION);
    let switched = writes.switched.iter();
    let switched = switched.filter_map(|(key, field)| is_set(item, key).then_some(field));
    let fields = writes.always.iter().chain(named.as_ref()).chain(switched);
    let fields = fields.chain(is_place.then_some(&Field::POSITION_PREVIOUS));
    Some(fields.fold(0, |all, field| all | 1 << field.id()))
}

/// As the library of build 7029 has each class tell it.
fn writes(class: &str) -> Option<Writes> {
    let always = |always| Writes {
        always,
        ..Writes::default()
    };
    let named = |key, absent| Writes {
        named: Some((key, absent)),
        ..Writes::default()
    };
    let output = |absent| named("m_nFieldOutput", absent);
    Some(match class {
        "AgeNoise" => always(&[Field::CREATION_TIME]),
        "ColorLitPerParticle" => always(&[Field::POSITION, Field::COLOR]),
        "DistanceCull"
        | "LifespanFromVelocity"
        | "PlaneCull"
        | "RtEnvCull"
        | "SequenceLifeTime" => always(&[Field::LIFE_DURATION]),
        "NormalAlignToCP" => always(&[Field::NORMAL]),
        "NormalOffset" => always(&[Field::CREATION_TIME, Field::NORMAL]),
        "RadiusFromCPObject" => always(&[Field::RADIUS]),
        "RandomModelSequence" | "RandomSecondSequence" => always(&[Field::SECOND_SEQUENCE_NUMBER]),
        "RandomSequence" => always(&[Field::SEQUENCE_NUMBER]),
        "RandomYawFlip" => always(&[Field::YAW]),
        "RemapCPOrientationToRotations" | "RemapQAnglesToRotation" => {
            always(&[Field::ROLL, Field::YAW, Field::PITCH])
        }
        "SequenceFromCP" => Writes {
            switched: &[("m_bKillUnused", Field::LIFE_DURATION)],
            ..always(&[Field::SEQUENCE_NUMBER])
        },
        "InitFloat"
        | "InitFloatCollection"
        | "SetAttributeToScalarExpression"
        | "SetFloatAttributeToVectorExpression" => named("m_nOutputField", Field::RADIUS),
        "InitFromParentKilled" => named("m_nAttributeToCopy", Field::POSITION),
        "InitVec" => named("m_nOutputField", Field::COLOR),
        "SetVectorAttributeToVectorExpression" => named("m_nOutputField", Field::NORMAL),
        "CreationNoise"
        | "DistanceToCPInit"
        | "RemapInitialVisibilityScalar"
        | "RemapNamedModelMeshGroupToScalar"
        | "RemapNamedModelSequenceToScalar"
        | "RemapParticleCountToNamedModelSequenceScalar"
        | "RemapParticleCountToScalar" => output(Field::RADIUS),
        "Orient2DRelToCP" => output(Field::ROLL),
        "RandomColor" => output(Field::COLOR),
        "InheritFromParentParticles" => Writes {
            always: &[Field::PARENT_PARTICLE_INDEX, Field::PARENT_PARTICLE_ID],
            ..output(Field::RADIUS)
        },
        "RandomNamedModelBodyPart" | "RandomNamedModelMeshGroup" | "RandomNamedModelSequence" => {
            output(Field::SEQUENCE_NUMBER)
        }
        "RandomVectorComponent"
        | "RemapInitialDirectionToCPToVector"
        | "RemapInitialDirectionToTransformToVector"
        | "SetRigidAttachment" => output(Field::POSITION),
        "RemapInitialCPDirectionToRotation" | "RemapInitialTransformDirectionToRotation" => {
            output(Field::YAW)
        }
        _ => return places_written(class),
    })
}

/// Of the classes that write where a particle is, or was a step ago.
fn places_written(class: &str) -> Option<Writes> {
    let always = |always| Writes {
        always,
        ..Writes::default()
    };
    let output = Some(("m_nFieldOutput", Field::POSITION));
    Some(match class {
        "InheritVelocity"
        | "InitialVelocityFromHitbox"
        | "InitialVelocityNoise"
        | "ScaleVelocity"
        | "VelocityFromCP"
        | "VelocityFromNormal"
        | "VelocityRadialRandom"
        | "VelocityRandom" => always(&[Field::POSITION_PREVIOUS]),
        "CreateInEpitrochoid"
        | "CreateOnGrid"
        | "CreateSpiralSphere"
        | "CreateWithinBox"
        | "InitialRepulsionVelocity"
        | "PositionOffset"
        | "PositionOffsetToCP"
        | "RingWave" => always(&PLACES),
        "CreatePhyllotaxis" | "PositionWarp" | "PositionWarpScalar" => {
            always(&[PLACES[0], PLACES[1], Field::RADIUS])
        }
        "CreateFromCPs" | "MoveBetweenPoints" => {
            always(&[PLACES[0], PLACES[1], Field::LIFE_DURATION])
        }
        "CreateFromPlaneCache" => {
            always(&[PLACES[0], PLACES[1], Field::LIFE_DURATION, Field::NORMAL])
        }
        "CreateAlongPath" | "CreateSequentialPath" | "CreateSequentialPathV2" => {
            always(&[PLACES[0], PLACES[1], Field::HITBOX_OFFSET_POSITION])
        }
        "CreateFromParentParticles" => always(&[
            PLACES[0],
            PLACES[1],
            Field::LIFE_DURATION,
            Field::PARENT_PARTICLE_INDEX,
            Field::PARENT_PARTICLE_ID,
        ]),
        "GlobalScale" => always(&[
            PLACES[0],
            PLACES[1],
            Field::RADIUS,
            Field::HITBOX_OFFSET_POSITION,
        ]),
        "CreateWithinSphere"
        | "CreateWithinSphereTransform"
        | "RemapCPtoVector"
        | "RemapScalarToVector"
        | "RemapTransformToVector" => Writes {
            named: output,
            ..always(&[Field::POSITION_PREVIOUS])
        },
        "InitFromCPSnapshot" => Writes {
            named: Some(("m_nAttributeToWrite", Field::POSITION)),
            has_both_places: true,
            ..Writes::default()
        },
        "PositionPlaceOnGround" => Writes {
            named: Some(("m_nAttribute", Field::POSITION)),
            has_both_places: true,
            switched: &[("m_bSetNormal", Field::NORMAL)],
            ..always(&[Field::LIFE_DURATION])
        },
        _ => return bodies_written(class),
    })
}

/// Of the classes that put a particle on the body of a model.
fn bodies_written(class: &str) -> Option<Writes> {
    const SPOT: [Field; 2] = [Field::HITBOX_INDEX, Field::HITBOX_OFFSET_POSITION];
    let always = |always| Writes {
        always,
        ..Writes::default()
    };
    Some(match class {
        "CreateOnModel" => Writes {
            switched: &[
                ("m_bInitColorToAlbedo", Field::COLOR),
                ("m_bInitNormal", Field::NORMAL),
            ],
            ..always(&[PLACES[0], PLACES[1], SPOT[0], SPOT[1], Field::CREATION_TIME])
        },
        "CreateOnModelAtHeight" => {
            always(&[PLACES[0], PLACES[1], SPOT[0], SPOT[1], Field::LIFE_DURATION])
        }
        "InitSkinnedPositionFromCPSnapshot" => Writes {
            switched: &[
                ("m_bSetNormal", Field::NORMAL),
                ("m_bSetRadius", Field::RADIUS),
                ("m_bCopyColor", Field::COLOR),
                ("m_bCopyAlpha", Field::ALPHA),
            ],
            ..always(&[PLACES[0], PLACES[1], SPOT[1]])
        },
        "SetHitboxToClosest" => Writes {
            switched: &[
                ("m_bUpdatePosition", PLACES[0]),
                ("m_bUpdatePosition", PLACES[1]),
            ],
            ..always(&SPOT)
        },
        "SetHitboxToModel" => always(&SPOT),
        _ => return None,
    })
}
