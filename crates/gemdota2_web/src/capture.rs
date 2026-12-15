//! Dev/test-only headless WebGPU deterministic frame capture entry points.
//! Compiled strictly behind `snapshot` + `deterministic-render` on `wasm32`,
//! and rejected in production builds by `tools/product_guard.rs`.
use gemdota2_assets::{
    Completion, Descriptor, Request,
    web::{Budget, Manifest, WebPack},
};
use gemdota2_present::api::{
    CaptureSession, CaptureSpec, Clock, Manual, Match, Presenter, execute_capture,
    execute_capture_cached, gpu,
};
use js_sys::{Function, Object, Promise, Reflect, Uint8Array};
use std::{cell::RefCell, collections::BTreeMap};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

/// Captured frame JSON + canonical RGBA8 pixels returned across the wasm-bindgen boundary.
#[wasm_bindgen]
pub struct CaptureOutput {
    json: String,
    rgba8: Vec<u8>,
}

#[wasm_bindgen]
impl CaptureOutput {
    #[wasm_bindgen(getter)]
    pub fn json(&self) -> String {
        self.json.clone()
    }

    #[wasm_bindgen(getter)]
    pub fn rgba8(&self) -> Uint8Array {
        Uint8Array::from(self.rgba8.as_slice())
    }
}

enum RunnerPack {
    Pending {
        desc: Box<Descriptor>,
        manifest: Manifest,
    },
    Loaded {
        desc: Box<Descriptor>,
        web_pack: WebPack,
        requests: Vec<Request>,
        shards: BTreeMap<usize, Completion>,
    },
}

/// Reusable headless WebGPU capture runner holding one WebGPU device, a
/// `CaptureSession` cache, and a verified decoded HTTP-206 pack bundle across
/// isolated per-spec `Presenter` runs.
#[wasm_bindgen]
pub struct WebCaptureRunner {
    device: wgpu::Device,
    queue: wgpu::Queue,
    session: RefCell<Option<CaptureSession>>,
    adapter_label: String,
    pack: Option<RunnerPack>,
}

#[wasm_bindgen]
impl WebCaptureRunner {
    pub async fn init() -> Result<WebCaptureRunner, JsValue> {
        #[wasm_bindgen]
        extern "C" {
            #[wasm_bindgen(js_namespace = console, js_name = error)]
            fn console_error(msg: &str);
        }
        std::panic::set_hook(Box::new(|info| {
            console_error(&format!("WASM PANIC: {info}"));
        }));
        let ctx = gpu::request_headless(Some("gemdota2-web-capture"), true)
            .await
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        ctx.device.on_uncaptured_error(std::sync::Arc::new(|err| {
            console_error(&format!("WebGPU uncaptured error: {err}"));
        }));
        let adapter_label = format!(
            "{:?} ({:?}, {:?}, {:?})",
            ctx.info.name,
            ctx.info.device_type,
            ctx.info.backend,
            ctx.tier.expect("compression tier required")
        );
        let session = CaptureSession::new(ctx.device.clone(), ctx.queue.clone());
        Ok(WebCaptureRunner {
            device: ctx.device,
            queue: ctx.queue,
            session: RefCell::new(Some(session)),
            adapter_label,
            pack: None,
        })
    }

    pub fn adapter_info(&self) -> String {
        self.adapter_label.clone()
    }

    pub fn begin_pack(
        &mut self,
        desc_bytes: &[u8],
        manifest_bytes: &[u8],
    ) -> Result<Vec<u64>, JsValue> {
        let desc = Descriptor::decode(desc_bytes)
            .map_err(|e| JsValue::from_str(&format!("descriptor: {e}")))?;
        let manifest = Manifest::decode(manifest_bytes, desc.identity, Budget::MATCH)
            .map_err(|e| JsValue::from_str(&format!("manifest: {e}")))?;
        let range = manifest.index();
        let out = vec![range.offset(), range.byte_len() as u64, manifest.byte_len()];
        self.pack = Some(RunnerPack::Pending {
            desc: Box::new(desc),
            manifest,
        });
        Ok(out)
    }

    pub fn mount_pack_index(
        &mut self,
        status: u16,
        content_range: &str,
        index_bytes: &[u8],
    ) -> Result<Vec<u64>, JsValue> {
        let Some(RunnerPack::Pending { desc, manifest }) = self.pack.take() else {
            return Err(JsValue::from_str(
                "begin_pack must be called before mount_pack_index",
            ));
        };
        let web_pack = manifest
            .open(status, content_range, index_bytes)
            .map_err(|e| JsValue::from_str(&format!("pack index: {e}")))?;
        if web_pack.pack().graph() != desc.graph {
            return Err(JsValue::from_str("pack graph mismatch with descriptor"));
        }
        let requests: Vec<Request> = web_pack
            .pack()
            .requests(gemdota2_assets::Epoch::new(1))
            .collect();
        let mut ranges = Vec::with_capacity(requests.len() * 3);
        for (ordinal, &req) in requests.iter().enumerate() {
            let range = web_pack
                .range(req)
                .map_err(|e| JsValue::from_str(&format!("shard range: {e}")))?;
            ranges.push(ordinal as u64);
            ranges.push(range.offset());
            ranges.push(range.byte_len() as u64);
        }
        self.pack = Some(RunnerPack::Loaded {
            desc,
            web_pack,
            requests,
            shards: BTreeMap::new(),
        });
        Ok(ranges)
    }

    pub fn push_pack_shard(
        &mut self,
        ordinal: u32,
        status: u16,
        content_range: &str,
        bytes: &[u8],
    ) -> Result<(), JsValue> {
        let Some(RunnerPack::Loaded {
            web_pack,
            requests,
            shards,
            ..
        }) = &mut self.pack
        else {
            return Err(JsValue::from_str("pack index not mounted"));
        };
        let idx = ordinal as usize;
        let req = *requests
            .get(idx)
            .ok_or_else(|| JsValue::from_str(&format!("shard ordinal {ordinal} out of range")))?;
        web_pack
            .range(req)
            .and_then(|r| r.check_headers(status, content_range, bytes.len()))
            .map_err(|e| JsValue::from_str(&format!("shard {ordinal} headers: {e}")))?;
        // Verify BLAKE3 shard digest and retain immutable decoded pages (Arc<[Page]>) directly.
        let completion = web_pack
            .pack()
            .decode(req, bytes)
            .map_err(|e| JsValue::from_str(&format!("shard {ordinal} verify: {e}")))?;
        shards.insert(idx, completion);
        Ok(())
    }

    pub async fn capture(
        &self,
        spec_json: &str,
        recording_bytes: &[u8],
    ) -> Result<CaptureOutput, JsValue> {
        let spec = CaptureSpec::from_json(spec_json)
            .map_err(|e| JsValue::from_str(&format!("spec: {e}")))?;
        let (mut presenter, base) = self.mount_presenter(&spec, recording_bytes)?;
        let mut session = self
            .session
            .borrow_mut()
            .take()
            .ok_or_else(|| JsValue::from_str("concurrent web capture in progress"))?;
        let result = execute_capture_cached(
            &mut session,
            &mut presenter,
            base,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            &spec,
            "web-webgpu",
        )
        .await;
        *self.session.borrow_mut() = Some(session);
        let capture = result.map_err(|e| JsValue::from_str(&format!("execute capture: {e}")))?;
        let json = capture
            .to_json()
            .map_err(|e| JsValue::from_str(&format!("encode json: {e}")))?;
        Ok(CaptureOutput {
            json,
            rgba8: capture.rgba8,
        })
    }

    /// Execute one cold, uncached capture (bypassing `CaptureSession` device/hydration/scene caches)
    /// for automated cold-vs-warm bitwise parity verification on Chromium WebGPU.
    pub async fn capture_cold(
        &self,
        spec_json: &str,
        recording_bytes: &[u8],
    ) -> Result<CaptureOutput, JsValue> {
        let spec = CaptureSpec::from_json(spec_json)
            .map_err(|e| JsValue::from_str(&format!("spec: {e}")))?;
        let (mut presenter, base) = self.mount_presenter(&spec, recording_bytes)?;
        let capture = execute_capture(
            &mut presenter,
            base,
            &self.device,
            &self.queue,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            &spec,
            "web-webgpu",
        )
        .await
        .map_err(|e| JsValue::from_str(&format!("execute cold capture: {e}")))?;
        let json = capture
            .to_json()
            .map_err(|e| JsValue::from_str(&format!("encode json: {e}")))?;
        Ok(CaptureOutput {
            json,
            rgba8: capture.rgba8,
        })
    }

    fn mount_presenter(
        &self,
        spec: &CaptureSpec,
        recording_bytes: &[u8],
    ) -> Result<(Presenter, gemdota2_present::api::Instant), JsValue> {
        let Some(RunnerPack::Loaded {
            desc,
            web_pack,
            shards,
            ..
        }) = &self.pack
        else {
            return Err(JsValue::from_str("pack must be loaded before capture"));
        };
        let mut clock = Clock::new(Manual::default());
        let base = clock
            .now()
            .map_err(|e| JsValue::from_str(&format!("clock: {e:?}")))?;
        let session = if spec.scene.is_match() {
            Match::recording(recording_bytes.to_vec(), base, spec.perspective.to_engine())
                .map_err(|e| JsValue::from_str(&format!("open recording: {e}")))?
        } else {
            Match::network()
        };
        let mut presenter = Presenter::new(session, base, spec.viewport);
        let epoch = presenter
            .mount_pack(base, web_pack.shared(), Some((**desc).clone()))
            .map_err(|e| JsValue::from_str(&format!("mount pack: {e}")))?;
        let reqs: Vec<Request> = web_pack.pack().requests(epoch).collect();
        for (idx, req) in reqs.into_iter().enumerate() {
            if let Some(stored) = shards.get(&idx) {
                let completion = stored
                    .rebind(req)
                    .map_err(|e| JsValue::from_str(&format!("rebind shard {idx}: {e}")))?;
                presenter
                    .on_pack_ready(base, completion)
                    .map_err(|e| JsValue::from_str(&format!("publish shard {idx}: {e}")))?;
            } else {
                presenter
                    .on_pack_failed(base, req, false)
                    .map_err(|e| JsValue::from_str(&format!("missing shard {idx}: {e}")))?;
            }
        }
        Ok((presenter, base))
    }
}

/// Standalone deterministic capture entry point: mounts `pack_base_url` over
/// HTTP 206 range requests, steps `Presenter` for `spec_json`, and returns
/// structured `FrameCapture` JSON + canonical RGBA8 pixels.
#[wasm_bindgen]
pub async fn capture_frame(
    spec_json: &str,
    recording_bytes: &[u8],
    pack_base_url: &str,
) -> Result<CaptureOutput, JsValue> {
    let mut runner = WebCaptureRunner::init().await?;
    let root = pack_base_url.trim_end_matches('/');
    let (_, _, desc_bytes) = fetch_bytes(&format!("{root}/pack.desc"), None).await?;
    let (_, _, manifest_bytes) = fetch_bytes(&format!("{root}/pack.manifest"), None).await?;
    let index_meta = runner.begin_pack(&desc_bytes, &manifest_bytes)?;
    let bin_url = format!("{root}/pack.bin");
    let (idx_status, idx_range, idx_bytes) =
        fetch_bytes(&bin_url, Some((index_meta[0], index_meta[1]))).await?;
    let flat = runner.mount_pack_index(idx_status, &idx_range, &idx_bytes)?;
    for chunk in flat.as_chunks::<3>().0 {
        let ordinal = chunk[0] as u32;
        let offset = chunk[1];
        let len = chunk[2];
        let (status, range, bytes) = fetch_bytes(&bin_url, Some((offset, len))).await?;
        runner.push_pack_shard(ordinal, status, &range, &bytes)?;
    }
    runner.capture(spec_json, recording_bytes).await
}

async fn fetch_bytes(
    url: &str,
    range: Option<(u64, u64)>,
) -> Result<(u16, String, Vec<u8>), JsValue> {
    let global = js_sys::global();
    let fetch_val = Reflect::get(&global, &JsValue::from_str("fetch"))?;
    let fetch_fn: Function = fetch_val
        .dyn_into()
        .map_err(|_| JsValue::from_str("global fetch unavailable"))?;
    let init = Object::new();
    Reflect::set(
        &init,
        &JsValue::from_str("cache"),
        &JsValue::from_str("no-store"),
    )?;
    if let Some((offset, len)) = range {
        let end = offset
            .checked_add(len)
            .and_then(|v| v.checked_sub(1))
            .ok_or_else(|| JsValue::from_str("invalid HTTP range"))?;
        let headers = Object::new();
        Reflect::set(
            &headers,
            &JsValue::from_str("Range"),
            &JsValue::from_str(&format!("bytes={offset}-{end}")),
        )?;
        Reflect::set(&init, &JsValue::from_str("headers"), &headers)?;
    }
    let promise: Promise = fetch_fn
        .call2(&global, &JsValue::from_str(url), &init)?
        .dyn_into()?;
    let response = JsFuture::from(promise).await?;
    let status = Reflect::get(&response, &JsValue::from_str("status"))?
        .as_f64()
        .unwrap_or(0.0) as u16;
    let headers_obj = Reflect::get(&response, &JsValue::from_str("headers"))?;
    let get_hdr: Function = Reflect::get(&headers_obj, &JsValue::from_str("get"))?.dyn_into()?;
    let content_range = get_hdr
        .call1(&headers_obj, &JsValue::from_str("Content-Range"))?
        .as_string()
        .unwrap_or_default();
    let ab_fn: Function = Reflect::get(&response, &JsValue::from_str("arrayBuffer"))?.dyn_into()?;
    let ab_promise: Promise = ab_fn.call0(&response)?.dyn_into()?;
    let ab = JsFuture::from(ab_promise).await?;
    let bytes = Uint8Array::new(&ab).to_vec();
    Ok((status, content_range, bytes))
}
