// Browser host glue over WebClient. Timestamps come strictly from DOM events
// and the embedding page's display callback (microseconds from timeOrigin).
const KEY_MAP = {
    ArrowLeft: "LEFT",
    ArrowRight: "RIGHT",
    ArrowUp: "UP",
    ArrowDown: "DOWN",
    Home: "HOME",
    Space: "SPACE",
    Escape: "ESCAPE",
    Tab: "TAB",
    Enter: "ENTER",
    BracketLeft: "[",
    BracketRight: "]",
    Minus: "MINUS",
    Equal: "EQUALS",
    Backslash: "\\",
};

function dotaKey(code) {
    if (KEY_MAP[code]) return KEY_MAP[code];
    if (code.startsWith("Key") && code.length === 4) return code.slice(3);
    if (code.startsWith("Digit") && code.length === 6) return code.slice(5);
    if (/^F(?:[1-9]|1[0-2])$/.test(code)) return code;
    return null;
}

export function toMicros(ms) {
    return BigInt(Math.max(0, Math.round(ms * 1000)));
}

async function fetchRange(url, offset, len) {
    const start = BigInt(offset);
    const end = start + BigInt(len) - 1n;
    const response = await fetch(url, {
        headers: { Range: `bytes=${start}-${end}` },
        cache: "no-store",
    });
    const contentRange = response.headers.get("Content-Range") ?? "";
    const bytes = new Uint8Array(await response.arrayBuffer());
    return { status: response.status, contentRange, bytes };
}

export async function loadWebPack(client, baseUrl, onProgress = null, concurrency = 4) {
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
    const flat = client.mount_pack_index(index.status, index.contentRange, index.bytes);
    const shardCount = Math.floor(flat.length / 3);
    let next = 0;
    let loaded = 0;
    let failed = 0;

    async function worker() {
        while (next < shardCount) {
            const idx = next++;
            const ordinal = Number(flat[idx * 3]);
            const offset = flat[idx * 3 + 1];
            const len = flat[idx * 3 + 2];
            try {
                const shard = await fetchRange(binUrl, offset, len);
                if (shard.status === 206) {
                    client.push_pack_shard(ordinal, shard.status, shard.contentRange, shard.bytes);
                    loaded++;
                } else {
                    client.pack_shard_failed(ordinal, shard.status === 416);
                    failed++;
                }
            } catch {
                client.pack_shard_failed(ordinal, false);
                failed++;
            }
            if (onProgress) onProgress({ loaded, failed, total: shardCount });
        }
    }

    const lanes = Math.max(1, Math.min(concurrency, shardCount));
    await Promise.all(Array.from({ length: lanes }, () => worker()));
    return { shards: shardCount, loaded, failed, totalBytes: Number(totalBytes) };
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

export function bindWebClient({ client, canvas, socket = null }) {
    const controller = new AbortController();
    const { signal } = controller;
    let lastMs = 0;
    const stamp = ms => {
        if (ms > lastMs) lastMs = ms;
        return toMicros(lastMs);
    };

    function flush() {
        if (!socket || socket.readyState !== WebSocket.OPEN) return;
        for (let frame = client.outgoing(); frame; frame = client.outgoing()) {
            socket.send(frame);
        }
    }

    if (socket) {
        socket.binaryType = "arraybuffer";
        socket.addEventListener("open", () => flush(), { signal });
        socket.addEventListener("message", event => {
            if (event.data instanceof ArrayBuffer) {
                client.incoming(stamp(event.timeStamp), new Uint8Array(event.data));
                flush();
            }
        }, { signal });
    }

    canvas.addEventListener("pointermove", event => {
        const [x, y] = canvasPixel(canvas, event);
        client.pointer_event(stamp(event.timeStamp), 0, x, y, event.shiftKey);
    }, { signal });

    canvas.addEventListener("pointerdown", event => {
        const [x, y] = canvasPixel(canvas, event);
        const kind = event.button === 2 ? 3 : event.button === 0 ? 1 : -1;
        if (kind >= 0) {
            client.pointer_event(stamp(event.timeStamp), kind, x, y, event.shiftKey);
            flush();
        }
    }, { signal });

    canvas.addEventListener("pointerup", event => {
        if (event.button !== 0) return;
        const [x, y] = canvasPixel(canvas, event);
        client.pointer_event(stamp(event.timeStamp), 2, x, y, event.shiftKey);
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
        const key = dotaKey(event.code);
        if (!key) return;
        client.key_event(stamp(event.timeStamp), key, event.altKey, event.ctrlKey, event.shiftKey, down);
        flush();
    };
    window.addEventListener("keydown", handleKey(true), { signal });
    window.addEventListener("keyup", handleKey(false), { signal });

    return {
        stamp,
        present(timeStampMs) {
            flush();
            return client.present(stamp(timeStampMs));
        },
        flush,
        close() {
            controller.abort();
        },
    };
}
