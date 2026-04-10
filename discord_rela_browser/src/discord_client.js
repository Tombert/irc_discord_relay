'use strict';

const EventEmitter = require('events');
const ZlibDecoder = require('./zlib_decoder');

// Channel types we care about.
const CHANNEL_GUILD_TEXT = 0;
const CHANNEL_DM = 1;
const CHANNEL_GUILD_ANNOUNCEMENT = 5;

// Wraps a Playwright Page that has Discord loaded. Owns the gateway hook
// (via Playwright framereceived) and exposes high-level operations
// (sendMessage, sendDm, listChannels) implemented via page.evaluate().

class DiscordClient extends EventEmitter {
  constructor(page) {
    super();
    this.page = page;
    this.guilds = new Map();      // id -> { id, name }
    this.channels = new Map();    // id -> { id, guild_id, name, type, position }
    this.dmChannels = new Map();  // user_id -> dm channel id
    this.selfId = null;
    this.ready = false;

    this._installGatewayHook();
  }

  _installGatewayHook() {
    this.page.on('websocket', (ws) => {
      const url = ws.url();
      if (!url.includes('gateway.discord')) return;

      console.log(`[discord] gateway connected: ${url}`);
      const decoder = new ZlibDecoder();

      ws.on('framereceived', (frame) => {
        try {
          const payload = frame.payload;
          // Compressed gateway: payload is binary (Buffer). Uncompressed
          // (rare for Discord) would be string.
          if (typeof payload === 'string') {
            this._handleGatewayText(payload);
            return;
          }
          const text = decoder.push(payload);
          if (text !== null) {
            this._handleGatewayText(text);
          }
        } catch (e) {
          console.error('[discord] frame decode error:', e.message);
        }
      });

      ws.on('close', () => {
        console.log('[discord] gateway closed');
      });

      ws.on('socketerror', (err) => {
        console.error('[discord] gateway socket error:', err);
      });
    });
  }

  _handleGatewayText(text) {
    let data;
    try {
      data = JSON.parse(text);
    } catch (e) {
      console.error('[discord] non-json gateway frame, len=', text.length);
      return;
    }
    if (data.op !== 0) return; // we only care about dispatch
    const t = data.t;
    const d = data.d;
    switch (t) {
      case 'READY':                 return this._onReady(d);
      case 'READY_SUPPLEMENTAL':    return; // user-account extra payload, ignore
      case 'MESSAGE_CREATE':        return this._onMessageCreate(d);
      case 'GUILD_CREATE':          return this._onGuildCreate(d);
      case 'CHANNEL_CREATE':
      case 'CHANNEL_UPDATE':        return this._onChannelUpsert(d);
      case 'CHANNEL_DELETE':        return this._onChannelDelete(d);
      default:                      return;
    }
  }

  _onReady(d) {
    this.selfId = d.user && d.user.id;
    const username = d.user && (d.user.global_name || d.user.username);

    // User-account READY contains all guilds (each with embedded channels)
    // and all private channels at startup.
    if (Array.isArray(d.guilds)) {
      for (const g of d.guilds) {
        if (g.id) this.guilds.set(g.id, { id: g.id, name: g.name || '?' });
        if (Array.isArray(g.channels)) {
          for (const c of g.channels) {
            if (!c.id) continue;
            this.channels.set(c.id, {
              id: c.id,
              guild_id: g.id,
              name: c.name || '?',
              type: c.type,
              position: typeof c.position === 'number' ? c.position : 0,
            });
          }
        }
      }
    }
    if (Array.isArray(d.private_channels)) {
      for (const c of d.private_channels) {
        if (c.type === CHANNEL_DM && Array.isArray(c.recipients) && c.recipients.length) {
          this.dmChannels.set(c.recipients[0].id, c.id);
        }
      }
    }

    this.ready = true;
    console.log(
      `[discord] ready: ${username} (${this.selfId}), ` +
      `${this.guilds.size} guilds, ${this.channels.size} channels`,
    );
    this.emit('ready', { self_id: this.selfId, username });
  }

  _onGuildCreate(d) {
    if (!d || !d.id) return;
    this.guilds.set(d.id, { id: d.id, name: d.name || '?' });
    if (Array.isArray(d.channels)) {
      for (const c of d.channels) {
        if (!c.id) continue;
        this.channels.set(c.id, {
          id: c.id,
          guild_id: d.id,
          name: c.name || '?',
          type: c.type,
          position: typeof c.position === 'number' ? c.position : 0,
        });
      }
    }
  }

  _onChannelUpsert(d) {
    if (!d || !d.id) return;
    if (d.type === CHANNEL_DM && Array.isArray(d.recipients) && d.recipients.length) {
      this.dmChannels.set(d.recipients[0].id, d.id);
      return;
    }
    if (d.guild_id) {
      this.channels.set(d.id, {
        id: d.id,
        guild_id: d.guild_id,
        name: d.name || '?',
        type: d.type,
        position: typeof d.position === 'number' ? d.position : 0,
      });
    }
  }

  _onChannelDelete(d) {
    if (d && d.id) this.channels.delete(d.id);
  }

  _onMessageCreate(d) {
    if (!d || !d.author) return;
    if (d.author.id === this.selfId) return; // skip our own echoes

    const isDm = !d.guild_id;
    if (isDm) {
      this.dmChannels.set(d.author.id, d.channel_id);
    }

    const attachments = Array.isArray(d.attachments)
      ? d.attachments.map((a) => a && a.url).filter(Boolean)
      : [];

    const authorName =
      (d.author.global_name && d.author.global_name.length > 0)
        ? d.author.global_name
        : d.author.username || '?';

    this.emit('message', {
      channel_id: d.channel_id,
      guild_id: d.guild_id || null,
      author_id: d.author.id,
      author_name: authorName,
      content: d.content || '',
      is_dm: isDm,
      attachments,
    });
  }

  // ----- outbound operations (run inside the Discord page context) -----

  async sendMessage(channelId, content) {
    return await this.page.evaluate(
      async ({ channelId, content }) => {
        const t = window.__discord_rela_token;
        if (!t) throw new Error('no auth token captured yet');
        const resp = await fetch(`/api/v9/channels/${channelId}/messages`, {
          method: 'POST',
          headers: {
            'Content-Type': 'application/json',
            'Authorization': t,
          },
          body: JSON.stringify({ content, tts: false }),
        });
        if (!resp.ok) {
          const text = await resp.text().catch(() => '');
          throw new Error(`HTTP ${resp.status}: ${text}`);
        }
        return await resp.json();
      },
      { channelId, content },
    );
  }

  async sendDm(userId, content) {
    let dmChannelId = this.dmChannels.get(userId);
    if (!dmChannelId) {
      const channel = await this.page.evaluate(
        async ({ userId }) => {
          const t = window.__discord_rela_token;
          if (!t) throw new Error('no auth token captured yet');
          const resp = await fetch('/api/v9/users/@me/channels', {
            method: 'POST',
            headers: {
              'Content-Type': 'application/json',
              'Authorization': t,
            },
            body: JSON.stringify({ recipient_id: userId }),
          });
          if (!resp.ok) {
            const text = await resp.text().catch(() => '');
            throw new Error(`HTTP ${resp.status}: ${text}`);
          }
          return await resp.json();
        },
        { userId },
      );
      dmChannelId = channel.id;
      this.dmChannels.set(userId, dmChannelId);
    }
    return await this.sendMessage(dmChannelId, content);
  }

  listChannels() {
    const out = [];
    for (const ch of this.channels.values()) {
      if (ch.type !== CHANNEL_GUILD_TEXT && ch.type !== CHANNEL_GUILD_ANNOUNCEMENT) {
        continue;
      }
      const guild = this.guilds.get(ch.guild_id);
      if (!guild) continue;
      out.push({
        id: ch.id,
        guild_name: guild.name,
        name: ch.name,
        position: ch.position,
      });
    }
    out.sort((a, b) => {
      const g = a.guild_name.localeCompare(b.guild_name);
      return g !== 0 ? g : a.position - b.position;
    });
    return out;
  }
}

module.exports = DiscordClient;
