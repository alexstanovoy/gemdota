//! Synthetic Source 2 KV3 / VMDL builders shared across animation and hydration budget tests.

use std::collections::HashMap;

#[derive(Clone)]
enum Kv {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Str(String),
    Blob(Vec<u8>),
    Arr(Vec<Kv>),
    Obj(Vec<(&'static str, Kv)>),
}

fn encode_kv3(root: &Kv) -> Vec<u8> {
    fn collect<'a>(value: &'a Kv, out: &mut Vec<&'a str>) {
        match value {
            Kv::Str(s) => out.push(s),
            Kv::Arr(xs) => xs.iter().for_each(|x| collect(x, out)),
            Kv::Obj(ms) => ms.iter().for_each(|(k, x)| {
                out.push(k);
                collect(x, out);
            }),
            _ => {}
        }
    }
    fn write_val(value: &Kv, ids: &HashMap<&str, i32>, out: &mut Vec<u8>) {
        match value {
            Kv::Bool(b) => out.extend([2, u8::from(*b)]),
            Kv::Int(n) => out.extend([3].into_iter().chain(n.to_le_bytes())),
            Kv::UInt(n) => out.extend([4].into_iter().chain(n.to_le_bytes())),
            Kv::Float(f) => out.extend([5].into_iter().chain(f.to_le_bytes())),
            Kv::Str(s) => out.extend([6].into_iter().chain(ids[s.as_str()].to_le_bytes())),
            Kv::Blob(b) => {
                out.extend([7].into_iter().chain((b.len() as i32).to_le_bytes()));
                out.extend_from_slice(b);
            }
            Kv::Arr(xs) => {
                out.extend([8].into_iter().chain((xs.len() as i32).to_le_bytes()));
                xs.iter().for_each(|x| write_val(x, ids, out));
            }
            Kv::Obj(ms) => {
                out.extend([9].into_iter().chain((ms.len() as i32).to_le_bytes()));
                for (k, x) in ms {
                    out.extend(ids[k].to_le_bytes());
                    write_val(x, ids, out);
                }
            }
        }
    }
    let mut raw = Vec::new();
    collect(root, &mut raw);
    let mut ids = HashMap::new();
    let mut unique = Vec::new();
    for s in raw {
        ids.entry(s).or_insert_with(|| {
            unique.push(s);
            unique.len() as i32 - 1
        });
    }
    let mut out = b"VKV\x03".to_vec();
    out.extend([
        0x00, 0x05, 0x86, 0x1B, 0xD8, 0xF7, 0xC1, 0x40, 0xAD, 0x82, 0x75, 0xA4, 0x82, 0x67, 0xE7,
        0x14,
    ]);
    out.extend([0; 16]);
    out.extend((unique.len() as u32).to_le_bytes());
    for s in unique {
        out.extend(s.as_bytes());
        out.push(0);
    }
    write_val(root, &ids, &mut out);
    out.extend(u32::MAX.to_le_bytes());
    out
}

fn build_resource(blocks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let table_end = 16 + 12 * blocks.len();
    let size = table_end + blocks.iter().map(|(_, b)| b.len()).sum::<usize>();
    let mut out = (size as u32).to_le_bytes().to_vec();
    out.extend(12u16.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend(8u32.to_le_bytes());
    out.extend((blocks.len() as u32).to_le_bytes());
    let mut at = table_end;
    for (kind, block) in blocks {
        let field = out.len() + 4;
        out.extend(*kind);
        out.extend(((at - field) as u32).to_le_bytes());
        out.extend((block.len() as u32).to_le_bytes());
        at += block.len();
    }
    for (_, block) in blocks {
        out.extend(block);
    }
    out
}

/// Build a compact synthetic VMDL resource with `clip_count` clips that share one tiny
/// compressed segment (`CCompressedAnimVector3`) repeated via frameblocks so each clip
/// expands to ~30.52 MiB (`<= 32 MiB` per-clip cap) while 9 clips exceed the `256 MiB`
/// aggregate decoded-clip budget.
#[must_use]
pub fn synthetic_multi_clip_vmdl(clip_count: usize) -> Vec<u8> {
    const BONES: usize = 100;
    const BLOCK_FRAMES: usize = 100;
    const BLOCKS_PER_CLIP: usize = 100;
    const TOTAL_FRAMES: usize = BLOCK_FRAMES * BLOCKS_PER_CLIP;

    let bone_names: Vec<Kv> = (0..BONES).map(|i| Kv::Str(format!("b{i}"))).collect();
    let bone_parents: Vec<Kv> = (0..BONES).map(|_| Kv::Int(-1)).collect();
    let bone_pos: Vec<Kv> = (0..BONES)
        .map(|_| Kv::Arr(vec![Kv::Float(0.0), Kv::Float(0.0), Kv::Float(0.0)]))
        .collect();
    let bone_rot: Vec<Kv> = (0..BONES)
        .map(|_| {
            Kv::Arr(vec![
                Kv::Float(0.0),
                Kv::Float(0.0),
                Kv::Float(0.0),
                Kv::Float(1.0),
            ])
        })
        .collect();
    let elem_indices: Vec<Kv> = (0..BONES).map(|i| Kv::Int(i as i64)).collect();

    // Alternate f16 `0.0` (`0x0000`) and `1.0` (`0x3C00`) on odd/even frames so every frame
    // emits a distinct key without constant-track deduplication.
    let mut container = Vec::with_capacity(8 + BONES * 2 + BLOCK_FRAMES * BONES * 6);
    container.extend(0i16.to_le_bytes());
    container.extend(0i16.to_le_bytes());
    container.extend((BONES as i16).to_le_bytes());
    container.extend(0i16.to_le_bytes());
    for i in 0..BONES {
        container.extend((i as i16).to_le_bytes());
    }
    for f in 0..BLOCK_FRAMES {
        let half: u16 = if f % 2 == 0 { 0x0000 } else { 0x3C00 };
        let bytes = half.to_le_bytes();
        for _ in 0..BONES {
            container.extend_from_slice(&bytes);
            container.extend_from_slice(&bytes);
            container.extend_from_slice(&bytes);
        }
    }

    let frameblocks: Vec<Kv> = (0..BLOCKS_PER_CLIP)
        .map(|k| {
            Kv::Obj(vec![
                ("m_nStartFrame", Kv::UInt((k * BLOCK_FRAMES) as u64)),
                ("m_nEndFrame", Kv::UInt(((k + 1) * BLOCK_FRAMES - 1) as u64)),
                ("m_segmentIndexArray", Kv::Arr(vec![Kv::UInt(0)])),
            ])
        })
        .collect();

    let clips: Vec<Kv> = (0..clip_count)
        .map(|c| {
            Kv::Obj(vec![
                ("m_name", Kv::Str(format!("clip_{c}"))),
                ("fps", Kv::Float(30.0)),
                (
                    "m_pData",
                    Kv::Obj(vec![
                        ("m_nFrames", Kv::UInt(TOTAL_FRAMES as u64)),
                        ("m_frameblockArray", Kv::Arr(frameblocks.clone())),
                    ]),
                ),
            ])
        })
        .collect();

    let ctrl = Kv::Obj(vec![(
        "embedded_animation",
        Kv::Obj(vec![
            ("group_data_block", Kv::Int(2)),
            ("anim_data_block", Kv::Int(3)),
        ]),
    )]);
    let data = Kv::Obj(vec![(
        "m_modelSkeleton",
        Kv::Obj(vec![
            ("m_boneName", Kv::Arr(bone_names.clone())),
            ("m_nParent", Kv::Arr(bone_parents)),
            ("m_bonePosParent", Kv::Arr(bone_pos)),
            ("m_boneRotParent", Kv::Arr(bone_rot)),
        ]),
    )]);
    let group = Kv::Obj(vec![(
        "m_decodeKey",
        Kv::Obj(vec![(
            "m_dataChannelArray",
            Kv::Arr(vec![Kv::Obj(vec![
                ("m_szVariableName", Kv::Str("Position".into())),
                ("m_szElementNameArray", Kv::Arr(bone_names)),
                ("m_nElementIndexArray", Kv::Arr(elem_indices)),
            ])]),
        )]),
    )]);
    let anim = Kv::Obj(vec![
        (
            "m_decoderArray",
            Kv::Arr(vec![Kv::Obj(vec![(
                "m_szName",
                Kv::Str("CCompressedAnimVector3".into()),
            )])]),
        ),
        (
            "m_segmentArray",
            Kv::Arr(vec![Kv::Obj(vec![
                ("m_container", Kv::Blob(container)),
                ("m_nLocalChannel", Kv::UInt(0)),
            ])]),
        ),
        ("m_animArray", Kv::Arr(clips)),
    ]);
    build_resource(&[
        (b"CTRL", encode_kv3(&ctrl)),
        (b"DATA", encode_kv3(&data)),
        (b"AGRP", encode_kv3(&group)),
        (b"ANIM", encode_kv3(&anim)),
    ])
}

/// One sequence of [`synthetic_sequences_vmdl`], at 30 frames a second.
#[derive(Clone, Copy, Debug)]
pub struct SyntheticSequence {
    pub name: &'static str,
    pub activity: &'static str,
    pub frames: u32,
    pub looping: bool,
}

/// A model of one bone that stays where it is in each of these sequences.
#[must_use]
pub fn synthetic_sequences_vmdl(sequences: &[SyntheticSequence]) -> Vec<u8> {
    let text = |text: &str| Kv::Str(text.to_owned());
    let numbers = |numbers: &[f64]| Kv::Arr(numbers.iter().map(|n| Kv::Float(*n)).collect());
    let clip = |sequence: &SyntheticSequence| {
        let data = vec![
            ("m_nFrames", Kv::UInt(sequence.frames.into())),
            ("m_frameblockArray", Kv::Arr(Vec::new())),
        ];
        Kv::Obj(vec![
            ("m_name", text(sequence.name)),
            ("fps", Kv::Float(30.0)),
            ("m_pData", Kv::Obj(data)),
        ])
    };
    let describe = |(index, sequence): (i64, &SyntheticSequence)| {
        let activity = vec![
            ("m_name", text(sequence.activity)),
            ("m_nActivity", Kv::Int(index)),
            ("m_nWeight", Kv::Int(1)),
        ];
        let fetch = vec![
            ("m_nGroupSize", Kv::Arr(vec![Kv::Int(1), Kv::Int(1)])),
            ("m_localReferenceArray", Kv::Arr(vec![Kv::Int(index)])),
        ];
        let flags = vec![("m_bLooping", Kv::Bool(sequence.looping))];
        Kv::Obj(vec![
            ("m_sName", text(sequence.name)),
            ("m_flags", Kv::Obj(flags)),
            ("m_activityArray", Kv::Arr(vec![Kv::Obj(activity)])),
            ("m_fetch", Kv::Obj(fetch)),
        ])
    };
    let skeleton = vec![
        ("m_boneName", Kv::Arr(vec![text("root")])),
        ("m_nParent", Kv::Arr(vec![Kv::Int(-1)])),
        ("m_bonePosParent", Kv::Arr(vec![numbers(&[0.0; 3])])),
        (
            "m_boneRotParent",
            Kv::Arr(vec![numbers(&[0.0, 0.0, 0.0, 1.0])]),
        ),
    ];
    let blocks = vec![
        ("group_data_block", Kv::Int(2)),
        ("anim_data_block", Kv::Int(3)),
        ("seqgroup_data_block", Kv::Int(4)),
    ];
    let names = sequences.iter().map(|sequence| text(sequence.name));
    let descriptions = (0..).zip(sequences).map(describe);
    let root = |key: &'static str, value: Kv| encode_kv3(&Kv::Obj(vec![(key, value)]));
    build_resource(&[
        (b"CTRL", root("embedded_animation", Kv::Obj(blocks))),
        (b"DATA", root("m_modelSkeleton", Kv::Obj(skeleton))),
        (
            b"AGRP",
            root(
                "m_decodeKey",
                Kv::Obj(vec![("m_dataChannelArray", Kv::Arr(Vec::new()))]),
            ),
        ),
        (
            b"ANIM",
            root("m_animArray", Kv::Arr(sequences.iter().map(clip).collect())),
        ),
        (
            b"ASEQ",
            encode_kv3(&Kv::Obj(vec![
                ("m_localSequenceNameArray", Kv::Arr(names.collect())),
                ("m_localS1SeqDescArray", Kv::Arr(descriptions.collect())),
            ])),
        ),
    ])
}
