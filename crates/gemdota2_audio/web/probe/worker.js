import {serveAudio} from "./device.js";
import init, {start_probe, decode_line} from "./browser_probe.js";

try {
    await init();
    const read = async name => {
        const response = await fetch("./media/" + name);
        if (!response.ok) throw new Error("Missing test input " + name);
        return new Uint8Array(await response.arrayBuffer());
    };
    const lines = await read("lines");
    const view = new DataView(lines.buffer);
    let samples = 0, clips = 0;
    const before = performance.now();
    for (let pos = 0; pos < lines.length; ++clips) {
        const count = view.getUint32(pos, true);
        pos += 4;
        samples += decode_line(lines.subarray(pos, pos + count));
        pos += count;
    }
    self.postMessage({decode:{clips,samples,ms:performance.now()-before}});
    const files = [];
    for (const path of ["tracks","events","music","mix","graph"]) files.push(await read(path));
    let retry = true;
    serveAudio((rate,generation) => {
        if (retry) { retry = false; throw new Error("exercise retry"); }
        const at = performance.now();
        const source = start_probe(rate,...files);
        const openMs = performance.now()-at;
        let frames=0, ms=0, peak=0, calls=0, maxMs=0;
        return {
            render(samples) {
                const begin=performance.now();
                source.render(samples);
                const elapsed=performance.now()-begin;
                ms+=elapsed;
                maxMs=Math.max(maxMs,elapsed);
                for (const value of samples) peak=Math.max(peak,Math.abs(value));
                frames+=samples.length/2;
                if (++calls===96) {
                    self.postMessage({mix:{rate,generation,calls,frames,ms,maxMs,openMs,peak,
                        skipped:source.skipped(),pcm:source.pcm(),encoded:source.encoded()}});
                }
            },
            close() {source.free();}
        };
    });
    self.postMessage({ready:true});
} catch (error) { self.postMessage({error:String(error)}); }
