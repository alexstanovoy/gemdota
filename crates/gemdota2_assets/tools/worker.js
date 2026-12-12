// Measurement host only. All pack validation and decoding runs in the wasm reader.
importScripts("web_load.js");
async function read(tier, part) {
    const start = performance.now();
    const name = tier + "-" + part;
    const pin = new Uint8Array(await (await fetch(name + ".pin")).arrayBuffer());
    const loader = new wasm_bindgen.Loader(pin, tier, part === "boot");
    let transferred = 0;
    let decodeMs = 0;
    async function load(ordinal) {
        const response = await fetch(name + ".gd2", { headers: { Range: loader.header(ordinal) } });
        const range = response.headers.get("Content-Range") || "";
        const length = Number(response.headers.get("Content-Length"));
        if (!Number.isSafeInteger(length) || length <= 0 || length > (64 << 20)) throw Error("bad length");
        loader.check(ordinal, response.status, range, length);
        const body = new Uint8Array(await response.arrayBuffer());
        const before = performance.now();
        loader.receive(ordinal, response.status, range, body);
        decodeMs += performance.now() - before;
        transferred += body.length;
    }
    try {
        await load(0);
        const shards = loader.shards();
        // Bounded fetches. Main-thread code receives only ready events.
        for (let i = 1; i <= shards; i += 2) {
            await Promise.all([load(i), i < shards ? load(i+1) : undefined]);
        }
        const ready = loader.ready();
        return { ms: performance.now()-start, decodeMs, bytes: transferred, ranges: shards+1,
            pin: pin.length, ready, missing: loader.missing(), resident: Number(loader.resident()) };
    } finally { loader.free(); }
}

onmessage = async event => {
    try {
        const tier = event.data;
        const start = performance.now();
        await wasm_bindgen({module_or_path:"web_load_bg.wasm"});
        const initMs = performance.now()-start;
        const boot = await read(tier,"boot");
        const match = await read(tier,"match");
        postMessage({tier,initMs,boot,match});
    } catch(error) { postMessage({error:String(error)}); }
};
