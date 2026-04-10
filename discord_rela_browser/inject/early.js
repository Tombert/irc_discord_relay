// Runs before any page script in the Discord tab. Two jobs:
//
// 1. Capture the Authorization token from the first outgoing fetch / XHR
//    that includes one. We use this from page.evaluate() in the host process
//    to make our own fetch() calls from inside the Discord origin.
//
// 2. Nothing else. We do NOT touch the WebSocket here — its frames are
//    intercepted by Playwright's `framereceived` event in the host process,
//    and zlib decompression also happens in the host process.

(function () {
  if (window.__discord_rela_installed) return;
  window.__discord_rela_installed = true;

  function recordToken(value) {
    if (typeof value !== 'string') return;
    if (!value) return;
    if (window.__discord_rela_token) return;
    window.__discord_rela_token = value;
    // eslint-disable-next-line no-console
    console.log('[discord_rela] captured auth token');
  }

  // Hook fetch
  const originalFetch = window.fetch;
  window.fetch = function (input, init) {
    try {
      let auth;
      if (init && init.headers) {
        if (init.headers instanceof Headers) {
          auth = init.headers.get('Authorization');
        } else if (Array.isArray(init.headers)) {
          for (const pair of init.headers) {
            if (pair && pair[0] && pair[0].toLowerCase() === 'authorization') {
              auth = pair[1];
              break;
            }
          }
        } else if (typeof init.headers === 'object') {
          auth = init.headers['Authorization'] || init.headers['authorization'];
        }
      }
      if (auth) recordToken(auth);
    } catch (_) { /* ignore */ }
    return originalFetch.apply(this, arguments);
  };

  // Hook XMLHttpRequest
  const origSetHeader = XMLHttpRequest.prototype.setRequestHeader;
  XMLHttpRequest.prototype.setRequestHeader = function (name, value) {
    if (typeof name === 'string' && name.toLowerCase() === 'authorization') {
      recordToken(value);
    }
    return origSetHeader.apply(this, arguments);
  };
})();
