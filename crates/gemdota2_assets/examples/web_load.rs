//! Thin wasm adapter for Pack v13 CAS store measurement probes.
#![cfg(target_arch = "wasm32")]
use gemdota2_assets::{
    Assets, Epoch, Pack, Request,
    web::{Budget, bundle_rel_url, check_bundle_http_headers, check_pack_budget},
};
use wasm_bindgen::prelude::*;

type Result<T> = std::result::Result<T, JsError>;

#[wasm_bindgen]
pub struct Loader {
    pack: Pack,
    requests: Vec<Request>,
    assets: Assets,
}

#[wasm_bindgen]
impl Loader {
    #[wasm_bindgen(constructor)]
    pub fn new(manifest_bytes: &[u8], expected_root_b3: &[u8], boot: bool) -> Result<Loader> {
        let root: [u8; 32] = expected_root_b3
            .try_into()
            .map_err(|_| JsError::new("expected 32-byte root digest"))?;
        let pack = Pack::open_manifest(manifest_bytes, Some(root), None)?;
        check_pack_budget(
            &pack,
            if boot {
                Budget::FIRST_FRAME
            } else {
                Budget::MATCH
            },
        )?;
        let assets = Assets::new(&pack, Epoch::new(1));
        let requests = pack.requests(assets.epoch()).collect();
        Ok(Loader {
            pack,
            requests,
            assets,
        })
    }

    pub fn bundle_url(&self, ordinal: usize) -> Result<String> {
        let req = self
            .requests
            .get(ordinal)
            .ok_or_else(|| JsError::new("unknown bundle"))?;
        Ok(bundle_rel_url(req.digest()))
    }

    pub fn check(&self, ordinal: usize, status: u16, content_length: usize) -> Result<()> {
        let req = self
            .requests
            .get(ordinal)
            .ok_or_else(|| JsError::new("unknown bundle"))?;
        Ok(check_bundle_http_headers(*req, status, content_length)?)
    }

    pub fn receive(&mut self, ordinal: usize, status: u16, bytes: &[u8]) -> Result<()> {
        let req = self
            .requests
            .get(ordinal)
            .ok_or_else(|| JsError::new("unknown bundle"))?;
        check_bundle_http_headers(*req, status, bytes.len())?;
        let completion = self.pack.decode(*req, bytes)?;
        self.assets.publish(completion)?;
        Ok(())
    }

    pub fn bundles(&self) -> usize {
        self.requests.len()
    }

    pub fn ready(&self) -> Result<usize> {
        let counts = self.assets.census();
        if counts.pending != 0 {
            return Err(JsError::new("pending assets"));
        }
        Ok(counts.ready)
    }

    pub fn missing(&self) -> usize {
        self.assets.census().missing
    }

    pub fn resident(&self) -> u64 {
        self.assets.census().resident_bytes
    }
}
