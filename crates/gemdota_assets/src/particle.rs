//! A resource closure. Dependencies appear once in the index. The original
//! VPCF still owns repeated children, order, conditions, CPs and delays.
use crate::{
    Error, Link, Material, Model, Result, SourceParticle, SourceSnapshot, Texture, Tier,
    schema::Id, wire::wire,
};

#[derive(Clone, Debug)]
pub struct ParticleSet {
    pub root: Link<SourceParticle>,
    pub systems: Vec<Link<SourceParticle>>,
    pub snapshots: Vec<Link<SourceSnapshot>>,
    pub materials: Vec<Link<Material>>,
    pub models: Vec<Link<Model>>,
    pub textures: Vec<Link<Texture>>,
}
wire!(ParticleSet {
    root,
    systems,
    snapshots,
    materials,
    models,
    textures
});

impl ParticleSet {
    pub(crate) fn validate(&self, _: Tier) -> Result<Vec<Id>> {
        if !self.systems.contains(&self.root) || self.systems.len() > 4096 {
            return Err(Error::Invalid("particle root or system count"));
        }
        let mut refs = Vec::new();
        refs.extend(self.systems.iter().map(|v| v.id()));
        refs.extend(self.snapshots.iter().map(|v| v.id()));
        refs.extend(self.materials.iter().map(|v| v.id()));
        refs.extend(self.models.iter().map(|v| v.id()));
        refs.extend(self.textures.iter().map(|v| v.id()));
        if refs.len() > 65536 {
            return Err(Error::Limit("particle dependencies"));
        }
        Ok(refs)
    }
}
