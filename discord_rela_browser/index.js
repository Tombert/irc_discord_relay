'use strict';

const path = require('path');
const fs = require('fs');
const { chromium } = require('playwright');
const DiscordClient = require('./src/discord_client');
const JsonLineSocketServer = require('./src/socket_server');

function parseArgs(argv) {
  const out = {
    profile: process.env.DISCORD_RELA_PROFILE || '/data/chrome-profile',
    socket: process.env.DISCORD_RELA_SOCKET || '/tmp/discord_rela.sock',
    headless: true,
  };
  for (let i = 2; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--profile') out.profile = argv[++i];
    else if (a === '--socket') out.socket = argv[++i];
    else if (a === '--headed') out.headless = false;
    else if (a === '--help' || a === '-h') {
      console.log('Usage: node index.js [--profile DIR] [--socket PATH] [--headed]');
      process.exit(0);
    }
  }
  return out;
}

async function main() {
  const args = parseArgs(process.argv);

  if (!fs.existsSync(args.profile)) {
    fs.mkdirSync(args.profile, { recursive: true });
  }

  console.log(`[main] launching chromium`);
  console.log(`       profile=${args.profile}`);
  console.log(`       socket=${args.socket}`);
  console.log(`       headless=${args.headless}`);

  const earlyScript = fs.readFileSync(
    path.join(__dirname, 'inject', 'early.js'),
    'utf-8',
  );

  const context = await chromium.launchPersistentContext(args.profile, {
    headless: args.headless,
    viewport: { width: 1280, height: 800 },
    // Mute the "Chrome is being controlled by automated test software" banner
    // and the navigator.webdriver flag, both of which Discord may use as a
    // weak self-bot signal.
    args: [
      '--disable-blink-features=AutomationControlled',
      '--disable-features=IsolateOrigins,site-per-process',
    ],
  });

  await context.addInitScript({ content: earlyScript });

  const page = context.pages()[0] || (await context.newPage());

  const discord = new DiscordClient(page);
  const server = new JsonLineSocketServer(args.socket);

  // ----- forward Discord events to the connected bridge client -----

  discord.on('ready', (info) => {
    server.push({ event: 'ready', ...info });
  });

  discord.on('message', (msg) => {
    server.push({ event: 'message', ...msg });
  });

  // ----- handle ops from the bridge client -----

  server.on('send_message', async (msg) => {
    if (!discord.ready) throw new Error('discord not ready');
    if (!msg.channel_id) throw new Error('missing channel_id');
    if (typeof msg.content !== 'string') throw new Error('missing content');
    await discord.sendMessage(msg.channel_id, msg.content);
    return { event: 'send_ok', op: 'send_message', channel_id: msg.channel_id };
  });

  server.on('send_dm', async (msg) => {
    if (!discord.ready) throw new Error('discord not ready');
    if (!msg.user_id) throw new Error('missing user_id');
    if (typeof msg.content !== 'string') throw new Error('missing content');
    await discord.sendDm(msg.user_id, msg.content);
    return { event: 'send_ok', op: 'send_dm', user_id: msg.user_id };
  });

  server.on('list_channels', async () => {
    if (!discord.ready) throw new Error('discord not ready');
    const channels = discord.listChannels();
    return { event: 'channel_list', channels };
  });

  server.on('ping', async () => ({ event: 'pong' }));

  server.start();

  console.log('[main] navigating to discord');
  try {
    await page.goto('https://discord.com/channels/@me', { waitUntil: 'domcontentloaded' });
  } catch (e) {
    console.error('[main] navigation failed:', e.message);
    process.exit(1);
  }

  // Sanity-check: if we don't see READY within 90s, something is wrong
  // (most likely the profile is not logged in).
  const readyTimer = setTimeout(() => {
    if (!discord.ready) {
      console.error(
        '[main] no READY event after 90s. ' +
          'Most likely the Chrome profile is not logged in to Discord. ' +
          "Use the login helper or run with --headed and --profile pointed at " +
          'a writable directory to log in by hand.',
      );
    }
  }, 90_000);
  discord.once('ready', () => clearTimeout(readyTimer));

  const shutdown = async (sig) => {
    console.log(`[main] ${sig} received, shutting down`);
    try { server.stop(); } catch (_) {}
    try { await context.close(); } catch (_) {}
    process.exit(0);
  };
  process.on('SIGINT', () => shutdown('SIGINT'));
  process.on('SIGTERM', () => shutdown('SIGTERM'));
}

main().catch((err) => {
  console.error('[main] fatal:', err);
  process.exit(1);
});
