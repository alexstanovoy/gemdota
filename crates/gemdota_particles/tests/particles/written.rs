//! Small trees written the way the game stores its own, played on the host and on the device.
use gemdota_particles::{
    Action, ControlPoints, CpIndex, CpuParticleSim, EffectId, GameTime, ParticlePool, Quat, Start,
    SystemInstance, Vec3,
    bridge::{self, AssetId, AssetKind, Decoded, SystemDefinition},
};
use heatel::kv3::{Object, Value, parse_text};
use std::sync::Arc;

/// Systems by their names, the first of them the root. A particle lives ten seconds unless its
/// system says otherwise, and no step is cut.
pub(crate) struct Written(pub(crate) Vec<(&'static str, String)>);

impl bridge::Resources for Written {
    fn system(&self, path: &str) -> Result<Decoded, String> {
        let mut written = self.0.iter();
        let (_, text) = written.find(|(name, _)| *name == path).ok_or("no such")?;
        let mut document = parse_text(text.as_bytes()).map_err(|error| error.to_string())?;
        let Value::Object(own) = document.root else {
            return Err("a system is an object".into());
        };
        let mut root = Object::from([
            ("m_flConstantLifespan", Value::Float(10.)),
            ("m_flMaximumTimeStep", Value::Float(10.)),
            ("m_nBehaviorVersion", Value::Int(12)),
        ]);
        for (key, value) in own.iter() {
            root.insert(key.to_owned(), value.clone());
        }
        document.root = root.into();
        Decoded::from_document(document).map_err(|error| error.to_string())
    }

    fn resolve(&self, _: AssetKind, path: &str) -> Option<AssetId> {
        AssetId::new(u32::from(*path.as_bytes().first()?))
    }

    /// A sequence of `rock.vmdl` has its place at the end of its name.
    fn model_sequences(&self, model: &str, names: &[String]) -> Option<Vec<u32>> {
        let place = |name: &String| name.rsplit_once('_')?.1.parse().ok();
        (model == "rock.vmdl").then(|| names.iter().map(place).collect())?
    }
}

impl Written {
    /// A system alone that brings forth so many particles at once.
    pub(crate) fn burst(count: usize, rest: &str) -> Self {
        let emitter =
            format!(r#"{{ _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = {count} }}"#);
        Self(vec![(
            "root",
            format!("{{ m_Emitters = [ {emitter} ] {rest} }}"),
        )])
    }

    /// With another below it that keeps the device busy, for what is worked out on the host alone.
    #[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
    pub(crate) fn beside_work(self) -> Self {
        const WORK: &str = r#"{
            m_Emitters = [ { _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 3 } ]
            m_Operators = [ { _class = "C_OP_InterpolateRadius" m_flEndScale = 3.0 } ]
        }"#;
        Self::pair(&self.0[0].1, WORK)
    }

    /// A system and the only one below it.
    pub(crate) fn pair(root: &str, child: &str) -> Self {
        let below = r#"m_Children = [ { m_ChildRef = "child" } ]"#;
        let root = root.trim().strip_suffix('}').expect("an object");
        let root = format!("{root} {below} }}");
        Self(vec![("root", root), ("child", child.into())])
    }

    pub(crate) fn compile(&self) -> Arc<SystemDefinition> {
        let effect = bridge::compile(self.0[0].0, self).unwrap();
        assert!(effect.coverage.program_complete(), "{:?}", effect.coverage);
        effect.definition
    }

    pub(crate) fn start(&self, points: &ControlPoints) -> CpuParticleSim {
        let start = Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(1).unwrap(),
            variation: 21,
            held: true,
        };
        CpuParticleSim::new(self.compile(), start, points)
    }

    /// Plays it at each of `milliseconds` on both, and compares every byte of every particle.
    #[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
    pub(crate) fn match_devices(
        &self,
        points: &ControlPoints,
        milliseconds: &[i64],
        actions: impl Fn(i64) -> Vec<(EffectId, Action)>,
        place: impl Fn(i64, &mut ControlPoints),
    ) {
        let _gpu = crate::gpu_permit();
        let instants: Vec<_> = milliseconds.iter().map(|at| at * 1_000).collect();
        crate::install::match_definitions(
            &[self.compile()],
            points,
            &instants,
            actions,
            place,
            |_, _| {},
        );
    }
}

pub(crate) fn placed(set: &[(usize, Vec3)]) -> ControlPoints {
    let mut points = ControlPoints::default();
    for (index, position) in set {
        points.set_transform(CpIndex::new(*index).unwrap(), *position, Quat::IDENTITY);
    }
    points
}

pub(crate) fn advance(sim: &mut CpuParticleSim, milliseconds: i64, points: &ControlPoints) {
    let at = GameTime::from_micros(milliseconds * 1_000);
    sim.advance(at, points).unwrap();
}

pub(crate) fn close(found: Vec3, wanted: Vec3) {
    assert!(found.abs_diff_eq(wanted, 1e-3), "{found}, not {wanted}");
}

/// The system at this place below the root.
pub(crate) fn below(sim: &CpuParticleSim, index: usize) -> &SystemInstance {
    &sim.root().children()[index]
}

pub(crate) fn pool_below(sim: &CpuParticleSim) -> &ParticlePool {
    below(sim, 0).particles()
}
