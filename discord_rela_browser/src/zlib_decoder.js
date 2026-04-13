'use strict';

const zlib = require('zlib');

// Discord's gateway with compress=zlib-stream sends one continuous zlib
// stream that spans every frame on the connection. Each logical message
// ends with the magic bytes 0x00 0x00 0xff 0xff (a Z_SYNC_FLUSH marker).
// We feed every WebSocket frame into one persistent inflater. When we see
// the suffix, we flush the inflater and emit the complete decompressed
// message via the callback.

class ZlibDecoder {
  constructor(onMessage) {
    this.onMessage = onMessage;
    this.chunks = [];
    this.inflater = zlib.createInflate();

    this.inflater.on('data', (chunk) => {
      this.chunks.push(chunk);
    });

    this.inflater.on('error', (err) => {
      console.error('[zlib] inflate error:', err.message);
    });
  }

  feed(frameBuf) {
    const buf = Buffer.isBuffer(frameBuf) ? frameBuf : Buffer.from(frameBuf);
    const len = buf.length;
    if (len === 0) return;

    const isEnd =
      len >= 4 &&
      buf[len - 4] === 0x00 &&
      buf[len - 3] === 0x00 &&
      buf[len - 2] === 0xff &&
      buf[len - 1] === 0xff;

    this.inflater.write(buf, () => {
      if (isEnd) {
        this.inflater.flush(zlib.constants.Z_SYNC_FLUSH, () => {
          if (this.chunks.length > 0) {
            const text = Buffer.concat(this.chunks).toString('utf-8');
            this.chunks = [];
            try {
              this.onMessage(text);
            } catch (e) {
              console.error('[zlib] onMessage handler error:', e);
            }
          }
        });
      }
    });
  }
}

module.exports = ZlibDecoder;
