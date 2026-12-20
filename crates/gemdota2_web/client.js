// Browser host glue over WebClient. Timestamps come strictly from DOM events
// and the embedding page's display callback (microseconds from timeOrigin).
// Physical W3C KeyboardEvent.code strings pass directly to Presenter without translation.

export function toMicros(ms) {
    return BigInt(Math.max(0, Math.round(ms * 1000)));
}

const FETCH_TIMEOUT_MS = 30_000;
const MAX_WORKER_POOL = 4;

function fetchWithTimeout(url, cacheMode) {
    const init = { cache: cacheMode };
    if (typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function") {
        init.signal = AbortSignal.timeout(FETCH_TIMEOUT_MS);
    }
    return fetch(url, init);
}

function normalizeWsUrl(address) {
    const trimmed = String(address ?? "").trim();
    if (/^wss?:\/\//i.test(trimmed)) return trimmed;
    const scheme = globalThis.location?.protocol === "https:" ? "wss://" : "ws://";
    return `${scheme}${trimmed}`;
}

export async function loadWebPack(
    client,
    baseUrl,
    onProgress = null,
    concurrency = MAX_WORKER_POOL,
    options = {},
) {
    const root = new URL(baseUrl.replace(/\/+$/, ""), globalThis.location?.href ?? "http://127.0.0.1/").href.replace(/\/+$/, "");
    const transcodeLz4 = Boolean(options.transcodeLz4 ?? true);

    // 1. Fetch mutable current.json (no-cache) and immutable roots/<b3>.gd2m (force-cache).
    const currentResp = await fetchWithTimeout(`${root}/current.json`, "no-cache");
    if (!currentResp.ok) throw new Error(`current.json HTTP ${currentResp.status}`);
    const current = await currentResp.json();
    const roots = current?.roots ?? {};
    const rootB3 = roots.bc ?? roots.astc ?? Object.values(roots)[0];
    if (typeof rootB3 !== "string" || rootB3.length !== 64) {
        throw new Error("current.json missing valid root_b3");
    }

    const manifestResp = await fetchWithTimeout(`${root}/roots/${rootB3}.gd2m`, "force-cache");
    if (!manifestResp.ok) throw new Error(`manifest HTTP ${manifestResp.status}`);
    const manifestBytes = new Uint8Array(await manifestResp.arrayBuffer());
    const meta = JSON.parse(client.mount_pack_manifest(rootB3, manifestBytes));

    // 2. Dedicated off-thread Web Worker pool (OPFS + HTTP 200 + BLAKE3 + decompress).
    const hw = typeof navigator !== "undefined" ? (navigator.hardwareConcurrency || MAX_WORKER_POOL) : MAX_WORKER_POOL;
    const poolSize = Math.max(1, Math.min(concurrency, MAX_WORKER_POOL, hw));
    const workerUrl = new URL("./pack_worker.js", import.meta.url);
    const workers = [];
    const idleWorkers = [];
    const pendingJobs = [];
    let inFlight = 0;
    let loaded = 0;
    let failed = 0;
    let scheduledTotal = 0;
    let reportedCount = 0;
    let persistRequested = false;
    let closed = false;
    let drainResolvers = [];

    function maybeReportProgress(force = false) {
        if (!onProgress) return;
        const done = loaded + failed;
        if (force || done - reportedCount >= 2) {
            reportedCount = done;
            onProgress({ loaded, failed, total: scheduledTotal });
        }
    }

    function maybeRequestPersist() {
        if (persistRequested) return;
        if (client.phase() === "Playing" && client.is_screen_ready()) {
            persistRequested = true;
            try {
                navigator?.storage?.persist?.().catch(() => {});
            } catch {}
        }
    }

    function resolveDrainIfIdle() {
        if (inFlight === 0 && pendingJobs.length === 0) {
            client.hydrate_pack(0n);
            maybeRequestPersist();
            maybeReportProgress(true);
            const resolvers = drainResolvers;
            drainResolvers = [];
            for (const resolve of resolvers) {
                resolve({
                    buckets: meta.bucket_count,
                    loaded,
                    failed,
                    totalBytes: meta.stored_bytes,
                });
            }
        }
    }

    function enqueueDesired() {
        if (closed) return;
        const desired = JSON.parse(client.desired_pack_jobs());
        for (const job of desired) {
            pendingJobs.push(job);
            scheduledTotal++;
        }
        dispatchAvailable();
    }

    function dispatchAvailable() {
        if (closed) return;
        while (idleWorkers.length > 0 && pendingJobs.length > 0) {
            const worker = idleWorkers.pop();
            const job = pendingJobs.shift();
            inFlight++;
            worker.postMessage({
                ...job,
                store_base: root,
                transcode_lz4: transcodeLz4,
            });
        }
        resolveDrainIfIdle();
    }

    for (let i = 0; i < poolSize; i++) {
        const worker = new Worker(workerUrl, { type: "module" });
        worker.addEventListener("message", event => {
            if (closed) return;
            inFlight = Math.max(0, inFlight - 1);
            idleWorkers.push(worker);
            const msg = event.data;
            if (msg && msg.ok) {
                try {
                    const flatView = msg.flat instanceof Uint8Array
                        ? msg.flat
                        : new Uint8Array(msg.flat);
                    client.push_decoded_bundle(
                        BigInt(msg.job_id),
                        BigInt(msg.epoch),
                        msg.bucket,
                        flatView,
                    );
                    loaded++;
                } catch (err) {
                    console.warn(`bucket ${msg.bucket} rejected:`, err);
                    failed++;
                }
            } else if (msg) {
                try {
                    client.pack_bundle_failed(
                        BigInt(msg.job_id ?? 0),
                        BigInt(msg.epoch ?? 0),
                        msg.bucket ?? 0,
                        Boolean(msg.rejected),
                    );
                } catch (err) {
                    console.warn(`bucket ${msg.bucket} fail record:`, err);
                }
                failed++;
            }
            maybeReportProgress(false);
            enqueueDesired();
        });
        worker.addEventListener("error", event => {
            console.error("pack worker error:", event.message ?? event);
        });
        workers.push(worker);
        idleWorkers.push(worker);
    }

    function pumpNeeded() {
        if (closed) return null;
        enqueueDesired();
        if (inFlight === 0 && pendingJobs.length === 0) {
            return null;
        }
        return new Promise(resolve => {
            drainResolvers.push(resolve);
        });
    }

    function close() {
        closed = true;
        for (const worker of workers) {
            worker.terminate();
        }
        workers.length = 0;
        idleWorkers.length = 0;
        pendingJobs.length = 0;
        resolveDrainIfIdle();
    }

    const initialPump = pumpNeeded();
    const summary = initialPump
        ? await initialPump
        : {
            buckets: meta.bucket_count,
            loaded,
            failed,
            totalBytes: meta.stored_bytes,
        };
    return { ...summary, pumpNeeded, close };
}

function canvasPixel(canvas, event) {
    const rect = canvas.getBoundingClientRect();
    const scaleX = rect.width > 0 ? canvas.width / rect.width : 1;
    const scaleY = rect.height > 0 ? canvas.height / rect.height : 1;
    return [
        Math.max(0, Math.min(canvas.width - 1, Math.round((event.clientX - rect.left) * scaleX))),
        Math.max(0, Math.min(canvas.height - 1, Math.round((event.clientY - rect.top) * scaleY))),
    ];
}

export function bindWebClient({ client, canvas, socket = null, packLoader = null }) {
    const controller = new AbortController();
    const { signal } = controller;
    let activeSocket = null;
    let socketController = null;
    let activePackLoader = packLoader;
    let lastMs = 0;
    const stamp = ms => {
        if (ms > lastMs) lastMs = ms;
        return toMicros(lastMs);
    };

    function flush() {
        if (!activeSocket || activeSocket.readyState !== WebSocket.OPEN) return;
        for (let frame = client.outgoing(); frame; frame = client.outgoing()) {
            activeSocket.send(frame);
        }
    }

    function detachSocket(closeSocket = false) {
        const prev = activeSocket;
        const prevCtrl = socketController;
        activeSocket = null;
        socketController = null;
        if (prevCtrl) prevCtrl.abort();
        if (
            closeSocket &&
            prev &&
            (prev.readyState === WebSocket.OPEN || prev.readyState === WebSocket.CONNECTING)
        ) {
            prev.close(1000, "client closed");
        }
    }

    function attachSocket(sock, addressLabel = "") {
        detachSocket(false);
        activeSocket = sock;
        socketController = new AbortController();
        const sockSignal = socketController.signal;
        let errored = false;
        sock.binaryType = "arraybuffer";
        sock.addEventListener("open", () => flush(), { signal: sockSignal });
        sock.addEventListener("message", event => {
            if (sock !== activeSocket) return;
            if (event.data instanceof ArrayBuffer) {
                try {
                    client.incoming(stamp(event.timeStamp), new Uint8Array(event.data));
                    processHostCommands(event.timeStamp);
                    flush();
                } catch (err) {
                    console.error("server frame rejected:", err);
                    detachSocket(true);
                    client.on_connect_error(stamp(event.timeStamp), String(err));
                }
            }
        }, { signal: sockSignal });
        sock.addEventListener("error", () => {
            if (sock === activeSocket) errored = true;
        }, { signal: sockSignal });
        sock.addEventListener("close", event => {
            if (sock !== activeSocket) return;
            activeSocket = null;
            socketController = null;
            const reason = event.reason
                ? `Connection closed: ${event.reason}`
                : errored
                    ? `Connection failed${addressLabel ? ` (${addressLabel})` : ""}`
                    : "Connection closed by server";
            client.on_disconnect(reason);
        }, { signal: sockSignal });
    }

    function processHostCommands(ms) {
        const cmds = client.take_host_commands();
        if (!cmds || cmds.length === 0) return;
        for (let i = 0; i < cmds.length; ) {
            const kind = cmds[i++];
            if (kind === "connect" && i + 2 < cmds.length) {
                const address = cmds[i++];
                const name = cmds[i++];
                const role = Number(cmds[i++]) || 0;
                detachSocket(true);
                const url = normalizeWsUrl(address);
                try {
                    client.begin_connect(stamp(ms), name || "Player", role);
                    const ws = new WebSocket(url);
                    attachSocket(ws, url);
                    flush();
                } catch (err) {
                    detachSocket(true);
                    client.on_connect_error(stamp(ms), `connect to ${url} failed: ${err}`);
                }
            } else if (kind === "disconnect") {
                flush();
                detachSocket(true);
                client.disconnect(stamp(ms));
            }
        }
    }

    if (socket) {
        attachSocket(socket);
    }

    canvas.addEventListener("pointermove", event => {
        const [x, y] = canvasPixel(canvas, event);
        client.pointer_event(stamp(event.timeStamp), 0, x, y, event.shiftKey);
        processHostCommands(event.timeStamp);
    }, { signal });

    canvas.addEventListener("pointerdown", event => {
        const [x, y] = canvasPixel(canvas, event);
        const kind = event.button === 2 ? 3 : event.button === 0 ? 1 : -1;
        if (kind >= 0) {
            client.pointer_event(stamp(event.timeStamp), kind, x, y, event.shiftKey);
            processHostCommands(event.timeStamp);
            flush();
        }
    }, { signal });

    canvas.addEventListener("pointerup", event => {
        if (event.button !== 0) return;
        const [x, y] = canvasPixel(canvas, event);
        client.pointer_event(stamp(event.timeStamp), 2, x, y, event.shiftKey);
        processHostCommands(event.timeStamp);
        flush();
    }, { signal });

    canvas.addEventListener("pointerleave", event => {
        client.pointer_event(stamp(event.timeStamp), 4, 0, 0, false);
    }, { signal });

    canvas.addEventListener("contextmenu", event => event.preventDefault(), { signal });

    canvas.addEventListener("wheel", event => {
        event.preventDefault();
        const steps = event.deltaY < 0 ? 1 : event.deltaY > 0 ? -1 : 0;
        if (steps !== 0) client.wheel_event(stamp(event.timeStamp), steps);
    }, { signal, passive: false });

    const handleKey = down => event => {
        if (!event.code) return;
        const flags =
            (event.altKey ? 1 : 0)
            | (event.ctrlKey ? 2 : 0)
            | (event.shiftKey ? 4 : 0)
            | (event.repeat ? 8 : 0);
        const consumed = client.key_event(
            stamp(event.timeStamp),
            event.code,
            flags,
            down,
        );
        if (consumed) event.preventDefault();
        processHostCommands(event.timeStamp);
        flush();
    };
    window.addEventListener("keydown", handleKey(true), { signal });
    window.addEventListener("keyup", handleKey(false), { signal });

    return {
        stamp,
        setPackLoader(loader) {
            activePackLoader = loader;
        },
        present(timeStampMs) {
            processHostCommands(timeStampMs);
            flush();
            if (activePackLoader) activePackLoader.pumpNeeded();
            return client.present(stamp(timeStampMs));
        },
        flush,
        close() {
            activePackLoader?.close?.();
            detachSocket(true);
            controller.abort();
        },
    };
}
