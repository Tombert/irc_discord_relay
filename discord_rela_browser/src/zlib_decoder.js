'use strict';

const pako = require('pako');

// Discord's gateway with compress=zlib-stream sends one zlib stream that
// spans every frame on the connection. Each logical message ends with the
// magic suffix bytes 0x00 0x00 0xff 0xff (zlib's Z_SYNC_FLUSH marker).
// We feed every WebSocket frame into one persistent inflater and emit a
// complete decompressed message whenever we see that suffix on the input.

const SUFFIX = [0x00, 0x00, 0xff, 0xff];

class ZlibDecoder {
  constructor() {
    this.inflater = new pako.Inflate({ chunkSize: 1024 * 64, to: 'string' });
    this.outputBuffer = '';
    this.inflater.onData = (chunk) => {
      this.outputBuffer += chunk;
    };
    this.inflater.onEnd = () => { /* never called for our streaming use */ };
  }

  // Push one frame. Returns the decompressed message string when a complete
  // logical message has finished, otherwise null.
  push(frameBuf) {
    const len = frameBuf.length;
    const isEnd =
      len >= 4 &&
      frameBuf[len - 4] === SUFFIX[0] &&
      frameBuf[len - 3] === SUFFIX[1] &&
      frameBuf[len - 2] === SUFFIX[2] &&
      frameBuf[len - 1] === SUFFIX[3];

    // pako wants a Uint8Array; Node Buffer is one already, but be defensive.
    const view = frameBuf instanceof Uint8Array
      ? frameBuf
      : new Uint8Array(frameBuf);
    this.inflater.push(view);

    if (this.inflater.err) {
      const code = this.inflater.err;
      const msg = this.inflater.msg || 'unknown';
      throw new Error(`zlib inflate error ${code}: ${msg}`);
    }

    if (isEnd) {
      const out = this.outputBuffer;
      this.outputBuffer = '';
      return out;
    }
    return null;
  }
}

module.exports = ZlibDecoder;
