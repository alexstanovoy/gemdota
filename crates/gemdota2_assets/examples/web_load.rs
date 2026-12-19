//! Thin wasm adapter used only by the loopback load measurement. Identity and
//! tier are pinned by the host, never inferred from the response.
#![cfg(target_arch = "wasm32")]
use gemdota2_assets::{
    Assets, Epoch, Identity, Request, Tier,
    web::{Budget, ByteRange, Manifest, WebPack},
};
use wasm_bindgen::prelude::*;

type Result<T> = std::result::Result<T, JsError>;

#[wasm_bindgen]
pub struct Loader {
    manifest: Manifest,
    mounted: Option<Mounted>,
}

struct Mounted {
    web: WebPack,
    requests: Vec<Request>,
    assets: Assets,
}

impl Loader {
    fn range(&self, ordinal: usize) -> Result<ByteRange> {
        if ordinal == 0 {
            return Ok(self.manifest.index());
        }
        let mount = self
            .mounted
            .as_ref()
            .ok_or_else(|| JsError::new("index pending"))?;
        let req = mount
            .requests
            .get(ordinal - 1)
            .ok_or_else(|| JsError::new("unknown request"))?;
        Ok(mount.web.range(*req)?)
    }
}

#[wasm_bindgen]
impl Loader {
    #[wasm_bindgen(constructor)]
    pub fn new(pins: &[u8], tier: &str, boot: bool) -> Result<Loader> {
        let tier = match tier {
            "bc" => Tier::Bc,
            "astc" => Tier::Astc,
            "etc2" => Tier::Etc2,
            _ => return Err(JsError::new("unknown tier")),
        };
        let (cooker, rest) = pins
            .split_first_chunk()
            .ok_or_else(|| JsError::new("missing cooker digest"))?;
        let (install, rest) = rest
            .split_first_chunk()
            .ok_or_else(|| JsError::new("missing install digest"))?;
        let (recipe, bytes) = rest
            .split_first_chunk()
            .ok_or_else(|| JsError::new("missing recipe digest"))?;
        let manifest = Manifest::decode(
            bytes,
            Identity::new(*cooker, *install, *recipe, tier),
            if boot {
                Budget::FIRST_FRAME
            } else {
                Budget::MATCH
            },
        )?;
        Ok(Loader {
            manifest,
            mounted: None,
        })
    }
    pub fn header(&self, ordinal: usize) -> Result<String> {
        Ok(self.range(ordinal)?.header())
    }
    pub fn check(&self, ordinal: usize, status: u16, range: &str, size: usize) -> Result<()> {
        Ok(self.range(ordinal)?.check_headers(status, range, size)?)
    }
    pub fn receive(
        &mut self,
        ordinal: usize,
        status: u16,
        range: &str,
        bytes: &[u8],
    ) -> Result<()> {
        if ordinal == 0 {
            if self.mounted.is_some() {
                return Err(JsError::new("duplicate index"));
            }
            let web = self.manifest.open(status, range, bytes)?;
            let assets = Assets::new(web.pack(), Epoch::new(1));
            let requests = web.pack().requests(assets.epoch()).collect();
            self.mounted = Some(Mounted {
                web,
                assets,
                requests,
            });
            return Ok(());
        }
        let mount = self
            .mounted
            .as_mut()
            .ok_or_else(|| JsError::new("index pending"))?;
        let req = mount
            .requests
            .get(ordinal - 1)
            .ok_or_else(|| JsError::new("unknown request"))?;
        let completion = mount.web.decode(*req, status, range, bytes)?;
        mount.assets.publish(completion)?;
        Ok(())
    }

    pub fn shards(&self) -> usize {
        self.mounted.as_ref().map_or(0, |s| s.requests.len())
    }
    pub fn ready(&self) -> Result<usize> {
        let mount = self
            .mounted
            .as_ref()
            .ok_or_else(|| JsError::new("index pending"))?;
        let counts = mount.assets.census();
        if counts.pending != 0 {
            return Err(JsError::new("pending assets"));
        }
        Ok(counts.ready)
    }
    pub fn missing(&self) -> usize {
        self.mounted
            .as_ref()
            .map_or(0, |s| s.assets.census().missing)
    }
    pub fn resident(&self) -> u64 {
        self.mounted
            .as_ref()
            .map_or(0, |s| s.assets.census().resident_bytes)
    }
}
