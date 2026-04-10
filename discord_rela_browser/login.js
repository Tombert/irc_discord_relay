'use strict';

// Run this on your desktop machine to bake a logged-in Chromium profile.
// It launches Chromium in headed mode pointing at a local profile directory,
// you log in to Discord by hand (with 2FA, however you normally do it), then
// close the window. The profile directory is now ready to be SCP'd to the
// Pi as /data/chrome-profile/ inside the container's data volume.
//
// Usage:
//   node login.js [--profile DIR]
//
// Defaults to ./chrome-profile relative to where you run it.

const path = require('path');
const fs = require('fs');
const { chromium } = require('playwright');

function parseArgs(argv) {
  const out = { profile: path.resolve(process.cwd(), 'chrome-profile') };
  for (let i = 2; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--profile') out.profile = path.resolve(argv[++i]);
    else if (a === '-h' || a === '--help') {
      console.log('Usage: node login.js [--profile DIR]');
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

  console.log(`Profile directory: ${args.profile}`);
  console.log('Launching headed Chromium...');
  console.log('Log in to Discord (with 2FA if you have it), then close the window.');

  const context = await chromium.launchPersistentContext(args.profile, {
    headless: false,
    viewport: { width: 1280, height: 800 },
    args: ['--disable-blink-features=AutomationControlled'],
  });

  const page = context.pages()[0] || (await context.newPage());
  await page.goto('https://discord.com/login');

  // Wait for the user to close the browser. The persistent context emits
  // 'close' when the last page is closed AND the browser process exits.
  await new Promise((resolve) => {
    context.on('close', resolve);
  });

  console.log('');
  console.log(`Profile saved at: ${args.profile}`);
  console.log('');
  console.log('Next steps:');
  console.log(`  tar -czf chrome-profile.tar.gz -C ${path.dirname(args.profile)} ${path.basename(args.profile)}`);
  console.log('  scp chrome-profile.tar.gz pi@<host>:/tmp/');
  console.log('  ssh pi@<host> "sudo tar -xzf /tmp/chrome-profile.tar.gz -C /etc/discord_rela/"');
  console.log('  ssh pi@<host> "sudo systemctl restart docker-discord_rela"  # or whatever you named the unit');
}

main().catch((err) => {
  console.error('login failed:', err);
  process.exit(1);
});
