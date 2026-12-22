// Page adapter. No audio action blocks app startup. The first real user
// gesture creates/resumes the context, with later gestures available for retry.

// The rate of the mixer. The browser converts it for the hardware.
const RATE = 48000;
// As many as the ring of the mixer holds.
const FRAMES = 8192;

// `connect` attaches the mixer and returns its output. `reach(frames)` tells it what has been
// played since and has it mix enough to go on, `render(samples)` copies what is to follow, and
// `close()` lets it go.
export function audioDevice(connect, status = () => {}) {
    let context, node, loading, source = null, generation = 0, closed = false;
    // Frames of the context: when the source was attached, and as of the frame being drawn.
    let origin = 0, reached = 0;
    const spare = [];
    const events = new AbortController();
    const listen = (target, name, callback) =>
        target.addEventListener(name, callback, {signal: events.signal, capture: true});
    const now = () => Math.round(context.currentTime * RATE);

    function flush() {
        ++generation;
        source?.close();
        source = null;
        node?.port.postMessage({type: "flush", generation});
    }
    function bind() {
        if (closed || source || !node || context.state !== "running" || document.hidden) return;
        ++generation;
        source = connect();
        origin = reached = now();
    }
    // A failure of the sound never costs the page the frame it belongs to.
    function begin() {
        if (!source) return;
        try {
            reached = now();
            source.reach(reached - origin);
            send();
        } catch (error) { failed(error); }
    }
    function send() {
        if (!source) return;
        const samples = spare.pop() ?? new Float32Array(FRAMES * 2);
        const frames = source.render(samples);
        if (frames === 0) { spare.push(samples); return; }
        node.port.postMessage({generation, frame: reached, frames, samples}, [samples.buffer]);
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
        if (closed || source) return;
        try {
            if (!context || context.state === "closed") {
                context = new AudioContext({latencyHint: "interactive", sampleRate: RATE});
                if (!context.audioWorklet) throw new Error("AudioWorklet requires a secure context");
                listen(context, "statechange", () => {
                    if (context.state !== "running") flush();
                    else void enable();
                });
            }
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
        // A frame begins. However long it takes, what is playing goes on.
        begin,
        // The frame has been drawn, and what it brought is mixed.
        send,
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
