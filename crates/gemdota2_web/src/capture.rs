//! Dev/test-only headless WebGPU deterministic frame capture & codec probe entry points.
//! Compiled strictly behind `snapshot` + `deterministic-render` on `wasm32`,
//! and rejected in production builds by `tools/product_guard.rs`.
use crate::{format_hex_32, parse_hex_32};
use gemdota2_assets::{
    Codec, Completion, Epoch, Pack, Request,
    pack::bundle::{decompress_frame, hash_blake3},
    web::{Budget, check_pack_budget},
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

    /// Verify a Pack v13 `.gd2m` manifest and return JSON array of bucket descriptors for the
    /// off-thread `pack_worker.js` pool: `[{bucket, bundle_b3, codec, stored_len, raw_len, raw_digest}, ...]`.
    pub fn mount_pack_manifest(
        &mut self,
        root_b3_hex: &str,
        manifest_bytes: &[u8],
    ) -> Result<String, JsValue> {
        let expected_root = parse_hex_32(root_b3_hex).map_err(|e| JsValue::from_str(&e))?;
        let pack = Pack::open_manifest(manifest_bytes, Some(expected_root), None)
            .map_err(|e| JsValue::from_str(&format!("manifest: {e}")))?;
        check_pack_budget(&pack, Budget::MATCH)
            .map_err(|e| JsValue::from_str(&format!("budget: {e}")))?;
        let pack = Arc::new(pack);
        let requests: Vec<Request> = pack.requests(Epoch::new(1)).collect();
        let mut json = String::with_capacity(requests.len().saturating_mul(200) + 2);
        json.push('[');
        for (idx, &req) in requests.iter().enumerate() {
            if idx > 0 {
                json.push(',');
            }
            let _ = write!(
                json,
                "{{\"bucket\":{},\"bundle_b3\":\"{}\",\"codec\":{},\"stored_len\":{},\"raw_len\":{},\"raw_digest\":\"{}\"}}",
                req.ordinal(),
                format_hex_32(&req.digest()),
                req.codec() as u8,
                req.byte_len(),
                req.raw_len(),
                format_hex_32(&req.raw_digest()),
            );
        }
        json.push(']');
        self.pack = Some(RunnerPack {
            pack,
            requests,
            bundles: BTreeMap::new(),
        });
        Ok(json)
    }

    /// Install a verified flat decoded bundle transferred zero-copy from `pack_worker.js`.
    pub fn push_decoded_bundle(&mut self, bucket: u32, flat_bytes: &[u8]) -> Result<(), JsValue> {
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
            .decode_flat(req, flat_bytes)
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
            Match::recording(recording_bytes.to_vec(), base, spec.perspective.to_engine())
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
/// returns structured `FrameCapture` JSON + canonical RGBA8 pixels.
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
    let root_b3 = extract_bc_root_hex(cur_str)
        .ok_or_else(|| JsValue::from_str("current.json missing root_b3"))?;
    let manifest_bytes =
        fetch_bytes(&format!("{root}/roots/{root_b3}.gd2m"), "force-cache").await?;
    let jobs_json = runner.mount_pack_manifest(&root_b3, &manifest_bytes)?;
    for (bucket, b3) in parse_bucket_b3_pairs(&jobs_json) {
        let bytes = fetch_bytes(&format!("{root}/blobs/{b3}.gd2b"), "force-cache").await?;
        runner.push_pack_bundle(bucket, &bytes)?;
    }
    runner.capture(spec_json, recording_bytes).await
}

fn extract_bc_root_hex(current_json: &str) -> Option<String> {
    for needle in ["\"bc\"", "\"astc\""] {
        if let Some(pos) = current_json.find(needle) {
            let rest = &current_json[pos + needle.len()..];
            if let Some(colon) = rest.find(':') {
                let after = rest[colon + 1..].trim_start();
                if let Some(after_quote) = after.strip_prefix('"')
                    && let Some(end) = after_quote.find('"')
                    && end == 64
                {
                    return Some(after_quote[..end].to_owned());
                }
            }
        }
    }
    None
}

fn parse_bucket_b3_pairs(jobs_json: &str) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let mut rest = jobs_json;
    while let Some(b_pos) = rest.find("\"bucket\":") {
        rest = &rest[b_pos + "\"bucket\":".len()..];
        let b_end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let Ok(bucket) = rest[..b_end].parse::<u32>() else {
            continue;
        };
        let Some(h_pos) = rest.find("\"bundle_b3\":\"") else {
            break;
        };
        rest = &rest[h_pos + "\"bundle_b3\":\"".len()..];
        if rest.len() >= 64 {
            out.push((bucket, rest[..64].to_owned()));
            rest = &rest[64..];
        }
    }
    out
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
