// Browser host glue over WebClient. Timestamps come strictly from DOM events
// and the embedding page's display callback (microseconds from timeOrigin).
// Physical W3C KeyboardEvent.code strings pass directly to Presenter without translation.

export function toMicros(ms) {
    return BigInt(Math.max(0, Math.round(ms * 1000)));
}

const FETCH_TIMEOUT_MS = 30_000;
const DEFAULT_JOB_WATCHDOG_MS = 35_000;
const MAX_WORKER_POOL = 4;
const MAX_CONSECUTIVE_SPAWN_FAILURES = 3;
const HEX64_RE = /^[0-9a-f]{64}$/;

// Single shared same-origin URL validator used by index.html AND verified by tests.
// Rejects cross-origin hosts (`//evil`, `\\evil`, `https://evil`), non-HTTP(S) schemes
// (`javascript:`, `data:`), and control characters while preserving valid same-origin paths.
export function resolveSameOriginUrl(raw, label = "resource", baseHref = globalThis.location?.href) {
    if (typeof raw !== "string" || raw.trim().length === 0) {
        throw new Error(`empty ${label} URL rejected`);
    }
    if (/[\u0000-\u001f\u007f]/.test(raw) || raw.startsWith("\\")) {
        throw new Error(`invalid ${label} URL rejected`);
    }
    const base = new URL(baseHref ?? "http://127.0.0.1/");
    const resolved = new URL(raw, base);
    if (
        (resolved.protocol !== "http:" && resolved.protocol !== "https:") ||
        resolved.origin !== base.origin
    ) {
        throw new Error(`cross-origin ${label} URL rejected: ${resolved.origin}`);
    }
    return resolved.href;
}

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

// The seat of a match that goes on, for this tab alone and only until it is closed. A browser can
// refuse a page its storage, and then a page that is loaded again knows of no match.
const SEAT_KEY = "gemdota.seat";
function keptSeat() {
    try {
        return globalThis.sessionStorage.getItem(SEAT_KEY);
    } catch {
        return null;
    }
}
function keepSeat(text) {
    try {
        if (text === null) globalThis.sessionStorage.removeItem(SEAT_KEY);
        else globalThis.sessionStorage.setItem(SEAT_KEY, text);
    } catch (err) {
        console.warn("the seat is not kept:", err);
    }
}

// The services and the profiles of the player, for every page from here on.
const ACCOUNTS_KEY = "gemdota.accounts";
function keptAccounts() {
    try {
        return globalThis.localStorage.getItem(ACCOUNTS_KEY);
    } catch {
        return null;
    }
}
// What another build has kept, or what is damaged, gets a key that no other text has before anything takes
// its place. While it cannot, nothing is kept.
let accountsAreInTheWay = false;
function setAccountsAside(text) {
    accountsAreInTheWay = true;
    try {
        const storage = globalThis.localStorage;
        for (let n = 1; n <= 100; n++) {
            const key = `${ACCOUNTS_KEY}.damaged${n === 1 ? "" : `-${n}`}`;
            const taken = storage.getItem(key);
            if (taken !== null && taken !== text) continue;
            storage.setItem(key, text);
            storage.removeItem(ACCOUNTS_KEY);
            accountsAreInTheWay = false;
            console.warn("the kept accounts are unreadable and set aside as", key);
            return;
        }
        console.warn("there are too many unreadable accounts");
    } catch (err) {
        console.warn("the unreadable accounts are not set aside:", err);
    }
}
function keepAccounts(text) {
    if (accountsAreInTheWay) {
        console.warn("the accounts are not kept: unreadable ones are in the way");
        return;
    }
    try {
        globalThis.localStorage.setItem(ACCOUNTS_KEY, text);
    } catch (err) {
        console.warn("the accounts are not kept:", err);
    }
}

// The seats that are being given up, each over a socket of its own, so that no server waits for a player
// who does not come back. The words of a farewell are those of a `SeatFarewell`. Nobody waits for them:
// it ends by itself within seconds, and with the page.
class Farewells {
    #underWay = new Set();
    #stamp;

    constructor(stamp) {
        this.#stamp = stamp;
    }

    say(url, words) {
        this.#underWay.add({ url, words, socket: null });
    }

    // Called once a frame, as whatever is due is.
    step(ms) {
        for (const farewell of this.#underWay) {
            try {
                if (farewell.words.redials(this.#stamp(ms))) this.#dial(farewell);
            } catch (err) {
                console.warn("the seat is not given up:", err);
                this.#end(farewell);
                continue;
            }
            if (farewell.words.is_over()) this.#end(farewell);
        }
    }

    close() {
        for (const farewell of this.#underWay) this.#end(farewell);
    }

    #end(farewell) {
        this.#underWay.delete(farewell);
        this.#hangUp(farewell);
        farewell.words.free();
    }

    #hangUp(farewell) {
        const { socket } = farewell;
        farewell.socket = null;
        socket?.close(1000, "seat given up");
    }

    #dial(farewell) {
        const { url, words } = farewell;
        const socket = new WebSocket(url);
        socket.binaryType = "arraybuffer";
        farewell.socket = socket;
        const isOn = () => farewell.socket === socket;
        const flush = () => {
            for (let frame = words.outgoing(); frame; frame = words.outgoing()) socket.send(frame);
        };
        socket.addEventListener("open", () => {
            if (isOn()) flush();
        });
        socket.addEventListener("message", event => {
            if (!isOn()) return;
            if (words.incoming(new Uint8Array(event.data))) {
                flush();
            } else {
                this.#hangUp(farewell);
                words.on_disconnect(this.#stamp(event.timeStamp));
            }
        });
        socket.addEventListener("close", event => {
            if (!isOn()) return;
            farewell.socket = null;
            words.on_disconnect(this.#stamp(event.timeStamp));
        });
    }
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
    const watchdogMs = Number(options.jobWatchdogMs ?? DEFAULT_JOB_WATCHDOG_MS);
    const idleTimeoutMs = options.idleTimeoutMs ? Number(options.idleTimeoutMs) : null;
    const onFatalError = typeof options.onFatalError === "function" ? options.onFatalError : null;
    const workerUrl = options.workerUrl ?? new URL("./pack_worker.js", import.meta.url);
    const wasmModule = options.wasmModule ?? null;

    // Request persistent storage early on mount so browser doesn't evict OPFS mid-session.
    try {
        navigator?.storage?.persist?.().catch(() => {});
    } catch {}

    // 1. Fetch mutable current.json (no-cache), validate ABI + GPU texture tier + 64-hex rootB3.
    let currentText;
    if (options.prefetchedCurrent) {
        currentText = await options.prefetchedCurrent;
    } else {
        const currentResp = await fetchWithTimeout(`${root}/current.json`, "no-cache");
        if (!currentResp.ok) throw new Error(`current.json HTTP ${currentResp.status}`);
        currentText = await currentResp.text();
    }
    const rootB3 = client.select_pack_root(currentText);
    if (typeof rootB3 !== "string" || !HEX64_RE.test(rootB3)) {
        throw new Error(`current.json produced invalid root_b3: ${rootB3}`);
    }

    const manifestResp = await fetchWithTimeout(`${root}/roots/${rootB3}.gd2m`, "force-cache");
    if (!manifestResp.ok) throw new Error(`manifest HTTP ${manifestResp.status}`);
    const manifestBytes = new Uint8Array(await manifestResp.arrayBuffer());

    // 2. Size worker pool BEFORE mounting so Loader::max_in_flight matches worker slots.
    const hw = typeof navigator !== "undefined" ? (navigator.hardwareConcurrency || MAX_WORKER_POOL) : MAX_WORKER_POOL;
    const poolSize = Math.max(1, Math.min(concurrency, MAX_WORKER_POOL, hw));
    const meta = JSON.parse(client.mount_pack_manifest(rootB3, manifestBytes, poolSize));

    const slots = [];
    const pendingJobs = [];
    const jobToSlot = new Map();
    const bgFlushResolvers = new Map();
    let nextBgFlushReqId = 1;
    let inFlight = 0;
    let loaded = 0;
    let failed = 0;
    let scheduledTotal = 0;
    let reportedCount = 0;
    let closed = false;
    let poolFatalError = null;
    let gcScheduled = false;
    let resolvingDrain = false;
    let blockingDrainResolvers = [];
    let allDrainResolvers = [];

    function hasBlockingWork() {
        for (const job of pendingJobs) {
            if ((job.priority ?? 0) === 0) return true;
        }
        for (const slot of slots) {
            if (slot.activeJob && (slot.activeJob.priority ?? 0) === 0) return true;
        }
        return false;
    }

    function maybeScheduleGc() {
        if (gcScheduled || closed || poolFatalError !== null) return;
        if (
            slots.length > 0 &&
            slots[0].worker &&
            Array.isArray(meta.live_blobs) &&
            meta.live_blobs.length > 0
        ) {
            gcScheduled = true;
            slots[0].worker.postMessage({
                type: "gc",
                live: meta.live_blobs,
                maxDeletes: 128,
            });
        }
    }

    function makeSummary() {
        return {
            buckets: meta.bucket_count,
            loaded,
            failed,
            totalBytes: meta.stored_bytes,
            fatalError: poolFatalError,
        };
    }

    function maybeReportProgress(force = false) {
        if (!onProgress) return;
        const done = loaded + failed;
        if (force || done - reportedCount >= 2) {
            reportedCount = done;
            onProgress({ loaded, failed, total: scheduledTotal, fatalError: poolFatalError });
        }
    }

    function resolveDrainIfIdle() {
        if (resolvingDrain) return;
        resolvingDrain = true;
        try {
            if (!hasBlockingWork()) {
                client.hydrate_pack(0n);
                if (!closed && poolFatalError === null && client.pack_work_dirty()) {
                    enqueueDesired(true);
                }
                if (!hasBlockingWork()) {
                    maybeScheduleGc();
                    maybeReportProgress(true);
                    const resolvers = blockingDrainResolvers;
                    blockingDrainResolvers = [];
                    const summary = makeSummary();
                    for (const resolve of resolvers) {
                        resolve(summary);
                    }
                }
            }
            if (inFlight === 0 && pendingJobs.length === 0) {
                maybeScheduleGc();
                maybeReportProgress(true);
                const resolvers = allDrainResolvers;
                allDrainResolvers = [];
                const summary = makeSummary();
                for (const resolve of resolvers) {
                    resolve(summary);
                }
            }
        } finally {
            resolvingDrain = false;
        }
    }

    function clearWatchdog(slot) {
        if (slot.watchdog !== null) {
            clearTimeout(slot.watchdog);
            slot.watchdog = null;
        }
    }

    // Idle watchdog armed on active job AND re-armed on every worker progress heartbeat.
    function armWatchdog(slot) {
        clearWatchdog(slot);
        const job = slot.activeJob;
        if (job && watchdogMs > 0) {
            slot.watchdog = setTimeout(() => {
                if (slot.activeJob && slot.activeJob.job_id === job.job_id) {
                    respawnSlot(slot, `watchdog stall (${watchdogMs}ms) on bucket ${job.bucket}`);
                }
            }, watchdogMs);
        }
    }

    function takeSlotJob(slot) {
        clearWatchdog(slot);
        const job = slot.activeJob;
        slot.activeJob = null;
        if (job) {
            jobToSlot.delete(job.job_id);
            inFlight = Math.max(0, inFlight - 1);
        }
        return job;
    }

    function failAllPendingOnPoolDeath(reason) {
        const queued = pendingJobs.splice(0, pendingJobs.length);
        for (const job of queued) {
            try {
                client.pack_bundle_failed(
                    BigInt(job.job_id),
                    BigInt(job.epoch),
                    job.bucket,
                    false,
                );
            } catch {}
            failed++;
        }
        poolFatalError = `Asset worker pool unavailable after ${MAX_CONSECUTIVE_SPAWN_FAILURES} consecutive failures (${reason})`;
        console.error(poolFatalError);
        if (onFatalError) {
            try {
                onFatalError(poolFatalError);
            } catch {}
        }
        resolveDrainIfIdle();
    }

    // Fail the dead worker's active job as transient, terminate, and respawn up to
    // MAX_CONSECUTIVE_SPAWN_FAILURES consecutive failures (preventing unbounded respawn storms).
    function respawnSlot(slot, reason) {
        if (closed) return;
        const failedJob = takeSlotJob(slot);
        try {
            slot.worker?.terminate();
        } catch {}
        slot.worker = null;

        if (failedJob) {
            try {
                client.pack_bundle_failed(
                    BigInt(failedJob.job_id),
                    BigInt(failedJob.epoch),
                    failedJob.bucket,
                    false,
                );
            } catch (err) {
                console.warn(`bucket ${failedJob.bucket} respawn fail record:`, err);
            }
            failed++;
        }

        slot.consecutiveSpawnFailures++;
        if (slot.consecutiveSpawnFailures >= MAX_CONSECUTIVE_SPAWN_FAILURES) {
            slot.dead = true;
            console.error(`pack worker slot retired after ${slot.consecutiveSpawnFailures} consecutive failures:`, reason);
            const anyAlive = slots.some(s => !s.dead);
            if (!anyAlive) {
                failAllPendingOnPoolDeath(reason);
                return;
            }
            maybeReportProgress(false);
            enqueueDesired(true);
            return;
        }

        console.warn("pack worker respawned:", reason);
        attachWorkerToSlot(slot);
        maybeReportProgress(false);
        enqueueDesired(true);
    }

    function attachWorkerToSlot(slot) {
        const worker = new Worker(workerUrl, { type: "module" });
        slot.worker = worker;
        slot.activeJob = null;
        slot.watchdog = null;
        if (wasmModule) {
            worker.postMessage({ type: "init", wasm_module: wasmModule });
        }

        worker.addEventListener("message", event => {
            if (closed || slot.worker !== worker) return;
            const msg = event.data;
            if (!msg) return;
            // Worker produced a valid message -> reset consecutive spawn failure counter.
            slot.consecutiveSpawnFailures = 0;
            if (msg.type === "gc_done") return;
            if (msg.type === "progress") {
                // Re-arm idle watchdog on every live download progress heartbeat.
                if (slot.activeJob && slot.activeJob.job_id === msg.job_id) {
                    armWatchdog(slot);
                }
                return;
            }
            if (msg.type === "bg_flushed") {
                const res = bgFlushResolvers.get(msg.req_id);
                if (res) {
                    bgFlushResolvers.delete(msg.req_id);
                    res();
                }
                return;
            }
            if (msg.fatalWorker) {
                respawnSlot(slot, msg.error ?? "wasm trap");
                return;
            }
            takeSlotJob(slot);
            if (msg.cancelled) {
                dispatchAvailable();
                return;
            }
            // Refill idle worker slots BEFORE synchronously copying this decoded flat buffer into
            // WASM linear memory so workers stay busy across main-thread admission work.
            dispatchPendingOnly();
            if (msg.ok) {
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
            } else {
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
            enqueueDesired(true);
        });

        worker.addEventListener("error", event => {
            if (closed || slot.worker !== worker) return;
            respawnSlot(slot, event.message ?? "worker error");
        });

        worker.addEventListener("messageerror", () => {
            if (closed || slot.worker !== worker) return;
            respawnSlot(slot, "worker messageerror");
        });
    }

    function enqueueDesired(force = false) {
        if (closed || poolFatalError !== null) {
            resolveDrainIfIdle();
            return;
        }
        if (!force && !client.pack_work_dirty()) {
            resolveDrainIfIdle();
            return;
        }
        const plan = JSON.parse(client.desired_pack_jobs());
        // Purge cancelled IDs from pendingJobs AND abort active workers immediately.
        if (Array.isArray(plan.cancel) && plan.cancel.length > 0) {
            const cancelSet = new Set(plan.cancel);
            for (let i = pendingJobs.length - 1; i >= 0; i--) {
                if (cancelSet.has(pendingJobs[i].job_id)) {
                    pendingJobs.splice(i, 1);
                }
            }
            for (const cancelId of plan.cancel) {
                const slot = jobToSlot.get(cancelId);
                if (slot && slot.worker) {
                    slot.worker.postMessage({ type: "cancel", job_id: cancelId });
                }
            }
        }
        if (Array.isArray(plan.jobs)) {
            for (const job of plan.jobs) {
                pendingJobs.push(job);
                scheduledTotal++;
            }
        }
        dispatchAvailable();
    }

    function dispatchPendingOnly() {
        if (closed || poolFatalError !== null) {
            return;
        }
        for (const slot of slots) {
            if (pendingJobs.length === 0) break;
            if (slot.dead || !slot.worker || slot.activeJob !== null) continue;
            const job = pendingJobs.shift();
            slot.activeJob = job;
            jobToSlot.set(job.job_id, slot);
            inFlight++;
            armWatchdog(slot);
            const payload = {
                ...job,
                store_base: root,
                transcode_lz4: transcodeLz4,
            };
            if (idleTimeoutMs !== null) {
                payload.idle_timeout_ms = idleTimeoutMs;
            }
            slot.worker.postMessage(payload);
        }
    }

    function dispatchAvailable() {
        dispatchPendingOnly();
        resolveDrainIfIdle();
    }

    for (let i = 0; i < poolSize; i++) {
        const slot = {
            worker: null,
            activeJob: null,
            watchdog: null,
            consecutiveSpawnFailures: 0,
            dead: false,
        };
        attachWorkerToSlot(slot);
        slots.push(slot);
    }

    function pumpNeeded(force = false) {
        if (closed || poolFatalError !== null) return null;
        if (!force && inFlight === 0 && pendingJobs.length === 0 && !client.pack_work_dirty()) {
            return null;
        }
        enqueueDesired(force);
        if (!hasBlockingWork()) {
            return null;
        }
        return new Promise(resolve => {
            blockingDrainResolvers.push(resolve);
        });
    }

    function drainAll() {
        if (closed || poolFatalError !== null) return Promise.resolve(makeSummary());
        enqueueDesired(true);
        if (inFlight === 0 && pendingJobs.length === 0) {
            return Promise.resolve(makeSummary());
        }
        return new Promise(resolve => {
            allDrainResolvers.push(resolve);
        });
    }

    async function flushOpfs() {
        if (closed) return;
        await Promise.all(
            slots.map(
                slot =>
                    new Promise(resolve => {
                        if (!slot.worker || slot.dead) {
                            resolve();
                            return;
                        }
                        const reqId = nextBgFlushReqId++;
                        bgFlushResolvers.set(reqId, resolve);
                        slot.worker.postMessage({ type: "flush_bg", req_id: reqId });
                    }),
            ),
        );
    }

    function close() {
        closed = true;
        for (const slot of slots) {
            takeSlotJob(slot);
            try {
                slot.worker?.terminate();
            } catch {}
            slot.worker = null;
        }
        slots.length = 0;
        pendingJobs.length = 0;
        jobToSlot.clear();
        for (const resolve of bgFlushResolvers.values()) resolve();
        bgFlushResolvers.clear();
        resolveDrainIfIdle();
    }

    const initialPump = pumpNeeded(true);
    const summary = initialPump
        ? await initialPump
        : {
            buckets: meta.bucket_count,
            loaded,
            failed,
            totalBytes: meta.stored_bytes,
            fatalError: poolFatalError,
        };
    return {
        ...summary,
        fatalError: () => poolFatalError,
        pumpNeeded,
        drainAll,
        flushOpfs,
        close,
    };
}

function edgeExitPixel(canvas, event) {
    const rect = canvas.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0 || canvas.width <= 0 || canvas.height <= 0) {
        return null;
    }
    const scaleX = canvas.width / rect.width;
    const scaleY = canvas.height / rect.height;
    const left = event.clientX <= rect.left + 1;
    const right = event.clientX >= rect.right - 1;
    const top = event.clientY <= rect.top + 1;
    const bottom = event.clientY >= rect.bottom - 1;
    const outside = left || right || top || bottom;
    const x = left
        ? 0
        : right
            ? canvas.width - 1
            : Math.max(0, Math.min(canvas.width - 1, Math.round((event.clientX - rect.left) * scaleX)));
    const y = top
        ? 0
        : bottom
            ? canvas.height - 1
            : Math.max(0, Math.min(canvas.height - 1, Math.round((event.clientY - rect.top) * scaleY)));
    return { outside, pixel: [x, y] };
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

export function bindWebClient({
    client,
    canvas,
    socket = null,
    packLoader = null,
    recordingInput = null,
    avatarInput = null,
    onAudioUnavailable = () => {},
}) {
    const controller = new AbortController();
    const { signal } = controller;
    let activeSocket = null;
    let socketController = null;
    let dialedUrl = "";
    let activePackLoader = packLoader;
    let closed = false;
    let lastMs = 0;
    const stamp = ms => {
        if (ms > lastMs) lastMs = ms;
        return toMicros(lastMs);
    };

    // Lazy-load `./audio/device.js` on the first user gesture, so that missing or blocked audio
    // scripts never prevent Main Menu boot. The game goes on without sound and says so once.
    let audio = null;
    let audioInitPromise = null;
    let audioUnavailable = false;
    let audioFailureReported = false;
    const reportAudioFailure = error => {
        console.warn("Web audio unavailable:", error);
        if (audioFailureReported) return;
        audioFailureReported = true;
        onAudioUnavailable();
    };
    const ensureAudioFromGesture = event => {
        if (
            closed
            || audioUnavailable
            || !event.isTrusted
            || typeof client.attach_audio !== "function"
            || typeof AudioContext === "undefined"
        ) {
            return;
        }
        if (audio) {
            audio.enable();
            return;
        }
        if (audioInitPromise) return;
        audioInitPromise = import("./audio/device.js")
            .then(({ audioDevice }) => {
                if (closed) return;
                audio = audioDevice(outlet => client.attach_audio(outlet), status => {
                    if (status.type === "failure") reportAudioFailure(status.error);
                });
                audio.enable();
            })
            .catch(err => {
                audioUnavailable = true;
                reportAudioFailure(err);
            })
            .finally(() => {
                audioInitPromise = null;
            });
    };
    for (const name of ["pointerdown", "keydown", "touchend"]) {
        window.addEventListener(name, ensureAudioFromGesture, { signal, capture: true });
    }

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

    const farewells = new Farewells(stamp);

    function dial(url) {
        attachSocket(new WebSocket(url), url);
    }

    // The client says when a connection that broke is due to be made again, if at all.
    function redialIfDue(ms) {
        try {
            if (client.redials(stamp(ms))) dial(dialedUrl);
        } catch (err) {
            detachSocket(true);
            client.on_connect_error(stamp(ms), `connect to ${dialedUrl} failed: ${err}`);
        }
    }

    function attachSocket(sock, addressLabel = "") {
        detachSocket(false);
        activeSocket = sock;
        dialedUrl = sock.url;
        socketController = new AbortController();
        const sockSignal = socketController.signal;
        let errored = false;
        sock.binaryType = "arraybuffer";
        sock.addEventListener("open", () => flush(), { signal: sockSignal });
        sock.addEventListener("message", event => {
            if (sock !== activeSocket) return;
            if (event.data instanceof ArrayBuffer) {
                try {
                    const goesOn = client.incoming(stamp(event.timeStamp), new Uint8Array(event.data));
                    if (!goesOn) {
                        detachSocket(true);
                        client.on_disconnect(stamp(event.timeStamp), false, 1006, "Connection closed by server");
                    }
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
            client.on_disconnect(stamp(event.timeStamp), event.wasClean, event.code, reason);
        }, { signal: sockSignal });
    }

    // The style of every cursor that has been shown on a display with so many pixels for each of the
    // page, by its name and size.
    const cursorStyles = new Map();
    let cursorDensity = globalThis.devicePixelRatio || 1;
    function cursorStyle(name) {
        const density = cursorDensity;
        const side = client.cursor_side(density);
        const key = `${name}/${side}`;
        const known = cursorStyles.get(key);
        if (known) return known;
        const picture = client.cursor_picture(name, side);
        if (!picture) return "";
        const [x, y] = picture;
        const sheet = document.createElement("canvas");
        sheet.width = sheet.height = side;
        const pixels = new ImageData(new Uint8ClampedArray(picture.subarray(2)), side, side);
        sheet.getContext("2d").putImageData(pixels, 0, 0);
        const url = `url(${sheet.toDataURL("image/png")})`;
        const image = density === 1 ? url : `image-set(${url} ${density}x)`;
        const style = `${image} ${Math.floor(x / density)} ${Math.floor(y / density)}, auto`;
        cursorStyles.set(key, style);
        return style;
    }

    function showCursor(name) {
        canvas.style.cursor = cursorStyle(name);
        canvas.dataset.cursor = name;
    }

    // Another display or another zoom has more or fewer pixels, and nobody has to move the pointer
    // for it.
    function followDensity() {
        const density = globalThis.devicePixelRatio || 1;
        if (density === cursorDensity) return;
        cursorDensity = density;
        cursorStyles.clear();
        if (canvas.dataset.cursor) showCursor(canvas.dataset.cursor);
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
                    dial(url);
                    flush();
                } catch (err) {
                    detachSocket(true);
                    client.on_connect_error(stamp(ms), `connect to ${url} failed: ${err}`);
                }
            } else if (kind === "disconnect") {
                flush();
                detachSocket(true);
                client.disconnect(stamp(ms));
            } else if (kind === "keep_seat" && i < cmds.length) {
                keepSeat(cmds[i++]);
            } else if (kind === "forget_seat") {
                keepSeat(null);
            } else if (kind === "give_up_seat" && i + 1 < cmds.length) {
                const url = normalizeWsUrl(cmds[i++]);
                const text = cmds[i++];
                try {
                    farewells.say(url, client.farewell(stamp(ms), text));
                } catch (err) {
                    console.warn("the seat is not given up:", err);
                }
            } else if (kind === "choose_recording") {
                recordingInput?.click();
            } else if (kind === "choose_avatar") {
                avatarInput?.click();
            } else if (kind === "keep_accounts" && i < cmds.length) {
                keepAccounts(cmds[i++]);
            } else if (kind === "cursor" && i < cmds.length) {
                showCursor(cmds[i++]);
            }
        }
    }

    const accounts = keptAccounts();
    if (accounts !== null && !client.restore_accounts(accounts)) setAccountsAside(accounts);
    const kept = keptSeat();
    if (kept !== null && !client.restore_seat(kept)) keepSeat(null);
    if (socket) {
        attachSocket(socket);
    }

    // Plays a recording that the player has chosen or dropped. The menu tells why one cannot be. While
    // one is read, others are ignored.
    let readsRecording = false;
    async function openRecording(file) {
        if (!file || readsRecording || !client.admits_recording(file.size)) return;
        readsRecording = true;
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            if (!closed) client.play_recording(stamp(lastMs), bytes);
        } catch (err) {
            if (!closed) client.on_recording_error(String(err));
        } finally {
            readsRecording = false;
        }
    }

    recordingInput?.addEventListener("change", () => {
        const [file] = recordingInput.files;
        // The same file can be chosen again.
        recordingInput.value = "";
        openRecording(file);
    }, { signal });
    // Whatever is too large for a picture is not read whole. The menu tells why it is none.
    const MAX_PICTURE_BYTES = 4 << 20;
    async function takeAvatar(file) {
        if (!file) return;
        try {
            const bytes = new Uint8Array(await file.slice(0, MAX_PICTURE_BYTES + 1).arrayBuffer());
            if (!closed) client.on_avatar_chosen(bytes);
        } catch (err) {
            console.warn("the picture cannot be read:", err);
        }
    }
    avatarInput?.addEventListener("change", () => {
        const [file] = avatarInput.files;
        avatarInput.value = "";
        takeAvatar(file);
    }, { signal });

    // A browser leaves the page for a file that is dropped on it, unless the page takes it.
    window.addEventListener("dragover", event => {
        if (!event.dataTransfer?.types.includes("Files")) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = "copy";
    }, { signal });
    window.addEventListener("drop", event => {
        if (!event.dataTransfer?.types.includes("Files")) return;
        event.preventDefault();
        const [file] = event.dataTransfer.files;
        if (file?.type === "image/png" && client.wants_avatar()) takeAvatar(file);
        else openRecording(file);
    }, { signal });

    let pointerOutsideCanvas = false;
    function clearEdgePan(ms) {
        pointerOutsideCanvas = false;
        client.pointer_event(stamp(ms), 4, 0, 0, false);
    }

    canvas.addEventListener("pointermove", event => {
        pointerOutsideCanvas = false;
        const [x, y] = canvasPixel(canvas, event);
        client.pointer_event(stamp(event.timeStamp), 0, x, y, event.shiftKey);
        processHostCommands(event.timeStamp);
    }, { signal });

    canvas.addEventListener("pointerdown", event => {
        pointerOutsideCanvas = false;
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
        if (event.pointerType === "touch" || document.hidden || !document.hasFocus()) {
            clearEdgePan(event.timeStamp);
            return;
        }
        const edge = edgeExitPixel(canvas, event);
        if (edge && edge.outside) {
            pointerOutsideCanvas = true;
            client.pointer_event(stamp(event.timeStamp), 0, edge.pixel[0], edge.pixel[1], event.shiftKey);
            processHostCommands(event.timeStamp);
        } else {
            clearEdgePan(event.timeStamp);
        }
    }, { signal });

    window.addEventListener("pointermove", event => {
        if (!pointerOutsideCanvas) return;
        if (document.hidden || !document.hasFocus()) {
            clearEdgePan(event.timeStamp);
            return;
        }
        const edge = edgeExitPixel(canvas, event);
        if (!edge) {
            clearEdgePan(event.timeStamp);
            return;
        }
        if (!edge.outside) {
            pointerOutsideCanvas = false;
        }
        client.pointer_event(stamp(event.timeStamp), 0, edge.pixel[0], edge.pixel[1], event.shiftKey);
        processHostCommands(event.timeStamp);
    }, { signal });

    window.addEventListener("blur", event => {
        pointerOutsideCanvas = false;
        client.pointer_event(stamp(event.timeStamp), 5, 0, 0, false);
    }, { signal });

    document.addEventListener("visibilitychange", event => {
        if (document.hidden) clearEdgePan(event.timeStamp);
        else {
            redialIfDue(event.timeStamp);
            processHostCommands(event.timeStamp);
            flush();
        }
    }, { signal });

    // Drain coordinator WebSocket messages immediately even while the tab is hidden and
    // CSS animation frames are paused, preventing inbox overflow during long searches.
    window.addEventListener("gemdota:coordinator", event => {
        if (closed) return;
        processHostCommands(event.timeStamp);
        flush();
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

    function close() {
        if (closed) return;
        closed = true;
        audio?.close();
        activePackLoader?.close?.();
        detachSocket(true);
        farewells.close();
        controller.abort();
    }

    window.addEventListener("pagehide", event => {
        farewells.close();
        if (!event.persisted) close();
    }, { signal });
    window.addEventListener("pageshow", event => {
        if (event.persisted && !closed) {
            audio?.enable();
        }
    }, { signal });

    return {
        stamp,
        setPackLoader(loader) {
            activePackLoader = loader;
        },
        present(timeStampMs) {
            followDensity();
            redialIfDue(timeStampMs);
            farewells.step(timeStampMs);
            processHostCommands(timeStampMs);
            flush();
            // Advance WebClient host clock first so pack_work_dirty() observes expired backoff
            // retries; run pumpNeeded in finally so a throwing present() never stalls loads.
            try {
                return client.present(stamp(timeStampMs));
            } finally {
                if (activePackLoader) activePackLoader.pumpNeeded(false);
            }
        },
        flush,
        close,
    };
}
