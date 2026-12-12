//! Cook policy. Roots and discovered dependencies share one ordered work list.
//! Importers enqueue children in lower graph strata, so each runs exactly once.
use std::collections::BTreeMap;

use super::{
    Install,
    install::{compiled, validate_path},
    texture,
};
use crate::{
    Asset, Encoded, Error, Identity, Link, Material, Model, Result, SourceModel, Texture, Tier,
    Writer,
    schema::Id,
    texture::{Class, Role},
    wire::Wire,
};

pub struct Plan {
    tier: Tier,
    skip: u8,
    pending: BTreeMap<Id, Job>,
}

struct Job {
    path: String,
    task: Task,
}

enum Task {
    Model(Link<Model>, Class),
    Original(Link<SourceModel>),
    Texture(Link<Texture>, Class, Role),
    Material(Link<Material>, Class),
}

pub struct Cooked {
    pub identity: Identity,
    pub bytes: Encoded,
    /// Explicit absent entries, retained for the asset coverage report.
    pub missing: Vec<String>,
}

impl Plan {
    pub fn new(tier: Tier, skip_top_mips: u8) -> Self {
        Self {
            tier,
            skip: skip_top_mips,
            pending: BTreeMap::new(),
        }
    }

    pub fn model(&mut self, path: &str, class: Class) -> Result<Link<Model>> {
        self.schedule(path, &[class as u8], |key| Task::Model(key, class))
    }
    pub fn source_model(&mut self, path: &str) -> Result<Link<SourceModel>> {
        self.schedule(path, &[], Task::Original)
    }

    pub fn texture(&mut self, path: &str, class: Class, role: Role) -> Result<Link<Texture>> {
        self.schedule(path, &[class as u8, role as u8], |key| {
            Task::Texture(key, class, role)
        })
    }

    pub fn material(&mut self, path: &str, class: Class) -> Result<Link<Material>> {
        self.schedule(path, &[class as u8], |key| Task::Material(key, class))
    }

    fn schedule<T: Asset>(
        &mut self,
        path: &str,
        variant: &[u8],
        task: impl FnOnce(Link<T>) -> Task,
    ) -> Result<Link<T>> {
        let path = compiled(path);
        validate_path(&path)?;
        let mut hash = blake3::Hasher::new_derive_key("gemdota2 logical resource v1");
        hash.update(path.as_bytes()).update(&[0]).update(variant);
        let key = Link::from_digest(*hash.finalize().as_bytes().first_chunk().expect("128 bits"));
        if self.pending.len() >= 1 << 18 {
            return Err(Error::Limit("cook queue"));
        }
        self.pending.entry(key.id()).or_insert_with(|| Job {
            path,
            task: task(key),
        });
        Ok(key)
    }

    pub fn identity(&self, install: &Install, digest: [u8; 32]) -> Identity {
        let mut bytes = vec![self.skip];
        let archives = install
            .packages()
            .map(|p| p.dir_path().to_owned())
            .collect::<Vec<_>>();
        archives.write(&mut bytes);
        for id in self.pending.keys() {
            id.write(&mut bytes);
        }
        Identity::new(digest, *blake3::hash(&bytes).as_bytes(), self.tier)
    }

    pub fn cook(mut self, install: &Install, digest: [u8; 32]) -> Result<Cooked> {
        let identity = self.identity(install, digest);
        let mut writer = Writer::new(identity, 8 << 20)?;
        let mut missing = Vec::new();
        while let Some((_, job)) = self.pending.pop_last() {
            if !install.contains(&job.path) {
                match job.task {
                    Task::Model(key, ..) => writer.missing(key)?,
                    Task::Original(key) => writer.missing(key)?,
                    Task::Texture(key, ..) => writer.missing(key)?,
                    Task::Material(key, ..) => writer.missing(key)?,
                }
                missing.push(job.path);
                continue;
            }
            self.import(install, &job, &mut writer)
                .map_err(|source| Error::Import {
                    path: job.path,
                    source: Box::new(source),
                })?;
        }
        Ok(Cooked {
            identity,
            bytes: writer.finish()?,
            missing,
        })
    }

    fn import(&mut self, install: &Install, job: &Job, writer: &mut Writer) -> Result<()> {
        match job.task {
            Task::Original(key) => writer.insert(
                key,
                &SourceModel {
                    bytes: install.read(&job.path)?,
                },
            ),
            Task::Model(key, class) => {
                let source = self.source_model(&job.path)?;
                let model = install.resource(&job.path, |r| {
                    super::models::read(install, r, source, class, self)
                })?;
                writer.insert(key, &model)
            }
            Task::Texture(key, class, role) => {
                let source = install.read(&job.path)?;
                writer.insert(key, &texture(&source, self.tier, class, role, self.skip)?)
            }
            Task::Material(key, class) => {
                let material =
                    install.resource(&job.path, |r| super::materials::read(r, self, class))?;
                writer.insert(key, &material)
            }
        }
    }
}
