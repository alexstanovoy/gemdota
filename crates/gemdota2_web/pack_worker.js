// Dedicated Pack v13 fetch + OPFS/Cache + BLAKE3 verify + decompress Web Worker.
// Runs 100% off the main thread, posts decoded flat buffers BEFORE lazy background OPFS
// persistence/LZ4 transcoding, supports AbortController cancellation, HTTP backoff, and OPFS GC.
import init, {
    worker_decode_bundle,
    worker_transcode_bundle_lz4,
} from "./pkg/gemdota2_web.js";

const FETCH_TIMEOUT_MS = 30_000;
const MAX_FETCH_ATTEMPTS = 3;
const CACHE_NAME = "gd2-v13-blobs";
const TRANSIENT_HTTP_STATUSES = new Set([408, 429, 503]);

let initPromise = null;
let opfsBlobsDir = null;
let useOpfsSync = false;
let cacheApi = null;

const activeControllers = new Map();
const bgPersistQueue = [];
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

function sleepAbortable(ms, signal) {
    if (ms <= 0) return Promise.resolve();
    if (typeof AbortSignal === "undefined" || typeof AbortSignal.timeout !== "function") {
        return Promise.resolve();
    }
    return new Promise((resolve, reject) => {
        if (signal?.aborted) {
            reject(new DOMException("aborted", "AbortError"));
            return;
        }
        const timerSignal = AbortSignal.timeout(ms);
        const onTimer = () => {
            signal?.removeEventListener("abort", onAbort);
            resolve();
        };
        const onAbort = () => {
            timerSignal.removeEventListener("abort", onTimer);
            reject(new DOMException("aborted", "AbortError"));
        };
        timerSignal.addEventListener("abort", onTimer, { once: true });
        signal?.addEventListener("abort", onAbort, { once: true });
    });
}

function ensureInit() {
    if (!initPromise) {
        initPromise = (async () => {
            await init();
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
    if (bgDraining || activeForegroundJobs > 0 || bgPersistQueue.length === 0) {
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
                // Yield between items so any newly arrived foreground job runs immediately.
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

function buildFetchSignal(jobSignal) {
    if (typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function") {
        const timeoutSignal = AbortSignal.timeout(FETCH_TIMEOUT_MS);
        if (jobSignal && typeof AbortSignal.any === "function") {
            return AbortSignal.any([jobSignal, timeoutSignal]);
        }
        return jobSignal ?? timeoutSignal;
    }
    return jobSignal;
}

async function fetchWireBundle(url, expectedStoredLen, jobSignal, cacheMode) {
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
        try {
            const initObj = { cache: cacheMode };
            const sig = buildFetchSignal(jobSignal);
            if (sig) initObj.signal = sig;
            const resp = await fetch(url, initObj);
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
            // Skip Content-Length pre-check when transfer Content-Encoding is active (P2).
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
            const bytes = new Uint8Array(await resp.arrayBuffer());
            if (bytes.byteLength !== expectedStoredLen) {
                return {
                    ok: false,
                    rejected: true,
                    error: `body length ${bytes.byteLength} != expected ${expectedStoredLen}`,
                };
            }
            return { ok: true, bytes };
        } catch (err) {
            if (jobSignal?.aborted) {
                return { ok: false, cancelled: true, rejected: false, error: "cancelled" };
            }
            lastError = String(err);
        }
    }
    return { ok: false, rejected: false, error: lastError };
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
    } = job;

    const controller = new AbortController();
    activeControllers.set(job_id, controller);
    activeForegroundJobs++;
    try {
        try {
            await ensureInit();
        } catch (err) {
            // Init failures (e.g. transient wasm fetch error) are transient, not permanent.
            self.postMessage({
                ok: false,
                job_id,
                epoch,
                bucket,
                rejected: false,
                error: `worker init: ${err}`,
            });
            return;
        }

        if (attempt > 0) {
            const retryBackoffMs = Math.min(2000, 150 * Math.pow(2, attempt - 1));
            try {
                await sleepAbortable(retryBackoffMs, controller.signal);
            } catch {
                self.postMessage({ ok: false, cancelled: true, job_id, epoch, bucket });
                return;
            }
        }
        if (controller.signal.aborted) {
            self.postMessage({ ok: false, cancelled: true, job_id, epoch, bucket });
            return;
        }

        // 1. Check OPFS / Cache API warm local cache first.
        if (transcode_lz4 && codec === 2) {
            const lz4Name = `${bundle_b3}.lz4`;
            const cachedLz4 = await readCachedBlob(lz4Name);
            if (cachedLz4) {
                try {
                    const flat = worker_decode_bundle(
                        bucket,
                        bundle_b3,
                        stored_len,
                        raw_len,
                        raw_digest,
                        false,
                        cachedLz4,
                    );
                    if (controller.signal.aborted) {
                        self.postMessage({ ok: false, cancelled: true, job_id, epoch, bucket });
                        return;
                    }
                    self.postMessage(
                        { ok: true, job_id, epoch, bucket, flat, cacheHit: true },
                        [flat.buffer],
                    );
                    return;
                } catch (err) {
                    if (isWasmTrap(err)) throw err;
                    await deleteCachedBlob(lz4Name);
                }
            }
        }

        const rawName = `${bundle_b3}.gd2b`;
        const cachedRaw = await readCachedBlob(rawName);
        if (cachedRaw) {
            try {
                const flat = worker_decode_bundle(
                    bucket,
                    bundle_b3,
                    stored_len,
                    raw_len,
                    raw_digest,
                    true,
                    cachedRaw,
                );
                if (controller.signal.aborted) {
                    self.postMessage({ ok: false, cancelled: true, job_id, epoch, bucket });
                    return;
                }
                self.postMessage(
                    { ok: true, job_id, epoch, bucket, flat, cacheHit: true },
                    [flat.buffer],
                );
                // Lazily upgrade cached zstd blob to LZ4 in background if requested.
                if (transcode_lz4 && codec === 2) {
                    bgPersistQueue.push({
                        bundle_b3,
                        bucket,
                        codec,
                        stored_len,
                        raw_len,
                        raw_digest,
                        wireBytes: cachedRaw,
                        transcode_lz4: true,
                    });
                }
                return;
            } catch (err) {
                if (isWasmTrap(err)) throw err;
                await deleteCachedBlob(rawName);
            }
        }

        // 2. Cache miss: HTTP 200 immutable CAS fetch (`no-store` when OPFS is active to avoid
        //    double-storing in browser HTTP cache + OPFS; retry once with `reload` on bad digest).
        const url = `${store_base}/blobs/${bundle_b3}.gd2b`;
        const initialCacheMode = hasLocalCache() ? "no-store" : "force-cache";
        let fetched = await fetchWireBundle(url, stored_len, controller.signal, initialCacheMode);
        if (!fetched.ok) {
            self.postMessage({
                ok: false,
                cancelled: Boolean(fetched.cancelled),
                job_id,
                epoch,
                bucket,
                rejected: Boolean(fetched.rejected),
                error: fetched.error,
            });
            return;
        }

        // 3. Off-thread BLAKE3 + decompression (skipping redundant raw hash when stored digest verified).
        let flat;
        try {
            flat = worker_decode_bundle(
                bucket,
                bundle_b3,
                stored_len,
                raw_len,
                raw_digest,
                true,
                fetched.bytes,
            );
        } catch (firstErr) {
            if (isWasmTrap(firstErr)) throw firstErr;
            // Retry once with cache:"reload" in case an intermediary/HTTP cache served a corrupt 200.
            if (initialCacheMode !== "reload" && !controller.signal.aborted) {
                const reloaded = await fetchWireBundle(url, stored_len, controller.signal, "reload");
                if (reloaded.ok) {
                    try {
                        fetched = reloaded;
                        flat = worker_decode_bundle(
                            bucket,
                            bundle_b3,
                            stored_len,
                            raw_len,
                            raw_digest,
                            true,
                            fetched.bytes,
                        );
                    } catch (secondErr) {
                        if (isWasmTrap(secondErr)) throw secondErr;
                        self.postMessage({
                            ok: false,
                            job_id,
                            epoch,
                            bucket,
                            rejected: true,
                            error: String(secondErr),
                        });
                        return;
                    }
                } else {
                    self.postMessage({
                        ok: false,
                        cancelled: Boolean(reloaded.cancelled),
                        job_id,
                        epoch,
                        bucket,
                        rejected: true,
                        error: String(firstErr),
                    });
                    return;
                }
            } else {
                self.postMessage({
                    ok: false,
                    job_id,
                    epoch,
                    bucket,
                    rejected: true,
                    error: String(firstErr),
                });
                return;
            }
        }

        if (controller.signal.aborted) {
            self.postMessage({ ok: false, cancelled: true, job_id, epoch, bucket });
            return;
        }

        // 4. Zero-copy Transferable handoff to main thread FIRST (before any OPFS write/transcode!).
        self.postMessage(
            { ok: true, job_id, epoch, bucket, flat, cacheHit: false },
            [flat.buffer],
        );

        // 5. Queue lazy background persistence/LZ4 transcode using the compact wire bytes.
        if (hasLocalCache()) {
            bgPersistQueue.push({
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
        self.postMessage({
            ok: false,
            job_id,
            epoch,
            bucket,
            rejected: !fatal,
            fatalWorker: fatal,
            error: String(err),
        });
    } finally {
        activeControllers.delete(job_id);
        activeForegroundJobs = Math.max(0, activeForegroundJobs - 1);
        scheduleBgPersist();
    }
}

self.addEventListener("message", event => {
    const msg = event.data;
    if (!msg) return;
    if (msg.type === "cancel") {
        const ctrl = activeControllers.get(msg.job_id);
        if (ctrl) ctrl.abort();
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
    processJob(msg).catch(err => {
        const fatal = isWasmTrap(err);
        self.postMessage({
            ok: false,
            job_id: msg?.job_id ?? 0,
            epoch: msg?.epoch ?? 0,
            bucket: msg?.bucket ?? 0,
            rejected: !fatal,
            fatalWorker: fatal,
            error: String(err),
        });
    });
});
