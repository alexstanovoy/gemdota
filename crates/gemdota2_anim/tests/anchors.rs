mod support;

use gemdota2_anim::*;
use glam::{Mat4, Quat, Vec3};
use heatel::{Resource, keyvalues::Kv, model::ModelRig};
use support::{Install, hero};

fn install() -> &'static Install {
    static FILES: std::sync::OnceLock<Install> = std::sync::OnceLock::new();
    FILES.get_or_init(Install::open)
}
fn graph(path: &str) -> SequenceGraph {
    let data = install().bytes(&format!("{path}_c"));
    SequenceGraph::read(&Resource::parse(&data).unwrap()).unwrap_or_else(|e| panic!("{path}: {e}"))
}
fn body(name: &str) -> SequenceGraph {
    let script = install().hero(name);
    graph(hero(&script, name).get("Model").unwrap().as_str().unwrap())
}
fn solve(graph: &SequenceGraph, sequence: SequenceId, cycle: Cycle) -> BoneMatrices {
    let mut pose = PoseSampler::new(graph);
    pose.layer(sequence, cycle, Weight::ONE, &PoseInputs::new(graph))
        .unwrap();
    let mut solved = BoneMatrices::new(graph);
    solved.solve(graph, pose.local()).unwrap();
    solved
}

#[test]
fn hook_chain_anchors_follow_the_authored_bone_and_disappear_on_lost_disclosure() {
    let rig = body("pudge");
    let hook = graph("models/heroes/pudge/righthook.vmdl");
    let merge = Wearable::new(&rig, &hook);
    let part = InstanceId(51);
    let hand = Anchor::attachment(part, &rig, "attach_hook").unwrap();
    let arm = Anchor::attachment(part, &rig, "attach_arm_chain_rt").unwrap();
    let chain = Anchor::attachment(part, &rig, "attach_weapon_chain_rt").unwrap();
    let hook_joint = Anchor::joint(InstanceId(52), &hook, "weapon_rt_1").unwrap();
    let seq = rig.sequence_named("pudge_meathook_start_anim").unwrap();
    let entity = Mat4::from_scale_rotation_translation(
        Vec3::splat(1.5),
        Quat::from_xyzw(0., 0., 1., 0.),
        Vec3::new(300., -140., 17.),
    );
    let mut positions = Vec::new();
    for time in [Cycle::ZERO, Cycle::fraction(1 << 30), Cycle::END] {
        let bones = solve(&rig, seq, time);
        let mut gear = BoneMatrices::new(&hook);
        merge.solve(&bones, hook.bind_pose(), &mut gear).unwrap();
        let actor = PartPose {
            instance: part,
            graph: &rig,
            bones: &bones,
            model_to_world: entity,
        };
        let posed_hook = PartPose {
            instance: InstanceId(52),
            graph: &hook,
            bones: &gear,
            model_to_world: entity,
        };
        let start = hand.world(Some(actor)).unwrap().w_axis;
        assert_eq!(start, hook_joint.world(Some(posed_hook)).unwrap().w_axis);
        assert_eq!(start, (entity * bones.model()[8]).w_axis);
        assert_eq!(
            arm.world(Some(actor)).unwrap().w_axis,
            entity
                * bones.model()[5]
                    .transform_point3(Vec3::new(-7.360004, 4.419998, -17.050003))
                    .extend(1.)
        );
        assert_eq!(
            chain.world(Some(actor)).unwrap().w_axis,
            entity
                * bones.model()[8]
                    .transform_point3(Vec3::new(0.024704, -21.952244, 0.214088))
                    .extend(1.)
        );
        assert_eq!(hand.world(Some(posed_hook)), None);
        assert_eq!(
            hand.world(Some(PartPose {
                instance: InstanceId(53),
                ..actor
            })),
            None
        );
        assert_eq!(hand.world(None), None);
        positions.push(start);
    }
    assert_ne!(positions[0], positions[1]);
}

#[test]
fn merged_mount_and_accessory_origins_follow_the_animated_rig() {
    for (unit, path, joint, attachment) in [
        (
            "snapfire",
            "models/heroes/snapfire/snapfire_mount.vmdl",
            "head",
            Some("attach_mount_head"),
        ),
        ("axe", "models/heroes/axe/axe_weapon.vmdl", "axe_1", None),
    ] {
        let base = body(unit);
        let gear = graph(path);
        let merge = Wearable::new(&base, &gear);
        let sequence = base
            .candidates(base.activity("ACT_DOTA_ATTACK").unwrap(), &[])
            .unwrap()
            .next()
            .unwrap()
            .sequence;
        let local = solve(&base, sequence, Cycle::fraction(1 << 31));
        let mut gear_pose = BoneMatrices::new(&gear);
        merge
            .solve(&local, gear.bind_pose(), &mut gear_pose)
            .unwrap();
        let world = Mat4::from_translation(Vec3::new(100., -250., 32.));
        let instance = InstanceId(1);
        let actor = PartPose {
            instance,
            graph: &gear,
            bones: &gear_pose,
            model_to_world: world,
        };
        let posed = Anchor::joint(instance, &gear, joint)
            .unwrap()
            .world(Some(actor))
            .unwrap();
        assert_eq!(
            posed,
            world * local.model()[base.bone(joint).unwrap().index()]
        );
        if let Some(name) = attachment {
            let mount = Anchor::attachment(instance, &base, name).unwrap();
            assert_eq!(
                mount.world(Some(PartPose {
                    graph: &base,
                    bones: &local,
                    ..actor
                })),
                Some(posed)
            );
        } else {
            let chain = Anchor::attachment(instance, &gear, "Thumb_plc1_R").unwrap();
            let expected =
                gear_pose.model()[1].transform_point3(Vec3::new(14.621109, 0.000023, 0.000004));
            assert_eq!(
                chain.world(Some(actor)).unwrap().w_axis,
                world * expected.extend(1.)
            );
        }
    }
}

#[test]
fn hero_models_author_resolved_sockets_and_no_sequence_ik_locks() {
    let mut counts = [0; 5];
    for e in install()
        .pak
        .entries()
        .filter(|e| e.dir() == "scripts/npc/heroes" && e.ext() == "txt")
    {
        let path = e.path();
        let key = path.rsplit_once('/').unwrap().1.trim_end_matches(".txt");
        let file = install().script(&path);
        let Some(unit) = file.get("DOTAHeroes").and_then(|r| r.get(key)) else {
            continue;
        };
        if unit.get("Enabled").and_then(Kv::as_str) != Some("1") {
            continue;
        }
        let path = unit.get("Model").unwrap().as_str().unwrap();
        let data = install().bytes(&format!("{path}_c"));
        let r = Resource::parse(&data).unwrap();
        let rig = ModelRig::read(&r).unwrap();
        counts[0] += 1;
        for a in &rig.attachments {
            assert_eq!(a.influences.len(), 1, "{path} {}", a.name);
            assert!(a.influences[0].bone.is_some());
            counts[1] += 1;
            counts[2] += usize::from(a.ignore_rotation);
        }
        let d = r.kv3(b"DATA").unwrap().unwrap();
        assert!(
            d.root
                .get("m_boneFlexDrivers")
                .unwrap()
                .as_array()
                .unwrap()
                .is_empty()
        );
        let doc = r.kv3(b"ASEQ").unwrap().unwrap();
        counts[3] += doc
            .root
            .get("m_localIKAutoplayLockArray")
            .unwrap()
            .as_array()
            .unwrap()
            .len();
        for seq in doc
            .root
            .get("m_localS1SeqDescArray")
            .unwrap()
            .as_array()
            .unwrap()
        {
            assert!(
                seq.get("m_IKLockArray")
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
            counts[4] += 1;
        }
    }
    assert_eq!(counts, [127, 1112, 1, 0, 13471]);
}
