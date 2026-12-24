//! The movable face of a model, from the tables it was cooked with.
use super::Hydrated;
use crate::face::Piece;
use gemdota2_anim::{
    DecodeError,
    face::FaceRig,
    gpu::{Contribution, MorphPage},
};
use gemdota2_assets::{
    Link, Model,
    deform::{Face, Op as Cooked},
};
use heatel::face::{Controller, Flex, Op};
use std::collections::btree_map::Entry;

/// Make the face of `model` unless it is known. It outlives what it is made of.
pub(crate) fn learn_face(hydrated: &mut Hydrated, link: Link<Model>, model: &Model) {
    let Entry::Vacant(unknown) = hydrated.faces.entry(link) else {
        return;
    };
    let errors = &mut hydrated.errors;
    let made = face(model).unwrap_or_else(|_| {
        errors.rig = errors.rig.saturating_add(1);
        Vec::new()
    });
    unknown.insert(made.into());
}

/// The face of everything the drawn level of `model` shows, in the order its vertices are
/// numbered.
fn face(model: &Model) -> Result<Vec<Piece>, DecodeError> {
    let Some(level) = model.levels().next() else {
        return Ok(Vec::new());
    };
    let meshes = model.visible_faces(level, model.default_mask);
    let faces = meshes.filter_map(|(mesh, moved, _)| Some((mesh.face.as_ref()?, moved)));
    faces
        .filter(|(_, moved)| !moved.is_empty())
        .map(|(face, moved)| piece(face, &moved))
        .collect()
}

fn piece(face: &Face, moved: &[u32]) -> Result<Piece, DecodeError> {
    let shapes = face.targets.iter().flat_map(|target| {
        target.deltas.iter().map(|delta| Contribution {
            vertex: moved.partition_point(|&vertex| vertex < delta.vertex) as u32,
            flex: target.flex,
            position: delta.position,
            normal: delta.normal,
        })
    });
    let shapes = MorphPage::new(moved.len() as u32, face.names.len() as u32, shapes);
    Ok(Piece {
        rig: FaceRig::compile(&flex(face)?)?,
        shapes: shapes.map_err(|error| DecodeError::InvalidValue(error.to_string()))?,
    })
}

fn flex(face: &Face) -> Result<Flex, DecodeError> {
    let controllers = face.controllers.iter().map(|control| Controller {
        name: control.name.clone(),
        min: control.min,
        max: control.max,
    });
    let rules = face.rules.iter().map(|rule| {
        let ops = rule.ops.iter().map(|&op| step(op));
        Ok((usize::from(rule.flex), ops.collect::<Result<_, _>>()?))
    });
    Ok(Flex {
        descs: face.names.clone(),
        controllers: controllers.collect(),
        rules: rules.collect::<Result<_, DecodeError>>()?,
    })
}

fn step(op: Cooked) -> Result<Op, DecodeError> {
    Ok(match op {
        Cooked::Constant(value) => Op::Const(value),
        Cooked::Controller(index) => Op::Fetch1(usize::from(index)),
        Cooked::Flex(index) => Op::Fetch2(usize::from(index)),
        Cooked::Add => Op::Add,
        Cooked::Sub => Op::Sub,
        Cooked::Mul => Op::Mul,
        Cooked::Div => Op::Div,
        Cooked::Neg => Op::Neg,
        Cooked::Max => Op::Max,
        Cooked::Min => Op::Min,
        // No model of this build has one.
        Cooked::NWay(_) => return Err(DecodeError::InvalidFormat("five-input face rule")),
    })
}
