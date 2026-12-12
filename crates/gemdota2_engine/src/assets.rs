use alloc::sync::Arc;
use gemdota2_assets::{Assets, Completion, Epoch, Error, Pack, Request};

pub enum AssetEvent {
    Mount(Arc<Pack>),
    Ready(Completion),
    FetchFailed(Request),
    Rejected(Request),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetError {
    NoMount,
    Duplicate,
    InvalidRequest,
    EpochExhausted,
}

#[derive(Default)]
pub(crate) struct Resources {
    generation: u64,
    mount: Option<(Arc<Pack>, Assets)>,
    pub stale: u64,
}

impl Resources {
    pub fn active(&self) -> Option<&Assets> {
        Some(&self.mount.as_ref()?.1)
    }

    pub fn apply(&mut self, event: AssetEvent) -> Result<(), AssetError> {
        if let AssetEvent::Mount(pack) = event {
            self.generation = self
                .generation
                .checked_add(1)
                .ok_or(AssetError::EpochExhausted)?;
            let assets = Assets::new(&pack, Epoch::new(self.generation));
            self.mount = Some((pack, assets));
            return Ok(());
        }
        let (pack, assets) = self.mount.as_mut().ok_or(AssetError::NoMount)?;
        let result = match event {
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
