// Browser host glue over WebClient. Timestamps come strictly from DOM events
// and the embedding page's display callback (microseconds from timeOrigin).
const KEY_MAP = {
    ArrowLeft: "LEFT",
    ArrowRight: "RIGHT",
    ArrowUp: "UP",
    ArrowDown: "DOWN",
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

function toMicros(ms) {
    return BigInt(Math.max(0, Math.round(ms * 1000)));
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
                client.incoming(toMicros(event.timeStamp), new Uint8Array(event.data));
                flush();
            }
        }, { signal });
    }

    canvas.addEventListener("pointermove", event => {
        const [x, y] = canvasPixel(canvas, event);
        client.pointer_event(toMicros(event.timeStamp), 0, x, y, event.shiftKey);
    }, { signal });

    canvas.addEventListener("pointerdown", event => {
        const [x, y] = canvasPixel(canvas, event);
        const kind = event.button === 2 ? 3 : event.button === 0 ? 1 : -1;
        if (kind >= 0) {
            client.pointer_event(toMicros(event.timeStamp), kind, x, y, event.shiftKey);
            flush();
        }
    }, { signal });

    canvas.addEventListener("pointerup", event => {
        if (event.button !== 0) return;
        const [x, y] = canvasPixel(canvas, event);
        client.pointer_event(toMicros(event.timeStamp), 2, x, y, event.shiftKey);
        flush();
    }, { signal });

    canvas.addEventListener("pointerleave", event => {
        client.pointer_event(toMicros(event.timeStamp), 4, 0, 0, false);
    }, { signal });

    canvas.addEventListener("contextmenu", event => event.preventDefault(), { signal });

    canvas.addEventListener("wheel", event => {
        event.preventDefault();
        const steps = event.deltaY < 0 ? 1 : event.deltaY > 0 ? -1 : 0;
        if (steps !== 0) client.wheel_event(toMicros(event.timeStamp), steps);
    }, { signal, passive: false });

    const handleKey = down => event => {
        const key = dotaKey(event.code);
        if (!key) return;
        client.key_event(toMicros(event.timeStamp), key, event.altKey, event.ctrlKey, event.shiftKey, down);
        flush();
    };
    window.addEventListener("keydown", handleKey(true), { signal });
    window.addEventListener("keyup", handleKey(false), { signal });

    return {
        present(timeStampMs) {
            flush();
            return client.present(toMicros(timeStampMs));
        },
        flush,
        close() {
            controller.abort();
        },
    };
}
