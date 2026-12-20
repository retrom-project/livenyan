// Retrom LiveNyan AudioWorkletProcessor (GPL-3.0-or-later).
// Pulls interleaved stereo Float32 chunks from the engine worker on demand.
const CHUNK = 2048;
const LOW = 4096;

class LivenyanOutput extends AudioWorkletProcessor {
  constructor() {
    super();
    this.chunks = [];
    this.offset = 0;
    this.queued = 0;
    this.feed = null;
    this.waiting = false;
    this.port.onmessage = (event) => {
      this.feed = event.data.port;
      this.feed.onmessage = (message) => {
        const chunk = message.data;
        if (chunk && chunk.length >= 2) {
          this.chunks.push(chunk);
          this.queued += chunk.length / 2;
        }
        this.waiting = false;
      };
    };
  }

  process(_inputs, outputs) {
    const [left, right] = outputs[0];
    for (let i = 0; i < left.length; i += 1) {
      const chunk = this.chunks[0];
      if (!chunk) {
        left[i] = 0;
        if (right) right[i] = 0;
        continue;
      }
      left[i] = chunk[this.offset * 2];
      if (right) right[i] = chunk[this.offset * 2 + 1];
      this.offset += 1;
      this.queued -= 1;
      if (this.offset * 2 >= chunk.length) {
        this.chunks.shift();
        this.offset = 0;
      }
    }
    if (this.feed && !this.waiting && this.queued < LOW) {
      this.waiting = true;
      this.feed.postMessage(CHUNK);
    }
    return true;
  }
}

registerProcessor("livenyan-output", LivenyanOutput);
