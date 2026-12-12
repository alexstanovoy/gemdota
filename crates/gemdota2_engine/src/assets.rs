use alloc::{collections::BTreeMap, sync::Arc};
use bota_proto::UnitTemplateId;
use gemdota2_assets::{Appearance, AssetKey, AssetState, Model, SourceModel};
use gemdota2_assets::{Assets, Completion, Epoch, Error, Pack, Request};

pub enum AssetEvent {
    Mount(Arc<Pack>),
    Bind {
        epoch: Epoch,
        template: UnitTemplateId,
        key: AssetKey<Appearance>,
    },
    Ready(Completion),
    FetchFailed(Request),
    Rejected(Request),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetError {
    NoMount,
    Pending,
    Missing,
    WrongTemplate,
    Duplicate,
    InvalidRequest,
    EpochExhausted,
}

impl ResidentAppearance<'_> {
    pub fn template(&self) -> UnitTemplateId {
        self.template
    }
}

pub struct ResidentAppearance<'a> {
    template: UnitTemplateId,
    pub appearance: &'a Appearance,
    pub model: &'a Model,
    pub source: &'a SourceModel,
}

fn require<T>(state: AssetState<'_, T>) -> Result<&T, AssetError> {
    match state {
        AssetState::Ready(t) => Ok(t),
        AssetState::Pending => Err(AssetError::Pending),
        AssetState::Missing(_) => Err(AssetError::Missing),
    }
}

#[derive(Default)]
pub(crate) struct Resources {
    generation: u64,
    bindings: BTreeMap<UnitTemplateId, AssetKey<Appearance>>,
    mount: Option<(Arc<Pack>, Assets)>,
    pub stale: u64,
}

impl Resources {
    pub fn pack(&self) -> Option<&Pack> {
        Some(&self.mount.as_ref()?.0)
    }

    pub fn active(&self) -> Option<&Assets> {
        Some(&self.mount.as_ref()?.1)
    }

    pub fn resolve(
        &self,
        body: &crate::api::UnitSample<'_>,
    ) -> Result<ResidentAppearance<'_>, AssetError> {
        let template = body.observation().template.ok_or(AssetError::Missing)?;
        let (pack, assets) = self.mount.as_ref().ok_or(AssetError::NoMount)?;
        let key = *self.bindings.get(&template).ok_or(AssetError::Missing)?;
        let appearance = require(assets.get(key))?;
        let model =
            require(assets.get(pack.key(appearance.base.model).ok_or(AssetError::Missing)?))?;
        let source = require(assets.get(pack.key(model.source).ok_or(AssetError::Missing)?))?;
        Ok(ResidentAppearance {
            template,
            appearance,
            model,
            source,
        })
    }

    pub fn apply(&mut self, event: AssetEvent) -> Result<(), AssetError> {
        if let AssetEvent::Mount(pack) = event {
            self.generation = self
                .generation
                .checked_add(1)
                .ok_or(AssetError::EpochExhausted)?;
            let assets = Assets::new(&pack, Epoch::new(self.generation));
            self.bindings.clear();
            self.mount = Some((pack, assets));
            return Ok(());
        }
        let (pack, assets) = self.mount.as_mut().ok_or(AssetError::NoMount)?;
        let result = match event {
            AssetEvent::Bind {
                epoch,
                template,
                key,
            } => {
                if epoch != assets.epoch() {
                    Err(Error::Stale)
                } else {
                    let appearance = require(assets.get(key))?;
                    if !template
                        .key()
                        .is_some_and(|name| appearance.template.matches(name))
                    {
                        return Err(AssetError::WrongTemplate);
                    }
                    self.bindings.insert(template, key);
                    Ok(())
                }
            }
            AssetEvent::Ready(completion) => assets.publish(completion),
            AssetEvent::FetchFailed(request) => assets.failed(pack, request, false),
            AssetEvent::Rejected(request) => assets.failed(pack, request, true),
            AssetEvent::Mount(_) => unreachable!("mount handled above"),
        };
        match result {
            Ok(()) => Ok(()),
            Err(Error::Stale) => {
                self.stale = self.stale.saturating_add(1);
                Ok(())
            }
            Err(Error::Duplicate) => Err(AssetError::Duplicate),
            Err(_) => Err(AssetError::InvalidRequest),
        }
    }
}
