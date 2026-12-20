// Dedicated Pack v13 fetch + OPFS/Cache + BLAKE3 verify + decompress Web Worker.
// Runs 100% off the main thread and transfers decoded flat buffers zero-copy (`Transferable`).
import init, {
    worker_decode_bundle,
    worker_transcode_bundle_lz4,
} from "./pkg/gemdota2_web.js";

const FETCH_TIMEOUT_MS = 30_000;
const MAX_FETCH_ATTEMPTS = 3;
const CACHE_NAME = "gd2-v13-blobs";

let initPromise = null;
let opfsBlobsDir = null;
let useOpfsSync = false;
let cacheApi = null;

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
        })();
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

async function fetchWireBundle(url, expectedStoredLen) {
    let lastError = "fetch failed";
    for (let attempt = 0; attempt < MAX_FETCH_ATTEMPTS; attempt++) {
        try {
            const initObj = { cache: "force-cache" };
            if (typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function") {
                initObj.signal = AbortSignal.timeout(FETCH_TIMEOUT_MS);
            }
            const resp = await fetch(url, initObj);
            if (resp.status >= 400 && resp.status < 500) {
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
            const contentLength = resp.headers.get("Content-Length");
            if (contentLength !== null && Number(contentLength) !== expectedStoredLen) {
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
            lastError = String(err);
        }
    }
    return { ok: false, rejected: false, error: lastError };
}

async function processJob(job) {
    await ensureInit();
    const {
        job_id,
        epoch,
        bucket,
        bundle_b3,
        codec,
        stored_len,
        raw_len,
        raw_digest,
        store_base,
        transcode_lz4 = false,
    } = job;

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
                self.postMessage(
                    { ok: true, job_id, epoch, bucket, flat, cacheHit: true },
                    [flat.buffer],
                );
                return;
            } catch {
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
            self.postMessage(
                { ok: true, job_id, epoch, bucket, flat, cacheHit: true },
                [flat.buffer],
            );
            return;
        } catch {
            await deleteCachedBlob(rawName);
        }
    }

    // 2. Cache miss: plain HTTP 200 immutable CAS fetch with Content-Length pre-check.
    const url = `${store_base}/blobs/${bundle_b3}.gd2b`;
    const fetched = await fetchWireBundle(url, stored_len);
    if (!fetched.ok) {
        self.postMessage({
            ok: false,
            job_id,
            epoch,
            bucket,
            rejected: fetched.rejected,
            error: fetched.error,
        });
        return;
    }

    // 3. Off-thread BLAKE3 + decompression + raw_digest verification.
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
    } catch (err) {
        self.postMessage({
            ok: false,
            job_id,
            epoch,
            bucket,
            rejected: true,
            error: String(err),
        });
        return;
    }

    // 4. Persist verified bundle into OPFS (optionally transcoded to LZ4 for fast warm reads).
    if (transcode_lz4 && codec === 2) {
        try {
            const lz4Wire = worker_transcode_bundle_lz4(bucket, raw_len, raw_digest, flat);
            await writeCachedBlob(`${bundle_b3}.lz4`, lz4Wire);
        } catch {
            await writeCachedBlob(rawName, fetched.bytes);
        }
    } else {
        await writeCachedBlob(rawName, fetched.bytes);
    }

    // 5. Zero-copy Transferable ArrayBuffer handoff back to main thread.
    self.postMessage(
        { ok: true, job_id, epoch, bucket, flat, cacheHit: false },
        [flat.buffer],
    );
}

self.addEventListener("message", event => {
    const job = event.data;
    processJob(job).catch(err => {
        self.postMessage({
            ok: false,
            job_id: job?.job_id ?? 0,
            epoch: job?.epoch ?? 0,
            bucket: job?.bucket ?? 0,
            rejected: true,
            error: String(err),
        });
    });
});
