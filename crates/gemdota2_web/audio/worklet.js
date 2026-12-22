// Plays the newest sound the page has sent. Every message holds all that is to be played from its
// frame of the context on, so a page that is late is heard only once the last one has run out.
const FADE = 240;
const SILENCE = {frame: 0, frames: 0, samples: new Float32Array(0)};

class StereoOutput extends AudioWorkletProcessor {
    constructor() {
        super();
        this.generation = 0;
        // What would have gone on from where a new sound came in its place. It fades out under that,
        // for the new one may not go on where it was.
        this.trail = new Float32Array(FADE * 2);
        this.clear();
        this.port.onmessage = ({data}) => this.receive(data);
    }

    clear() {
        this.started = false;
        this.sound = SILENCE;
        this.next = null;
        this.turned = -FADE;
        this.first = this.starved = this.quantum = 0;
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
        if (this.next) this.release(this.next);
        this.next = message;
    }

    // Its memory goes back, for nothing may be collected on this thread.
    release({samples}) {
        if (samples.length > 0) this.port.postMessage({type: "spare", samples}, [samples.buffer]);
    }

    left(frame) {
        const {frame: from, frames} = this.next ?? this.sound;
        return Math.max(0, from + frames - frame);
    }

    holds(frame) {
        return frame >= this.sound.frame && frame < this.sound.frame + this.sound.frames;
    }

    // One side of a frame as it is heard.
    hear(frame, side) {
        const {sound, trail} = this;
        const value = this.holds(frame) ? sound.samples[(frame - sound.frame) * 2 + side] : 0;
        const faded = frame - this.turned;
        if (faded >= FADE) return value;
        const gain = faded / FADE;
        return value * gain + trail[faded * 2 + side] * (1 - gain);
    }

    // Turn to the sound that came last, from whatever is heard now. That may be a turn itself.
    turn() {
        const {trail} = this;
        for (let i = 0; i < trail.length; ++i) trail[i] = this.hear(currentFrame + (i >> 1), i & 1);
        this.turned = currentFrame;
        this.release(this.sound);
        this.sound = this.next;
        this.next = null;
        if (this.started) return;
        this.started = true;
        this.first = currentFrame;
        this.port.postMessage({type: "started", generation: this.generation});
    }

    process(_inputs, outputs) {
        const [left, right] = outputs[0];
        this.quantum = left.length;
        if (this.next) this.turn();
        if (!this.started) return true;
        for (let i = 0; i < left.length; ++i) {
            const frame = currentFrame + i;
            left[i] = this.hear(frame, 0);
            right[i] = this.hear(frame, 1);
            if (!this.holds(frame)) this.starved += 1;
        }
        this.least = Math.min(this.least, this.left(currentFrame + left.length));
        return true;
    }
}
registerProcessor("gemdota2-stereo", StereoOutput);
