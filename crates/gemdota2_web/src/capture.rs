//! Dev/test-only headless WebGPU deterministic frame capture & codec probe entry points.
//! Compiled strictly behind `snapshot` + `deterministic-render` on `wasm32`,
//! and rejected in production builds by `tools/product_guard.rs`.
use gemdota2_assets::{
    Codec, Completion, Compression, CurrentIndex, Epoch, Pack, Request,
    aligned::AlignedBufMut,
    format_hex32,
    pack::bundle::{FLAT_HEADER_LEN, decompress_frame, hash_blake3, parse_flat_header},
    parse_hex32,
};
use gemdota2_present::api::{
    CaptureSession, CaptureSpec, Clock, Manual, Match, Presenter, execute_capture,
    execute_capture_cached, gpu,
};
use js_sys::{Function, Object, Promise, Reflect, Uint8Array};
use std::{cell::RefCell, collections::BTreeMap, fmt::Write as _, sync::Arc};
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

struct RunnerPack {
    pack: Arc<Pack>,
    requests: Vec<Request>,
    bundles: BTreeMap<usize, Completion>,
}

/// Reusable headless WebGPU capture runner holding one WebGPU device, a
/// `CaptureSession` cache, and verified decoded Pack v13 CAS bundles across
/// isolated per-spec `Presenter` runs.
#[wasm_bindgen]
pub struct WebCaptureRunner {
    device: wgpu::Device,
    queue: wgpu::Queue,
    compression: Compression,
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
        let features = ctx.device.features();
        let compression = Compression {
            bc: features.contains(wgpu::Features::TEXTURE_COMPRESSION_BC),
            astc: features.contains(wgpu::Features::TEXTURE_COMPRESSION_ASTC),
            etc2: features.contains(wgpu::Features::TEXTURE_COMPRESSION_ETC2),
        };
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
            compression,
            session: RefCell::new(Some(session)),
            adapter_label,
            pack: None,
        })
    }

    pub fn adapter_info(&self) -> String {
        self.adapter_label.clone()
    }

    /// Validate `current.json` ABI and select the root digest matching this GPU adapter.
    pub fn select_pack_root(&self, current_json: &str) -> Result<String, JsValue> {
        let index = CurrentIndex::from_json(current_json)
            .map_err(|e| JsValue::from_str(&format!("current.json: {e}")))?;
        let (_, root_b3) = index
            .select_root(self.compression)
            .map_err(|e| JsValue::from_str(&format!("current.json tier: {e}")))?;
        Ok(format_hex32(&root_b3))
    }

    /// Verify a Pack v13 `.gd2m` manifest and return JSON array of bucket descriptors for the
    /// off-thread `pack_worker.js` pool: `[{bucket, bundle_b3, codec, stored_len, raw_len, raw_digest}, ...]`.
    pub fn mount_pack_manifest(
        &mut self,
        root_b3_hex: &str,
        manifest_bytes: &[u8],
    ) -> Result<String, JsValue> {
        let expected_root =
            parse_hex32(root_b3_hex).map_err(|e| JsValue::from_str(&e.to_string()))?;
        let pack = Pack::open_manifest(manifest_bytes, Some(expected_root), None)
            .map_err(|e| JsValue::from_str(&format!("manifest: {e}")))?;
        let pack = Arc::new(pack);
        let requests: Vec<Request> = pack.requests(Epoch::new(1)).collect();
        let mut json = String::with_capacity(requests.len().saturating_mul(200) + 2);
        json.push('[');
        for (idx, &req) in requests.iter().enumerate() {
            if idx > 0 {
                json.push(',');
            }
            write!(
                json,
                "{{\"bucket\":{},\"bundle_b3\":\"{}\",\"codec\":{},\"stored_len\":{},\"raw_len\":{},\"raw_digest\":\"{}\"}}",
                req.ordinal(),
                format_hex32(&req.digest()),
                req.codec() as u8,
                req.byte_len(),
                req.raw_len(),
                format_hex32(&req.raw_digest()),
            )
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        }
        json.push(']');
        self.pack = Some(RunnerPack {
            pack,
            requests,
            bundles: BTreeMap::new(),
        });
        Ok(json)
    }

    /// Install a verified flat decoded bundle transferred zero-copy from `pack_worker.js`,
    /// copying `bulk` directly from JS `Uint8Array` into `AlignedBufMut`.
    pub fn push_decoded_bundle(
        &mut self,
        bucket: u32,
        flat_bytes: Uint8Array,
    ) -> Result<(), JsValue> {
        let Some(rp) = &mut self.pack else {
            return Err(JsValue::from_str("pack manifest not mounted"));
        };
        let idx = bucket as usize;
        let req = *rp
            .requests
            .get(idx)
            .ok_or_else(|| JsValue::from_str(&format!("bucket ordinal {bucket} out of range")))?;
        let total_len = flat_bytes.byte_length() as usize;
        if total_len < FLAT_HEADER_LEN {
            return Err(JsValue::from_str("flat bundle header too short"));
        }
        let mut hdr = [0_u8; FLAT_HEADER_LEN];
        flat_bytes
            .subarray(0, FLAT_HEADER_LEN as u32)
            .copy_to(&mut hdr);
        let (meta_len, bulk_len) =
            parse_flat_header(req.ordinal() as u16, req.raw_len(), total_len, &hdr)
                .map_err(|e| JsValue::from_str(&format!("bucket {bucket} flat header: {e}")))?;
        let mut meta = vec![0_u8; meta_len];
        if meta_len > 0 {
            flat_bytes
                .subarray(FLAT_HEADER_LEN as u32, (FLAT_HEADER_LEN + meta_len) as u32)
                .copy_to(&mut meta);
        }
        let mut bulk_mut = AlignedBufMut::zeroed(bulk_len)
            .map_err(|e| JsValue::from_str(&format!("bucket {bucket} bulk alloc: {e}")))?;
        if bulk_len > 0 {
            let bulk_start = (FLAT_HEADER_LEN + meta_len) as u32;
            flat_bytes
                .subarray(bulk_start, total_len as u32)
                .copy_to(bulk_mut.as_bytes_mut());
        }
        let completion = rp
            .pack
            .decode_parts(req, &meta, bulk_mut.freeze())
            .map_err(|e| JsValue::from_str(&format!("bucket {bucket} flat decode: {e}")))?;
        rp.bundles.insert(idx, completion);
        Ok(())
    }

    /// Verify and decode raw `.gd2b` wire bytes directly (used by standalone `capture_frame`).
    pub fn push_pack_bundle(&mut self, bucket: u32, wire_bytes: &[u8]) -> Result<(), JsValue> {
        let Some(rp) = &mut self.pack else {
            return Err(JsValue::from_str("pack manifest not mounted"));
        };
        let idx = bucket as usize;
        let req = *rp
            .requests
            .get(idx)
            .ok_or_else(|| JsValue::from_str(&format!("bucket ordinal {bucket} out of range")))?;
        let completion = rp
            .pack
            .decode(req, wire_bytes)
            .map_err(|e| JsValue::from_str(&format!("bucket {bucket} verify: {e}")))?;
        rp.bundles.insert(idx, completion);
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
        let Some(rp) = &self.pack else {
            return Err(JsValue::from_str("pack must be loaded before capture"));
        };
        let mut clock = Clock::new(Manual::default());
        let base = clock
            .now()
            .map_err(|e| JsValue::from_str(&format!("clock: {e:?}")))?;
        let session = if spec.scene.is_match() {
            match spec.perspective.seat() {
                Some(seat) => Match::recording_as_seat(
                    recording_bytes.to_vec(),
                    base,
                    spec.perspective.to_engine(),
                    seat,
                ),
                None => {
                    Match::recording(recording_bytes.to_vec(), base, spec.perspective.to_engine())
                }
            }
            .map_err(|e| JsValue::from_str(&format!("open recording: {e}")))?
        } else {
            Match::network()
        };
        let mut presenter = Presenter::new(session, base, spec.viewport);
        let epoch = presenter
            .mount_pack(base, Arc::clone(&rp.pack))
            .map_err(|e| JsValue::from_str(&format!("mount pack: {e}")))?;
        let reqs: Vec<Request> = rp.pack.requests(epoch).collect();
        for (idx, req) in reqs.into_iter().enumerate() {
            if let Some(stored) = rp.bundles.get(&idx) {
                let completion = stored
                    .rebind(req)
                    .map_err(|e| JsValue::from_str(&format!("rebind bucket {idx}: {e}")))?;
                presenter
                    .on_pack_ready(base, completion)
                    .map_err(|e| JsValue::from_str(&format!("publish bucket {idx}: {e}")))?;
            } else {
                presenter
                    .on_pack_failed(base, req, false)
                    .map_err(|e| JsValue::from_str(&format!("missing bucket {idx}: {e}")))?;
            }
        }
        Ok((presenter, base))
    }
}

/// Dev-only G49 codec throughput kernel callable inside Chromium Web Workers (`+simd128`).
/// `kind`: `"blake3"`, `"lz4"`, or `"zstd"`. Runs `iterations` repetitions and returns a
/// checksum byte to prevent dead-code elimination.
#[wasm_bindgen]
pub fn bench_codec_kernel(
    kind: &str,
    input: &[u8],
    raw_len: u32,
    iterations: u32,
) -> Result<u32, JsValue> {
    let iters = iterations.max(1);
    let mut acc = 0_u32;
    match kind {
        "blake3" => {
            for _ in 0..iters {
                let h = hash_blake3(input);
                acc = acc.wrapping_add(u32::from_le_bytes([h[0], h[1], h[2], h[3]]));
            }
        }
        "lz4" => {
            let mut dst = vec![0_u8; raw_len as usize];
            for _ in 0..iters {
                decompress_frame(Codec::Lz4, input, &mut dst)
                    .map_err(|e| JsValue::from_str(&format!("lz4: {e}")))?;
                acc = acc.wrapping_add(u32::from(dst.first().copied().unwrap_or(0)));
            }
        }
        "zstd" => {
            let mut dst = vec![0_u8; raw_len as usize];
            for _ in 0..iters {
                decompress_frame(Codec::Zstd, input, &mut dst)
                    .map_err(|e| JsValue::from_str(&format!("zstd: {e}")))?;
                acc = acc.wrapping_add(u32::from(dst.first().copied().unwrap_or(0)));
            }
        }
        other => {
            return Err(JsValue::from_str(&format!(
                "unknown bench codec kind: {other}"
            )));
        }
    }
    Ok(acc)
}

/// Standalone deterministic capture entry point: mounts a Pack v13 CAS store at
/// `pack_base_url` via plain HTTP 200 GETs, steps `Presenter` for `spec_json`, and
/// returns structured `FrameCapture` JSON + canonical RGBA8 pixels (Trim #9).
#[wasm_bindgen]
pub async fn capture_frame(
    spec_json: &str,
    recording_bytes: &[u8],
    pack_base_url: &str,
) -> Result<CaptureOutput, JsValue> {
    let mut runner = WebCaptureRunner::init().await?;
    let root = pack_base_url.trim_end_matches('/');
    let cur_bytes = fetch_bytes(&format!("{root}/current.json"), "no-cache").await?;
    let cur_str = std::str::from_utf8(&cur_bytes)
        .map_err(|_| JsValue::from_str("current.json invalid utf8"))?;
    let root_b3 = runner.select_pack_root(cur_str)?;
    let manifest_bytes =
        fetch_bytes(&format!("{root}/roots/{root_b3}.gd2m"), "force-cache").await?;
    let _ = runner.mount_pack_manifest(&root_b3, &manifest_bytes)?;
    let requests: Vec<(u32, String)> = runner
        .pack
        .as_ref()
        .map(|rp| {
            rp.requests
                .iter()
                .map(|req| (req.ordinal() as u32, format_hex32(&req.digest())))
                .collect()
        })
        .unwrap_or_default();
    for (bucket, b3) in requests {
        let bytes = fetch_bytes(&format!("{root}/blobs/{b3}.gd2b"), "force-cache").await?;
        runner.push_pack_bundle(bucket, &bytes)?;
    }
    runner.capture(spec_json, recording_bytes).await
}

async fn fetch_bytes(url: &str, cache_mode: &str) -> Result<Vec<u8>, JsValue> {
    let global = js_sys::global();
    let fetch_val = Reflect::get(&global, &JsValue::from_str("fetch"))?;
    let fetch_fn: Function = fetch_val
        .dyn_into()
        .map_err(|_| JsValue::from_str("global fetch unavailable"))?;
    let init = Object::new();
    Reflect::set(
        &init,
        &JsValue::from_str("cache"),
        &JsValue::from_str(cache_mode),
    )?;
    let promise: Promise = fetch_fn
        .call2(&global, &JsValue::from_str(url), &init)?
        .dyn_into()?;
    let response = JsFuture::from(promise).await?;
    let status = Reflect::get(&response, &JsValue::from_str("status"))?
        .as_f64()
        .unwrap_or(0.0) as u16;
    if status != 200 {
        return Err(JsValue::from_str(&format!("HTTP {status} for {url}")));
    }
    let ab_fn: Function = Reflect::get(&response, &JsValue::from_str("arrayBuffer"))?.dyn_into()?;
    let ab_promise: Promise = ab_fn.call0(&response)?.dyn_into()?;
    let ab = JsFuture::from(ab_promise).await?;
    Ok(Uint8Array::new(&ab).to_vec())
}
