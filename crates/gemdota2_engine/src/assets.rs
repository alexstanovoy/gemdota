use alloc::{collections::BTreeMap, sync::Arc};
use dotaoss_proto::{MapId, UnitTemplateId};
use gemdota2_assets::{
    Appearance, AssetKey, AssetState, Assets, BootDescriptor, BucketId, BucketRole, Completion,
    Epoch, Error, MatchDescriptor, Model, Pack, PlacedUnit, Request, SourceModel, TemplateId,
};

pub enum AssetEvent {
    Mount {
        pack: Arc<Pack>,
    },
    Bind {
        epoch: Epoch,
        template: UnitTemplateId,
        key: AssetKey<Appearance>,
    },
    Ready(Completion),
    FetchFailed(Request),
    Rejected(Request),
    /// Release CPU GPU/rig bulk payloads strictly for individual consumed pack entry slots whose
    /// GPU upload or rig decode has completed.
    ReleaseBlobs {
        slots: alloc::vec::Vec<usize>,
        max_repack_bytes: usize,
    },
    /// Advance the deterministic LRU clock and mark active buckets as recently used.
    TouchBuckets(alloc::vec::Vec<BucketId>),
    /// Evict buckets back to `Pending` so `Loader` can cleanly re-fetch them on re-entry.
    EvictBuckets(alloc::vec::Vec<BucketId>),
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

struct Mounted {
    pack: Arc<Pack>,
    assets: Assets,
}

impl Mounted {
    fn holds_sounds(&self, bucket: BucketId) -> bool {
        let bucket = self.pack.buckets().get(bucket.index());
        bucket.is_some_and(|bucket| bucket.role == BucketRole::Audio)
    }

    /// Whether `event` is about sounds alone, which no screen is built from.
    fn only_heard(&self, event: &AssetEvent) -> bool {
        match event {
            AssetEvent::Ready(completion) => self.holds_sounds(completion.request().bucket()),
            AssetEvent::FetchFailed(request) | AssetEvent::Rejected(request) => {
                self.holds_sounds(request.bucket())
            }
            AssetEvent::EvictBuckets(buckets) => buckets.iter().all(|&b| self.holds_sounds(b)),
            _ => false,
        }
    }
}

#[derive(Default)]
pub(crate) struct Resources {
    generation: u64,
    /// Grows when something a screen may be built from arrives, fails or leaves.
    residency_version: u64,
    /// The same for sounds. A match fetches them all the time, and no screen looks again for one.
    sounds_version: u64,
    bindings: BTreeMap<UnitTemplateId, AssetKey<Appearance>>,
    appearances: BTreeMap<TemplateId, AssetKey<Appearance>>,
    mount: Option<Mounted>,
    pub stale: u64,
}

impl Resources {
    pub fn pack(&self) -> Option<&Pack> {
        Some(&self.mount.as_ref()?.pack)
    }

    pub fn active(&self) -> Option<&Assets> {
        Some(&self.mount.as_ref()?.assets)
    }

    pub fn boot_descriptor(&self) -> Option<&BootDescriptor> {
        let mounted = self.mount.as_ref()?;
        mounted.assets.boot_descriptor(&mounted.pack)
    }

    /// The units a map places itself.
    pub fn placed_units(&self, map: MapId) -> &[PlacedUnit] {
        let maps = self.boot_descriptor().map(|boot| &boot.maps);
        maps.into_iter()
            .flatten()
            .find(|assets| assets.map_id == map.0)
            .map_or(&[], |assets| &assets.placed_units)
    }

    pub fn match_descriptor(&self) -> Option<&MatchDescriptor> {
        let mounted = self.mount.as_ref()?;
        mounted.assets.match_descriptor(&mounted.pack)
    }

    pub fn residency_version(&self) -> u64 {
        self.residency_version
    }

    pub fn sounds_version(&self) -> u64 {
        self.sounds_version
    }

    pub fn appearance_key_by_name(&self, key: &str) -> Option<AssetKey<Appearance>> {
        let mounted = self.mount.as_ref()?;
        let id = TemplateId::named(key);
        let asset_key = *self.appearances.get(&id)?;
        match mounted.assets.get(asset_key) {
            AssetState::Ready(_) => Some(asset_key),
            _ => None,
        }
    }

    pub fn appearance_by_name(&self, key: &str) -> Option<&Appearance> {
        let mounted = self.mount.as_ref()?;
        let id = TemplateId::named(key);
        let asset_key = *self.appearances.get(&id)?;
        match mounted.assets.get(asset_key) {
            AssetState::Ready(app) => Some(app),
            _ => None,
        }
    }

    pub fn resolve(
        &self,
        body: &crate::api::UnitSample<'_>,
    ) -> Result<ResidentAppearance<'_>, AssetError> {
        let template = body.observation().template.ok_or(AssetError::Missing)?;
        let mounted = self.mount.as_ref().ok_or(AssetError::NoMount)?;
        let key = *self.bindings.get(&template).ok_or(AssetError::Missing)?;
        let appearance = require(mounted.assets.get(key))?;
        let model = require(
            mounted.assets.get(
                mounted
                    .pack
                    .key(appearance.base.model)
                    .ok_or(AssetError::Missing)?,
            ),
        )?;
        let source_link = model.source.ok_or(AssetError::Missing)?;
        let source = require(
            mounted
                .assets
                .get(mounted.pack.key(source_link).ok_or(AssetError::Missing)?),
        )?;
        Ok(ResidentAppearance {
            template,
            appearance,
            model,
            source,
        })
    }

    pub fn apply(&mut self, event: AssetEvent) -> Result<(), AssetError> {
        if let AssetEvent::Mount { pack } = event {
            self.generation = self
                .generation
                .checked_add(1)
                .ok_or(AssetError::EpochExhausted)?;
            let assets = Assets::new(&pack, Epoch::new(self.generation));
            self.bindings.clear();
            self.appearances.clear();
            self.mount = Some(Mounted { pack, assets });
            self.residency_version = self.residency_version.saturating_add(1);
            return Ok(());
        }
        let mounted = self.mount.as_mut().ok_or(AssetError::NoMount)?;
        let only_heard = mounted.only_heard(&event);
        let result = match event {
            AssetEvent::Bind {
                epoch,
                template,
                key,
            } => {
                if epoch != mounted.assets.epoch() {
                    Err(Error::Stale)
                } else {
                    let appearance = require(mounted.assets.get(key))?;
                    if !template
                        .key()
                        .is_some_and(|name| appearance.template.matches(name))
                    {
                        return Err(AssetError::WrongTemplate);
                    }
                    self.bindings.insert(template, key);
                    Ok(false)
                }
            }
            AssetEvent::Ready(completion) => mounted.assets.publish(completion).map(|range| {
                // O(bucket entries) incremental appearance indexing; pick lowest AssetKey for order determinism.
                for key in mounted.pack.keys_in::<Appearance>(range) {
                    if let AssetState::Ready(appearance) = mounted.assets.get(key) {
                        self.appearances
                            .entry(appearance.template)
                            .and_modify(|existing| {
                                if key < *existing {
                                    *existing = key;
                                }
                            })
                            .or_insert(key);
                    }
                }
                true
            }),
            AssetEvent::FetchFailed(request) => mounted
                .assets
                .failed(&mounted.pack, request, false)
                .map(|()| true),
            AssetEvent::Rejected(request) => mounted
                .assets
                .failed(&mounted.pack, request, true)
                .map(|()| true),
            AssetEvent::ReleaseBlobs {
                slots,
                max_repack_bytes,
            } => {
                let _ = mounted.assets.release_consumed_entries_budgeted(
                    &mounted.pack,
                    &slots,
                    max_repack_bytes,
                );
                Ok(false)
            }
            AssetEvent::TouchBuckets(buckets) => {
                mounted.assets.touch_buckets(buckets);
                Ok(false)
            }
            AssetEvent::EvictBuckets(buckets) => {
                let mut freed = 0u64;
                for bid in buckets {
                    freed = freed.saturating_add(mounted.assets.evict_bucket(&mounted.pack, bid));
                }
                if freed > 0 {
                    self.appearances.retain(|_, &mut key| {
                        matches!(mounted.assets.get(key), AssetState::Ready(_))
                    });
                    self.bindings.retain(|_, &mut key| {
                        matches!(mounted.assets.get(key), AssetState::Ready(_))
                    });
                }
                Ok(freed > 0)
            }
            AssetEvent::Mount { .. } => unreachable!("mount handled above"),
        };
        match result {
            Ok(changed) => {
                let version = if only_heard {
                    &mut self.sounds_version
                } else {
                    &mut self.residency_version
                };
                *version = version.saturating_add(u64::from(changed));
                Ok(())
            }
            Err(Error::Stale) => {
                self.stale = self.stale.saturating_add(1);
                Ok(())
            }
            Err(Error::Duplicate) => Err(AssetError::Duplicate),
            Err(_) => Err(AssetError::InvalidRequest),
        }
    }
}
