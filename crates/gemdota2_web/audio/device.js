// Page adapter. No audio action blocks app startup. The first real user
// gesture creates/resumes the context, with later gestures available for retry.
export function audioDevice(worker, status = () => {}) {
    let context, node, loading, generation = 0, closed = false, bound = false;
    let rate = 0;
    const events = new AbortController();
    const listen = (target, name, callback) =>
        target.addEventListener(name, callback, {signal: events.signal, capture: true});

    function flush() {
        bound = false;
        ++generation;
        node?.port.postMessage({type: "flush", generation});
        worker.postMessage({type: "audio-stop", generation});
    }
    function bind() {
        if (closed || bound || !node || context.state !== "running" || document.hidden) return;
        bound = true;
        const {port1, port2} = new MessageChannel();
        ++generation;
        worker.postMessage({type: "audio-bind", generation, rate, port: port1}, [port1]);
        node.port.postMessage({type: "bind", generation, port: port2}, [port2]);
    }
    function reanchor() { flush(); bind(); }
    function failed(error) {
        if (closed) return;
        flush();
        status({type: "failure", error: String(error), generation});
    }
    let starved = 0;
    function receive({data}) {
        if (data.generation !== generation) return;
        if (data.type === "failure") { failed(data.error); return; }
        if (data.type === "metrics") {
            if (typeof data.starved === "number") starved = data.starved;
            const stamp = context.getOutputTimestamp?.();
            if (stamp) {
                data.outputTime = stamp.contextTime;
                data.performanceTime = stamp.performanceTime;
                data.latencyFrames = Math.max(0, data.contextFrame - Math.round(stamp.contextTime * rate));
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
        if (closed || bound) return;
        try {
            if (!context || context.state === "closed") {
                context = new AudioContext({latencyHint: "interactive"});
                rate = context.sampleRate;
                if (!context.audioWorklet) throw new Error("AudioWorklet requires a secure context");
                listen(context, "statechange", () => {
                    if (context.state !== "running") flush();
                    else bind();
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
    if (navigator.mediaDevices) listen(navigator.mediaDevices, "devicechange", reanchor);
    return {
        enable: () => void enable(),
        reanchor,
        underruns: () => starved,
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

// Run in the dedicated producer worker. Connect returns a synchronous
// render(samples) and optional close(). Prepare the Rust mixer to the
// current audible cut on each new generation, including focus recovery.
export function serveAudio(connect) {
    let generation = 0, current, source;
    const stop = () => {
        current?.close();
        current = null;
        source?.close?.();
        source = null;
    };
    const handle = async ({data}) => {
        if (data.type !== "audio-bind" && data.type !== "audio-stop") return;
        if (data.generation <= generation) return;
        generation = data.generation;
        stop();
        if (data.type === "audio-stop") return;
        const id = generation;
        const port = current = data.port;
        const fail = error => {
            if (id !== generation) return;
            port.postMessage({generation: id, error: String(error)});
            stop();
        };
        try {
            const producer = await connect(data.rate, id);
            if (id !== generation || current !== port) { producer.close?.(); return; }
            source = producer;
            port.onmessage = ({data: block}) => {
                if (id !== generation || block.generation !== id) return;
                try {
                    source.render(block.samples);
                    port.postMessage(block, [block.samples.buffer]);
                } catch (error) { fail(error); }
            };
        } catch (error) { fail(error); }
    };
    self.addEventListener("message", handle);
    return () => { self.removeEventListener("message", handle); stop(); };
}

// Run on the page thread when the Rust mixer lives in the main Wasm instance
// instead of a dedicated Worker. Uses the same generation and MessagePort
// protocol as serveAudio() so audioDevice() and worklet.js stay shared.
export function localAudioTarget(connect) {
    let generation = 0, current = null, source = null;
    const stop = () => {
        current?.close();
        current = null;
        source?.close?.();
        source = null;
    };
    return {
        postMessage(data) {
            if (!data || (data.type !== "audio-bind" && data.type !== "audio-stop")) return;
            if (data.generation <= generation) return;
            generation = data.generation;
            stop();
            if (data.type === "audio-stop") return;
            const id = generation;
            const port = current = data.port;
            const fail = error => {
                if (id !== generation) return;
                port.postMessage({generation: id, error: String(error)});
                stop();
            };
            Promise.resolve()
                .then(() => connect(data.rate, id))
                .then(producer => {
                    if (id !== generation || current !== port) {
                        producer?.close?.();
                        return;
                    }
                    source = producer;
                    port.onmessage = ({data: block}) => {
                        if (id !== generation || block.generation !== id) return;
                        try {
                            source.render(block.samples);
                            port.postMessage(block, [block.samples.buffer]);
                        } catch (error) { fail(error); }
                    };
                })
                .catch(fail);
        },
        close: stop,
    };
}
