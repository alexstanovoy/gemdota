// Browser host glue over WebClient. Timestamps come strictly from DOM events
// and the embedding page's display callback (microseconds from timeOrigin).
// Physical W3C KeyboardEvent.code strings pass directly to Presenter without translation.

export function toMicros(ms) {
    return BigInt(Math.max(0, Math.round(ms * 1000)));
}

const FETCH_TIMEOUT_MS = 30_000;

async function fetchRange(url, offset, len) {
    const start = BigInt(offset);
    const end = start + BigInt(len) - 1n;
    const init = {
        headers: { Range: `bytes=${start}-${end}` },
        cache: "no-store",
    };
    if (typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function") {
        init.signal = AbortSignal.timeout(FETCH_TIMEOUT_MS);
    }
    const response = await fetch(url, init);
    const contentRange = response.headers.get("Content-Range") ?? "";
    const bytes = new Uint8Array(await response.arrayBuffer());
    return { status: response.status, contentRange, bytes };
}

function normalizeWsUrl(address) {
    const trimmed = String(address ?? "").trim();
    if (/^wss?:\/\//i.test(trimmed)) return trimmed;
    const scheme = globalThis.location?.protocol === "https:" ? "wss://" : "ws://";
    return `${scheme}${trimmed}`;
}

export async function loadWebPack(client, baseUrl, onProgress = null, concurrency = 6) {
    const root = baseUrl.replace(/\/+$/, "");
    const [descResp, manifestResp] = await Promise.all([
        fetch(`${root}/pack.desc`, { cache: "no-store" }),
        fetch(`${root}/pack.manifest`, { cache: "no-store" }),
    ]);
    if (!descResp.ok) throw new Error(`pack.desc HTTP ${descResp.status}`);
    if (!manifestResp.ok) throw new Error(`pack.manifest HTTP ${manifestResp.status}`);
    const [descBytes, manifestBytes] = await Promise.all([
        descResp.arrayBuffer().then(buf => new Uint8Array(buf)),
        manifestResp.arrayBuffer().then(buf => new Uint8Array(buf)),
    ]);

    const [indexOffset, indexLen, totalBytes] = client.begin_pack(descBytes, manifestBytes);
    const binUrl = `${root}/pack.bin`;
    const index = await fetchRange(binUrl, indexOffset, indexLen);
    const allFlat = client.mount_pack_index(index.status, index.contentRange, index.bytes);
    const shardCount = Math.floor(allFlat.length / 3);
    let loaded = 0;
    let failed = 0;
    let scheduledTotal = 0;
    let reportedCount = 0;
    let activePump = null;
    const queue = [];

    function refillQueue() {
        const desired = client.desired_pack_shards();
        for (let i = 0; i + 2 < desired.length; i += 3) {
            queue.push({
                ordinal: Number(desired[i]),
                offset: desired[i + 1],
                len: desired[i + 2],
            });
            scheduledTotal++;
        }
    }

    function maybeReportProgress(force = false) {
        if (!onProgress) return;
        const done = loaded + failed;
        if (force || done - reportedCount >= 4) {
            reportedCount = done;
            onProgress({ loaded, failed, total: scheduledTotal });
        }
    }

    async function runPullPump() {
        for (let pass = 0; pass < 32; pass++) {
            refillQueue();
            if (queue.length === 0) break;
            async function lane() {
                for (;;) {
                    if (queue.length === 0) refillQueue();
                    const item = queue.shift();
                    if (!item) break;
                    try {
                        const shard = await fetchRange(binUrl, item.offset, item.len);
                        if (shard.status === 206) {
                            try {
                                client.push_pack_shard(
                                    item.ordinal,
                                    shard.status,
                                    shard.contentRange,
                                    shard.bytes,
                                );
                                loaded++;
                            } catch (decodeErr) {
                                // `push_pack_shard` already marked the shard rejected=true.
                                console.warn(`shard ${item.ordinal} rejected:`, decodeErr);
                                failed++;
                            }
                        } else {
                            const rejected = shard.status === 416 || shard.status === 404;
                            client.pack_shard_failed(item.ordinal, rejected);
                            failed++;
                        }
                    } catch {
                        client.pack_shard_failed(item.ordinal, false);
                        failed++;
                    }
                    maybeReportProgress(false);
                }
            }
            const lanes = Math.max(1, Math.min(concurrency, queue.length));
            await Promise.all(Array.from({ length: lanes }, () => lane()));
            client.hydrate_pack(0n);
            maybeReportProgress(true);
        }
        return { shards: shardCount, loaded, failed, totalBytes: Number(totalBytes) };
    }

    function pumpNeeded() {
        if (activePump) return activePump;
        refillQueue();
        if (queue.length === 0) return null;
        activePump = runPullPump().finally(() => {
            activePump = null;
        });
        return activePump;
    }

    const summary = await runPullPump();
    return { ...summary, pumpNeeded };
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
            detachSocket(true);
            controller.abort();
        },
    };
}
