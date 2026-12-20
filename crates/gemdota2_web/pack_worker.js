// Dedicated Pack v13 fetch + OPFS/Cache + BLAKE3 verify + decompress Web Worker.
// Runs 100% off the main thread, posts decoded flat buffers BEFORE bounded lazy background OPFS
// persistence/LZ4 transcoding, uses per-chunk idle stall detection + progress heartbeats,
// supports AbortController cancellation, HTTP backoff, and OPFS GC.
import init, {
    worker_decode_bundle,
    worker_transcode_bundle_lz4,
} from "./pkg/gemdota2_web.js";

const HEADERS_TIMEOUT_MS = 30_000;
const DEFAULT_IDLE_STALL_MS = 15_000;
const HEARTBEAT_BYTES = 512 * 1024;
const MAX_FETCH_ATTEMPTS = 3;
const MAX_BG_PERSIST_BYTES = 96 * 1024 * 1024; // P2-3 + P2-d: matches MAX_BUNDLE_STORED (96 MiB/worker)
const CACHE_NAME = "gd2-v13-blobs";
const TRANSIENT_HTTP_STATUSES = new Set([408, 429, 503]);

let initPromise = null;
let sharedWasmModule = null;
let opfsBlobsDir = null;
let useOpfsSync = false;
let cacheApi = null;

const activeControllers = new Map();
const jobQueue = [];
let pumpingJobQueue = false;
const bgPersistQueue = [];
let bgPersistBytes = 0;
const bgFlushWaiters = [];
let activeForegroundJobs = 0;
let bgDraining = false;

function hasLocalCache() {
    return (useOpfsSync && opfsBlobsDir !== null) || cacheApi !== null;
}

function isWasmTrap(err) {
    if (typeof WebAssembly !== "undefined" && err instanceof WebAssembly.RuntimeError) {
        return true;
    }
    const text = String(err ?? "");
    return /RuntimeError|unreachable|memory access out of bounds|table index/i.test(text);
}

const yieldResolvers = [];
const yieldChannel = typeof MessageChannel !== "undefined" ? new MessageChannel() : null;
if (yieldChannel) {
    yieldChannel.port1.onmessage = () => {
        const next = yieldResolvers.shift();
        if (next) next();
    };
}

function yieldMacrotask() {
    if (!yieldChannel) return Promise.resolve();
    return new Promise(resolve => {
        yieldResolvers.push(resolve);
        yieldChannel.port2.postMessage(0);
    });
}

// Reviewed G1 loader I/O deadline helper (off-simulation network backoff only).
function sleepAbortable(ms, signal) {
    if (ms <= 0) return Promise.resolve();
    return new Promise((resolve, reject) => {
        if (signal?.aborted) {
            reject(new DOMException("aborted", "AbortError"));
            return;
        }
        const timer = setTimeout(() => {
            signal?.removeEventListener("abort", onAbort);
            resolve();
        }, ms);
        const onAbort = () => {
            clearTimeout(timer);
            reject(new DOMException("aborted", "AbortError"));
        };
        signal?.addEventListener("abort", onAbort, { once: true });
    });
}

function ensureInit() {
    if (!initPromise) {
        initPromise = (async () => {
            if (sharedWasmModule) {
                await init({ module_or_path: sharedWasmModule });
            } else {
                await init();
            }
            try {
                if (
                    typeof navigator !== "undefined" &&
                    navigator.storage &&
                    typeof navigator.storage.getDirectory === "function" &&
                    typeof FileSystemFileHandle !== "undefined" &&
                    typeof FileSystemFileHandle.prototype.createSyncAccessHandle === "function"
                ) {
                    const root = await navigator.storage.getDirectory();
                    const gd2 = await root.getDirectoryHandle("gd2", { create: true });
                    opfsBlobsDir = await gd2.getDirectoryHandle("blobs", { create: true });
                    useOpfsSync = true;
                }
            } catch {
                opfsBlobsDir = null;
                useOpfsSync = false;
            }
            if (!useOpfsSync) {
                try {
                    if (typeof caches !== "undefined") {
                        cacheApi = await caches.open(CACHE_NAME);
                    }
                } catch {
                    cacheApi = null;
                }
            }
        })().catch(err => {
            // P1-2: Never poison future jobs by caching a failed init() promise.
            initPromise = null;
            throw err;
        });
    }
    return initPromise;
}

function cacheUrl(fileName) {
    return new URL(`./__gd2_cache__/${fileName}`, self.location.href).href;
}

async function readCachedBlob(fileName) {
    if (useOpfsSync && opfsBlobsDir) {
        let handle = null;
        try {
            const fh = await opfsBlobsDir.getFileHandle(fileName, { create: false });
            handle = await fh.createSyncAccessHandle();
            const size = handle.getSize();
            if (size === 0) return null;
            const buf = new Uint8Array(size);
            const got = handle.read(buf, { at: 0 });
            return got === size ? buf : null;
        } catch {
            return null;
        } finally {
            if (handle) {
                try {
                    handle.close();
                } catch {}
            }
        }
    }
    if (cacheApi) {
        try {
            const hit = await cacheApi.match(cacheUrl(fileName));
            if (!hit) return null;
            return new Uint8Array(await hit.arrayBuffer());
        } catch {
            return null;
        }
    }
    return null;
}

async function writeCachedBlob(fileName, bytes) {
    if (useOpfsSync && opfsBlobsDir) {
        let handle = null;
        try {
            const fh = await opfsBlobsDir.getFileHandle(fileName, { create: true });
            handle = await fh.createSyncAccessHandle();
            handle.truncate(0);
            handle.write(bytes, { at: 0 });
            handle.flush();
        } catch {
            // Quota or private-context OPFS errors never fail a verified network load.
        } finally {
            if (handle) {
                try {
                    handle.close();
                } catch {}
            }
        }
        return;
    }
    if (cacheApi) {
        try {
            const response = new Response(bytes, {
                headers: {
                    "Content-Type": "application/octet-stream",
                    "Cache-Control": "public, max-age=31536000, immutable",
                },
            });
            await cacheApi.put(cacheUrl(fileName), response);
        } catch {}
    }
}

async function deleteCachedBlob(fileName) {
    if (useOpfsSync && opfsBlobsDir) {
        try {
            await opfsBlobsDir.removeEntry(fileName);
        } catch {}
        return;
    }
    if (cacheApi) {
        try {
            await cacheApi.delete(cacheUrl(fileName));
        } catch {}
    }
}

// P1-5: Sweep unreferenced OPFS/CacheAPI blobs within a bounded delete budget.
async function runGc(liveList, maxDeletes = 128) {
    await ensureInit();
    const live = new Set(Array.isArray(liveList) ? liveList : []);
    let deleted = 0;
    if (useOpfsSync && opfsBlobsDir && typeof opfsBlobsDir.keys === "function") {
        try {
            for await (const name of opfsBlobsDir.keys()) {
                if (deleted >= maxDeletes) break;
                const match = /^([0-9a-f]{64})\.(gd2b|lz4)$/.exec(name);
                if (match && !live.has(match[1])) {
                    await deleteCachedBlob(name);
                    deleted++;
                }
            }
        } catch {}
    } else if (cacheApi) {
        try {
            const keys = await cacheApi.keys();
            for (const req of keys) {
                if (deleted >= maxDeletes) break;
                const match = /\/__gd2_cache__\/([0-9a-f]{64})\.(gd2b|lz4)$/.exec(req.url);
                if (match && !live.has(match[1])) {
                    await cacheApi.delete(req);
                    deleted++;
                }
            }
        } catch {}
    }
    return deleted;
}

function enqueueBgPersist(task) {
    const size = task.wireBytes?.byteLength ?? 0;
    if (size === 0) return;
    // P2-3 + P2-d: Cap queued OPFS persist heap at 96 MiB/worker while always admitting one
    // entry when the queue is empty so large hero bundles cache in OPFS.
    if (bgPersistQueue.length > 0 && bgPersistBytes + size > MAX_BG_PERSIST_BYTES) {
        return;
    }
    bgPersistQueue.push(task);
    bgPersistBytes += size;
}

function resolveBgFlushWaitersIfIdle() {
    if (bgDraining || bgPersistQueue.length > 0) return;
    const waiters = bgFlushWaiters.splice(0, bgFlushWaiters.length);
    for (const reqId of waiters) {
        self.postMessage({ type: "bg_flushed", req_id: reqId });
    }
}

// P1-4: Persist/transcode lazily AFTER posting decoded result to main thread so cold
// transitions never stall on OPFS fsync or LZ4 compression.
function scheduleBgPersist() {
    if (
        bgDraining ||
        activeForegroundJobs > 0 ||
        jobQueue.length > 0 ||
        bgPersistQueue.length === 0
    ) {
        resolveBgFlushWaitersIfIdle();
        return;
    }
    bgDraining = true;
    (async () => {
        try {
            await yieldMacrotask();
            while (activeForegroundJobs === 0 && bgPersistQueue.length > 0) {
                const task = bgPersistQueue.shift();
                if (!task) break;
                bgPersistBytes = Math.max(0, bgPersistBytes - (task.wireBytes?.byteLength ?? 0));
                const rawName = `${task.bundle_b3}.gd2b`;
                if (task.transcode_lz4 && task.codec === 2) {
                    try {
                        const lz4Wire = worker_transcode_bundle_lz4(
                            task.bucket,
                            task.bundle_b3,
                            task.stored_len,
                            task.raw_len,
                            task.raw_digest,
                            task.wireBytes,
                        );
                        await writeCachedBlob(`${task.bundle_b3}.lz4`, lz4Wire);
                    } catch {
                        await writeCachedBlob(rawName, task.wireBytes);
                    }
                } else {
                    await writeCachedBlob(rawName, task.wireBytes);
                }
                await yieldMacrotask();
            }
        } finally {
            bgDraining = false;
            if (bgPersistQueue.length > 0 && activeForegroundJobs === 0) {
                scheduleBgPersist();
            } else {
                resolveBgFlushWaitersIfIdle();
            }
        }
    })();
}

// N-P1-2: Read response body with a per-chunk idle/stall deadline (NOT a whole-transfer cap)
// and emit progress heartbeats to re-arm the main-thread watchdog on slow-but-steady downloads.
async function readBodyWithIdleTimeout(resp, expectedStoredLen, jobId, fetchController, idleMs) {
    if (!resp.body || typeof resp.body.getReader !== "function") {
        const bytes = new Uint8Array(await resp.arrayBuffer());
        if (bytes.byteLength !== expectedStoredLen) {
            return {
                ok: false,
                rejected: true,
                error: `body length ${bytes.byteLength} != expected ${expectedStoredLen}`,
            };
        }
        return { ok: true, bytes };
    }
    const reader = resp.body.getReader();
    const out = new Uint8Array(expectedStoredLen);
    let offset = 0;
    let sinceHeartbeat = 0;
    let stallTimer = null;
    let stalled = false;
    const armIdle = () => {
        if (stallTimer !== null) clearTimeout(stallTimer);
        if (idleMs > 0) {
            stallTimer = setTimeout(() => {
                stalled = true;
                fetchController.abort();
            }, idleMs);
        }
    };
    try {
        armIdle();
        while (true) {
            const { done, value } = await reader.read();
            if (done) break;
            armIdle();
            if (!value || value.byteLength === 0) continue;
            if (offset + value.byteLength > expectedStoredLen) {
                try {
                    await reader.cancel();
                } catch {}
                return {
                    ok: false,
                    rejected: true,
                    error: `body exceeded expected ${expectedStoredLen} bytes`,
                };
            }
            out.set(value, offset);
            offset += value.byteLength;
            sinceHeartbeat += value.byteLength;
            if (sinceHeartbeat >= HEARTBEAT_BYTES) {
                sinceHeartbeat = 0;
                self.postMessage({
                    type: "progress",
                    job_id: jobId,
                    loaded: offset,
                    total: expectedStoredLen,
                });
            }
        }
        if (offset !== expectedStoredLen) {
            return {
                ok: false,
                rejected: true,
                error: `body length ${offset} != expected ${expectedStoredLen}`,
            };
        }
        return { ok: true, bytes: out };
    } catch (err) {
        if (stalled) {
            return { ok: false, rejected: false, error: `download stalled (${idleMs}ms idle)` };
        }
        throw err;
    } finally {
        if (stallTimer !== null) clearTimeout(stallTimer);
    }
}

async function fetchWireBundle(url, expectedStoredLen, jobId, jobSignal, cacheMode, idleMs) {
    let lastError = "fetch failed";
    for (let attempt = 0; attempt < MAX_FETCH_ATTEMPTS; attempt++) {
        if (jobSignal?.aborted) {
            return { ok: false, cancelled: true, rejected: false, error: "cancelled" };
        }
        if (attempt > 0) {
            const backoffMs = attempt === 1 ? 100 : 400;
            try {
                await sleepAbortable(backoffMs, jobSignal);
            } catch {
                return { ok: false, cancelled: true, rejected: false, error: "cancelled" };
            }
        }
        const fetchController = new AbortController();
        const onJobAbort = () => fetchController.abort();
        jobSignal?.addEventListener("abort", onJobAbort, { once: true });
        let headerTimer = null;
        let headersTimedOut = false;
        try {
            headerTimer = setTimeout(() => {
                headersTimedOut = true;
                fetchController.abort();
            }, HEADERS_TIMEOUT_MS);
            const resp = await fetch(url, {
                cache: cacheMode,
                signal: fetchController.signal,
            });
            clearTimeout(headerTimer);
            headerTimer = null;

            if (resp.status >= 400 && resp.status < 500 && !TRANSIENT_HTTP_STATUSES.has(resp.status)) {
                try {
                    await resp.body?.cancel();
                } catch {}
                return { ok: false, rejected: true, error: `HTTP ${resp.status} for ${url}` };
            }
            if (resp.status !== 200) {
                try {
                    await resp.body?.cancel();
                } catch {}
                lastError = `HTTP ${resp.status} for ${url}`;
                continue;
            }
            const contentEncoding = resp.headers.get("Content-Encoding");
            const contentLength = resp.headers.get("Content-Length");
            if (!contentEncoding && contentLength !== null && Number(contentLength) !== expectedStoredLen) {
                try {
                    await resp.body?.cancel();
                } catch {}
                return {
                    ok: false,
                    rejected: true,
                    error: `Content-Length ${contentLength} != expected ${expectedStoredLen}`,
                };
            }
            // Emit initial progress heartbeat once response headers arrive so watchdog resets.
            self.postMessage({
                type: "progress",
                job_id: jobId,
                loaded: 0,
                total: expectedStoredLen,
            });
            const bodyRes = await readBodyWithIdleTimeout(
                resp,
                expectedStoredLen,
                jobId,
                fetchController,
                idleMs,
            );
            if (!bodyRes.ok) {
                if (bodyRes.rejected) return bodyRes;
                lastError = bodyRes.error;
                continue;
            }
            return bodyRes;
        } catch (err) {
            if (jobSignal?.aborted) {
                return { ok: false, cancelled: true, rejected: false, error: "cancelled" };
            }
            lastError = headersTimedOut ? `headers timed out (${HEADERS_TIMEOUT_MS}ms)` : String(err);
        } finally {
            if (headerTimer !== null) clearTimeout(headerTimer);
            jobSignal?.removeEventListener("abort", onJobAbort);
        }
    }
    return { ok: false, rejected: false, error: lastError };
}

function postFail(job, error, { rejected = false, cancelled = false, fatalWorker = false } = {}) {
    const payload = {
        ok: false,
        job_id: job?.job_id ?? 0,
        epoch: job?.epoch ?? 0,
        bucket: job?.bucket ?? 0,
        rejected: Boolean(rejected),
        error: String(error),
    };
    if (cancelled) payload.cancelled = true;
    if (fatalWorker) payload.fatalWorker = true;
    self.postMessage(payload);
}

function postCancelled(job) {
    self.postMessage({
        ok: false,
        cancelled: true,
        job_id: job.job_id,
        epoch: job.epoch,
        bucket: job.bucket,
    });
}

// Trim #1: Single shared verify + decode + Transferable handoff helper used by OPFS & HTTP paths.
function decodeAndPost(job, wireBytes, verifyStored, cacheHit, signal) {
    const flat = worker_decode_bundle(
        job.bucket,
        job.bundle_b3,
        job.stored_len,
        job.raw_len,
        job.raw_digest,
        verifyStored,
        wireBytes,
    );
    if (signal.aborted) {
        postCancelled(job);
        return false;
    }
    self.postMessage(
        {
            ok: true,
            job_id: job.job_id,
            epoch: job.epoch,
            bucket: job.bucket,
            flat,
            cacheHit,
        },
        [flat.buffer],
    );
    return true;
}

async function processJob(job) {
    const {
        job_id,
        epoch,
        bucket,
        bundle_b3,
        codec,
        stored_len,
        raw_len,
        raw_digest,
        attempt = 0,
        store_base,
        transcode_lz4 = true,
        idle_timeout_ms = DEFAULT_IDLE_STALL_MS,
    } = job;

    const controller = new AbortController();
    activeControllers.set(job_id, controller);
    activeForegroundJobs++;
    try {
        try {
            await ensureInit();
        } catch (err) {
            postFail(job, `worker init: ${err}`);
            return;
        }

        if (attempt > 0) {
            const retryBackoffMs = Math.min(2000, 150 * Math.pow(2, attempt - 1));
            try {
                await sleepAbortable(retryBackoffMs, controller.signal);
            } catch {
                postCancelled(job);
                return;
            }
        }
        if (controller.signal.aborted) {
            postCancelled(job);
            return;
        }

        // 1. Check OPFS / Cache API warm local cache first.
        const cacheCandidates = [];
        if (transcode_lz4 && codec === 2) {
            cacheCandidates.push({ name: `${bundle_b3}.lz4`, verifyStored: false, upgradeLz4: false });
        }
        cacheCandidates.push({
            name: `${bundle_b3}.gd2b`,
            verifyStored: true,
            upgradeLz4: transcode_lz4 && codec === 2,
        });
        for (const cand of cacheCandidates) {
            const cached = await readCachedBlob(cand.name);
            if (!cached) continue;
            try {
                if (decodeAndPost(job, cached, cand.verifyStored, true, controller.signal) && cand.upgradeLz4) {
                    enqueueBgPersist({
                        bundle_b3,
                        bucket,
                        codec,
                        stored_len,
                        raw_len,
                        raw_digest,
                        wireBytes: cached,
                        transcode_lz4: true,
                    });
                }
                return;
            } catch (err) {
                if (isWasmTrap(err)) throw err;
                await deleteCachedBlob(cand.name);
            }
        }

        // 2. Cache miss: HTTP 200 immutable CAS fetch with per-chunk stall timeout + progress heartbeats.
        const url = `${store_base}/blobs/${bundle_b3}.gd2b`;
        const initialCacheMode = hasLocalCache() ? "no-store" : "force-cache";
        let fetched = await fetchWireBundle(
            url,
            stored_len,
            job_id,
            controller.signal,
            initialCacheMode,
            idle_timeout_ms,
        );
        if (!fetched.ok) {
            postFail(job, fetched.error, {
                rejected: fetched.rejected,
                cancelled: fetched.cancelled,
            });
            return;
        }

        // 3. Off-thread BLAKE3 + decompression + zero-copy Transferable handoff BEFORE OPFS persist.
        try {
            if (!decodeAndPost(job, fetched.bytes, true, false, controller.signal)) {
                return;
            }
        } catch (firstErr) {
            if (isWasmTrap(firstErr)) throw firstErr;
            if (initialCacheMode !== "reload" && !controller.signal.aborted) {
                const reloaded = await fetchWireBundle(
                    url,
                    stored_len,
                    job_id,
                    controller.signal,
                    "reload",
                    idle_timeout_ms,
                );
                if (!reloaded.ok) {
                    // P2-4: Preserve transient failure classification on reload retry (never force rejected:true).
                    postFail(job, reloaded.error ?? firstErr, {
                        rejected: reloaded.rejected,
                        cancelled: reloaded.cancelled,
                    });
                    return;
                }
                fetched = reloaded;
                try {
                    if (!decodeAndPost(job, fetched.bytes, true, false, controller.signal)) {
                        return;
                    }
                } catch (secondErr) {
                    if (isWasmTrap(secondErr)) throw secondErr;
                    postFail(job, secondErr, { rejected: true });
                    return;
                }
            } else {
                postFail(job, firstErr, { rejected: true });
                return;
            }
        }

        // 4. Queue bounded lazy background OPFS persistence / LZ4 transcode.
        if (hasLocalCache()) {
            enqueueBgPersist({
                bundle_b3,
                bucket,
                codec,
                stored_len,
                raw_len,
                raw_digest,
                wireBytes: fetched.bytes,
                transcode_lz4,
            });
        }
    } catch (err) {
        const fatal = isWasmTrap(err);
        postFail(job, err, { rejected: !fatal, fatalWorker: fatal });
    } finally {
        activeControllers.delete(job_id);
        activeForegroundJobs = Math.max(0, activeForegroundJobs - 1);
        scheduleBgPersist();
    }
}

function enqueueWorkerJob(job) {
    jobQueue.push(job);
    if (pumpingJobQueue) return;
    pumpingJobQueue = true;
    (async () => {
        try {
            while (jobQueue.length > 0) {
                const next = jobQueue.shift();
                if (!next) break;
                try {
                    await processJob(next);
                } catch (err) {
                    const fatal = isWasmTrap(err);
                    postFail(next, err, { rejected: !fatal, fatalWorker: fatal });
                }
            }
        } finally {
            pumpingJobQueue = false;
            if (jobQueue.length > 0) {
                const next = jobQueue.shift();
                if (next) enqueueWorkerJob(next);
            } else {
                scheduleBgPersist();
            }
        }
    })();
}

self.addEventListener("message", event => {
    const msg = event.data;
    if (!msg) return;
    if (msg.type === "init") {
        if (msg.wasm_module && !sharedWasmModule) {
            sharedWasmModule = msg.wasm_module;
        }
        ensureInit().catch(() => {});
        return;
    }
    if (msg.type === "cancel") {
        const ctrl = activeControllers.get(msg.job_id);
        if (ctrl) {
            ctrl.abort();
            return;
        }
        const idx = jobQueue.findIndex(j => j.job_id === msg.job_id);
        if (idx >= 0) {
            const [removed] = jobQueue.splice(idx, 1);
            postCancelled(removed);
        }
        return;
    }
    if (msg.type === "gc") {
        runGc(msg.live, msg.maxDeletes ?? 128)
            .then(deleted => {
                self.postMessage({ type: "gc_done", deleted });
            })
            .catch(() => {
                self.postMessage({ type: "gc_done", deleted: 0 });
            });
        return;
    }
    if (msg.type === "flush_bg") {
        bgFlushWaiters.push(msg.req_id ?? 0);
        scheduleBgPersist();
        return;
    }
    enqueueWorkerJob(msg);
});
