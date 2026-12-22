// Plays the newest sound the page has sent. Every message holds all that is to be played from its
// frame of the context on, so a page that is late is heard only once the last one has run out.
const FADE = 240;
const SILENCE = {frame: 0, frames: 0, samples: new Float32Array(0)};

class StereoOutput extends AudioWorkletProcessor {
    constructor() {
        super();
        this.generation = 0;
        this.clear();
        this.port.onmessage = ({data}) => this.receive(data);
    }

    clear() {
        this.started = false;
        // What came in place of the sound before is faded in, for it may not go on where that was.
        this.sound = this.before = SILENCE;
        this.first = this.starved = this.quantum = this.faded = 0;
        this.least = Infinity;
    }

    receive(message) {
        if (message.type === "metrics") {
            const queued = this.left(currentFrame);
            this.port.postMessage({
                type: "metrics", generation: this.generation,
                played: this.started ? currentFrame - this.first : 0,
                starved: this.starved, queued, quantum: this.quantum,
                // How little was left to play at the worst moment since this was last asked.
                least: Math.min(this.least, queued),
                contextFrame: currentFrame, sampleRate
            });
            this.least = Infinity;
            return;
        }
        if (message.generation < this.generation) return;
        if (message.generation > this.generation) {
            this.generation = message.generation;
            this.clear();
        }
        if (message.type === "flush") return;
        const {samples} = this.before;
        // Its memory goes back, for nothing may be collected on this thread.
        if (samples.length > 0) this.port.postMessage({type: "spare", samples}, [samples.buffer]);
        this.before = this.sound;
        this.sound = message;
        this.faded = 0;
        if (this.started) return;
        this.started = true;
        this.first = currentFrame;
        this.port.postMessage({type: "started", generation: this.generation});
    }

    left(frame) {
        return Math.max(0, this.sound.frame + this.sound.frames - frame);
    }

    process(_inputs, outputs) {
        const [left, right] = outputs[0];
        this.quantum = left.length;
        if (!this.started) return true;
        const {sound, before} = this;
        for (let i = 0; i < left.length; ++i) {
            const at = currentFrame + i - sound.frame;
            if (at < sound.frames) {
                left[i] = sound.samples[at * 2];
                right[i] = sound.samples[at * 2 + 1];
            } else {
                this.starved += 1;
            }
            if (this.faded === FADE) continue;
            const old = currentFrame + i - before.frame;
            const known = old < before.frames;
            const gain = this.faded++ / FADE;
            left[i] = left[i] * gain + (known ? before.samples[old * 2] : 0) * (1 - gain);
            right[i] = right[i] * gain + (known ? before.samples[old * 2 + 1] : 0) * (1 - gain);
        }
        this.least = Math.min(this.least, this.left(currentFrame + left.length));
        return true;
    }
}
registerProcessor("gemdota2-stereo", StereoOutput);
