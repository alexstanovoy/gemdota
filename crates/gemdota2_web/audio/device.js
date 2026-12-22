// Page adapter. No audio action blocks app startup. The first real user
// gesture creates/resumes the context, with later gestures available for retry.

// The rate of the mixer. The browser converts it for the hardware.
const RATE = 48000;

// `connect(outlet)` attaches the mixer. Right before it goes on, the mixer asks `outlet.played()`
// how many frames have been played, and right after that it hands `outlet.play(at, stereo)` all that
// is to follow from the frame `at` on.
export function audioDevice(connect, status = () => {}) {
    let context, node, loading, connected = false, generation = 0, closed = false;
    const spare = [];
    const events = new AbortController();
    const listen = (target, name, callback) =>
        target.addEventListener(name, callback, {signal: events.signal, capture: true});
    const now = () => Math.round(context.currentTime * RATE);

    function flush() {
        ++generation;
        connected = false;
        node?.port.postMessage({type: "flush", generation});
    }
    function bind() {
        if (closed || connected || !node || context.state !== "running" || document.hidden) return;
        const own = ++generation, origin = now();
        connect({
            // Nothing once this sound was cut, which lets the mixer go.
            played: () => own === generation ? now() - origin : undefined,
            // A failure of the sound never costs the page the frame that is at work. It waits until
            // that is over.
            play(at, stereo) {
                try {
                    send(origin + at, stereo);
                } catch (error) { queueMicrotask(() => failed(error)); }
            },
        });
        connected = true;
    }
    function send(frame, stereo) {
        const samples = spare.pop() ?? new Float32Array(stereo.length);
        samples.set(stereo);
        const frames = stereo.length / 2;
        node.port.postMessage({generation, frame, frames, samples}, [samples.buffer]);
    }
    function failed(error) {
        if (closed) return;
        flush();
        status({type: "failure", error: String(error), generation});
    }
    function receive({data}) {
        if (data.type === "spare") { spare.push(data.samples); return; }
        if (data.generation !== generation) return;
        if (data.type === "metrics") {
            const stamp = context.getOutputTimestamp?.();
            if (stamp) {
                data.outputTime = stamp.contextTime;
                data.performanceTime = stamp.performanceTime;
                data.latencyFrames = Math.max(0, data.contextFrame - Math.round(stamp.contextTime * RATE));
                data.audibleFrame = Math.max(0, data.played - data.latencyFrames);
            }
        }
        status(data);
    }
    async function load() {
        await context.audioWorklet.addModule(new URL("./worklet.js", import.meta.url));
        if (closed) return;
        node = new AudioWorkletNode(context, "gemdota2-stereo", {
            numberOfInputs: 0, numberOfOutputs: 1, outputChannelCount: [2]
        });
        node.port.onmessage = receive;
        node.onprocessorerror = () => {
            node.disconnect();
            node = null;
            failed("AudioWorklet processor stopped");
        };
        node.connect(context.destination);
    }
    async function enable() {
        if (closed || connected) return;
        try {
            if (!context || context.state === "closed") {
                context = new AudioContext({latencyHint: "interactive", sampleRate: RATE});
                listen(context, "statechange", () => {
                    if (context.state !== "running") flush();
                    else void enable();
                });
            }
            // All that follows counts in frames of the mixer.
            if (context.sampleRate !== RATE) {
                throw new Error(`AudioContext runs at ${context.sampleRate} Hz instead of ${RATE} Hz`);
            }
            if (!context.audioWorklet) throw new Error("AudioWorklet requires a secure context");
            if (context.state !== "running") await context.resume();
            if (context.state !== "running" || closed) return;
            if (!node) {
                loading ??= load().finally(() => { loading = null; });
                await loading;
            }
            bind();
        } catch (error) { failed(error); }
    }
    const gesture = event => { if (event.isTrusted) void enable(); };
    for (const name of ["pointerdown", "keydown", "touchend"]) listen(window, name, gesture);
    listen(document, "visibilitychange", () => {
        if (!context) return;
        if (document.hidden) { flush(); void context.suspend().catch(failed); }
        else void enable();
    });
    return {
        enable: () => void enable(),
        metrics: () => node?.port.postMessage({type: "metrics"}),
        async close() {
            if (closed) return;
            closed = true;
            events.abort();
            flush();
            node?.disconnect();
            await context?.close();
        }
    };
}
