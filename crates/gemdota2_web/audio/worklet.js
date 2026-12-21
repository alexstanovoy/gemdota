// Eight reusable transfers go directly between the producer and this node (start playback
// once 2 blocks are queued, ~23 ms at 44.1 kHz, with ~93 ms headroom against main-thread stalls).
// An expired buffer is recycled. It must never play late after an underrun.
const BLOCK = 512;
const SLOTS = 8;

class StereoOutput extends AudioWorkletProcessor {
    constructor() {
        super();
        this.generation = 0;
        this.source = null;
        this.blocks = new Array(SLOTS).fill(null);
        this.clear();
        this.port.onmessage = ({data}) => {
            if (data.type === "metrics") {
                this.port.postMessage({
                    type: "metrics", generation: this.generation, played: this.played,
                    starved: this.starved, queued: this.queued, quantum: this.quantum,
                    contextFrame: currentFrame, sampleRate
                });
                return;
            }
            if (data.generation <= this.generation) return;
            this.source?.close();
            this.source = null;
            this.generation = data.generation;
            this.clear();
            if (data.type !== "bind") return;
            this.source = data.port;
            this.source.onmessage = ({data}) => this.receive(data);
            for (let i = 0; i < SLOTS; ++i) {
                this.request({generation: this.generation, samples: new Float32Array(BLOCK * 2)});
            }
        };
    }

    clear() {
        this.blocks.fill(null);
        this.started = false;
        this.played = this.requested = this.starved = this.queued = this.quantum = 0;
    }

    request(message) {
        message.frame = this.requested;
        this.requested += BLOCK;
        this.source.postMessage(message, [message.samples.buffer]);
    }

    receive(message) {
        if (message.generation !== this.generation || !this.source) return;
        if (message.error) {
            this.clear();
            this.source.close();
            this.source = null;
            this.port.postMessage({type: "failure", generation: this.generation, error: message.error});
            return;
        }
        if (message.samples?.length !== BLOCK * 2) return;
        if (message.frame + BLOCK <= this.played) {
            this.request(message);
            return;
        }
        this.blocks[(message.frame / BLOCK) % SLOTS] = message;
        this.queued += BLOCK - Math.max(0, this.played - message.frame);
        if (!this.started && this.queued >= BLOCK * 2) {
            this.started = true;
            this.port.postMessage({type: "started", generation: this.generation});
        }
    }

    process(_inputs, outputs) {
        const left = outputs[0][0], right = outputs[0][1];
        this.quantum = left.length;
        if (!this.started) {
            left.fill(0);
            right.fill(0);
            return true;
        }
        let offset = 0;
        while (offset < left.length) {
            const head = this.played % BLOCK;
            const index = Math.floor(this.played / BLOCK) % SLOTS;
            const block = this.blocks[index];
            const count = Math.min(BLOCK - head, left.length - offset);
            if (block && block.frame + head === this.played) {
                for (let i = 0; i < count; ++i) {
                    left[offset + i] = block.samples[(head + i) * 2];
                    right[offset + i] = block.samples[(head + i) * 2 + 1];
                }
                this.queued -= count;
                if (head + count === BLOCK) {
                    this.blocks[index] = null;
                    this.request(block);
                }
            } else {
                left.fill(0, offset, offset + count);
                right.fill(0, offset, offset + count);
                this.starved += count;
            }
            offset += count;
            this.played += count;
        }
        return true;
    }
}
registerProcessor("gemdota2-stereo", StereoOutput);
