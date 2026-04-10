'use strict';

const net = require('net');
const fs = require('fs');

// Newline-delimited JSON over a Unix domain socket. The Rust IRC bridge
// connects as a client; we accept exactly one client at a time but tolerate
// reconnects (e.g. when the bridge restarts).

class JsonLineSocketServer {
  constructor(socketPath) {
    this.socketPath = socketPath;
    this.client = null;
    this.handlers = new Map();
    this.server = null;
  }

  on(op, handler) {
    this.handlers.set(op, handler);
  }

  start() {
    try { fs.unlinkSync(this.socketPath); } catch (_) { /* ok if absent */ }

    this.server = net.createServer((socket) => {
      console.log(`[socket] client connected`);
      if (this.client) {
        // Drop the previous client. Bridge restart, most likely.
        try { this.client.destroy(); } catch (_) {}
      }
      this.client = socket;

      let buffer = '';
      socket.on('data', (data) => {
        buffer += data.toString('utf-8');
        let idx;
        while ((idx = buffer.indexOf('\n')) >= 0) {
          const line = buffer.slice(0, idx);
          buffer = buffer.slice(idx + 1);
          if (!line.trim()) continue;
          let msg;
          try {
            msg = JSON.parse(line);
          } catch (e) {
            console.error('[socket] bad json from client:', line);
            continue;
          }
          this._handleMessage(socket, msg);
        }
      });

      socket.on('close', () => {
        console.log('[socket] client disconnected');
        if (this.client === socket) this.client = null;
      });

      socket.on('error', (err) => {
        console.error('[socket] error:', err.message);
      });
    });

    this.server.listen(this.socketPath, () => {
      console.log(`[socket] listening on ${this.socketPath}`);
      try { fs.chmodSync(this.socketPath, 0o600); } catch (_) {}
    });
  }

  async _handleMessage(socket, msg) {
    const op = msg.op;
    const handler = this.handlers.get(op);
    if (!handler) {
      this._send(socket, { event: 'error', op, message: `unknown op: ${op}` });
      return;
    }
    try {
      const result = await handler(msg);
      if (result !== undefined && result !== null) {
        this._send(socket, result);
      }
    } catch (e) {
      console.error(`[socket] handler '${op}' threw:`, e);
      this._send(socket, {
        event: 'error',
        op,
        message: e && e.message ? e.message : String(e),
      });
    }
  }

  // Send to the currently-connected client. Drops if there is no client.
  push(msg) {
    if (!this.client) return;
    this._send(this.client, msg);
  }

  _send(socket, msg) {
    try {
      socket.write(JSON.stringify(msg) + '\n');
    } catch (e) {
      console.error('[socket] write failed:', e.message);
    }
  }

  stop() {
    if (this.client) try { this.client.destroy(); } catch (_) {}
    if (this.server) try { this.server.close(); } catch (_) {}
    try { fs.unlinkSync(this.socketPath); } catch (_) {}
  }
}

module.exports = JsonLineSocketServer;
