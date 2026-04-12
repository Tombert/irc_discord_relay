# discord_rela

A small bridge that lets a vintage IRC client talk to Discord. The IRC side
speaks plain RFC 1459 over TCP, no TLS, no SASL, no IRCv3, everything
outbound transliterated to 7-bit ASCII — so even a 286 with a CGA card and
a Trumpet WinSock setup can use it.

The Discord side runs through a real headless Chromium driven by Playwright.
There is no Discord bot account, no application, no API token, no permissions
to grant. The bridge logs in as **you** through a real browser, the same way
you do every day, which means you have access to every server you're already
in, every DM, and every group chat — without having to be a server admin
anywhere.

The runtime UX is borrowed from [BitlBee](https://www.bitlbee.org/): a
virtual control channel called `&bridge` with a virtual user called `root`.
You talk to `root` to list and bind Discord channels, the way you'd use
`&bitlbee` to manage IM accounts in BitlBee.

---

## A warning, please read

Using your real Discord account this way is **against Discord's Terms of
Service**. Section 7 of the ToS prohibits automation of user accounts.

In practice:

- For one-user, personal use at modest message volume — exactly what this
  bridge is designed for — Discord effectively never enforces. The fact that
  the connection comes from a real Chromium with a real browser TLS
  fingerprint and real `X-Super-Properties` headers makes it
  indistinguishable from a normal browser session at the network level. The
  chance of getting flagged is small.
- For abusive automation (mass-DM spam, scraping, multi-account farms),
  Discord bans accounts quickly. Don't do this.
- Discord *can* ban your account if they decide to. There's no real appeals
  process. The risk is small for personal use but it is not zero, and it's
  your real Discord account on the line.

If that risk is unacceptable to you, this bridge is not for you. If you
accept it, read on.

---

## Architecture

The bridge is two processes that talk to each other over a Unix domain
socket, packaged together in one Docker container:

```
  vintage IRC client                  Pi (Docker)
  ┌──────────────┐  plain TCP  ┌────────────────────────────────────┐
  │ irc client   │◄──────────► │ discord_rela            (Rust)     │
  │ (DOS, etc.)  │  port 6667  │ - rfc 1459 single-client server    │
  └──────────────┘             │ - control channel & commands       │
                               │ - state.toml                       │
                               └─────────────┬──────────────────────┘
                                             │ Unix socket
                                             │ JSON line protocol
                               ┌─────────────▼──────────────────────┐
                               │ discord_rela_browser    (Node)     │
                               │ - playwright + headless chromium   │
                               │ - persistent profile (logged in)   │
                               │ - gateway WS hook + REST via fetch │
                               └─────────────┬──────────────────────┘
                                             │ real Chromium WebSocket
                                             ▼
                                          Discord
```

The Rust binary owns IRC and the bridge brain. The Node service owns the
actual Discord connection through a real Chromium it launches and controls.
The Rust side never speaks to Discord directly — it asks the Node service
to do everything.

---

## What you need before you start

1. **A Pi 4 or Pi 5 running 64-bit Pi OS**, with Docker installed. 32-bit
   Pi OS does not work — Playwright doesn't ship Chromium for `linux/arm/v7`.
   If you've got 32-bit, reflash with the 64-bit image first. (Pi 3 with
   64-bit also works in theory but you'll be tight on memory; Pi 4/5 with
   2 GB or more is the sweet spot.)
2. **A desktop or laptop machine** (any OS — Linux, macOS, Windows). You'll
   use this once to log in to Discord through a Chromium window and bake a
   browser profile that gets copied to the Pi. The Pi is headless, so you
   can't do this step on the Pi itself.
3. **Node.js 18 or newer** on the desktop machine. Grab it from
   <https://nodejs.org> if you don't have it.
4. **A working Discord account** — your normal one, with 2FA on (please).
5. **A way to copy files from the desktop to the Pi** — `scp`, an
   external USB stick, however you usually move things around.

---

## Setup, end to end

The flow is: install Docker on the Pi → bake a logged-in Chromium profile
on your laptop → copy the profile to the Pi → write a config file → run
the container → connect your IRC client.

### Step 1 — install Docker on the Pi

Skip this if Docker is already installed. Otherwise, on the Pi:

```
curl -fsSL https://get.docker.com | sudo sh
sudo usermod -aG docker $USER
```

Log out and back in (so the group change takes effect), then verify:

```
docker run --rm hello-world
```

You should see a message about Docker working. If you don't, fix that
before going any further.

### Step 2 — bake a logged-in Chromium profile on your laptop

Do this **on your laptop, not on the Pi**. The Pi is headless and you need
to actually see a browser window to type your password.

Open a terminal and grab the source:

```
git clone https://github.com/Tombert/irc_discord_relay.git
cd discord_rela/discord_rela_browser
```

Install the Node dependencies and the Chromium build that Playwright will
drive:

```
npm install
npx playwright install chromium
```

The `playwright install chromium` command downloads a specific Chromium
build (about 200 MB) into Playwright's local cache. This is the same
Chromium revision the bridge will use on the Pi, so logging in to it now
produces a profile that's bit-compatible with what runs in the container.

Run the login helper:

```
node login.js --profile ./chrome-profile
```

A Chromium window will pop up, already pointed at the Discord login page.
**Don't close the terminal** — the helper is waiting for you to finish
logging in.

#### What to do in the Chromium window

1. Type your Discord email and password into the form.
2. **If there's a "Remember me" or "Stay logged in" checkbox, tick it.**
   Without this, your session might expire in days instead of months.
3. Click **Log In**.
4. If you have 2FA on, Discord will prompt for your 6-digit code from your
   authenticator app (or text/backup code, whichever you set up). Enter it
   and continue.
5. Discord will almost certainly show a **"New login location detected"**
   warning. This is normal — you've never logged in from this specific
   Chromium profile before, so from Discord's perspective it's a brand new
   device. Discord usually wants you to verify via email: open your email,
   find the message from Discord, click the verification link in it. Then
   come back to the Chromium window. (Sometimes you need to refresh the
   Chromium window after verifying.)
6. You may also get a **captcha** (the hCaptcha "click on the busses" or
   similar). Solve it. If captchas keep appearing or you keep failing them,
   try logging in to Discord from your normal browser first to mark this
   IP as trusted, then come back and retry.
7. Eventually you should land on the **main Discord interface** with all
   your servers visible in the left sidebar. That's success.

You don't need to click around inside Discord. The act of logging in is
what you came here for. Just sit on the main Discord screen for a few
seconds to make sure it's fully loaded.

**Now close the Chromium window** (just close it normally, click the X or
hit Cmd-Q / Alt-F4). The login helper script in the terminal will detect
the close, print a goodbye message, and exit.

You should now have a `chrome-profile/` directory in the current directory.
It's typically 50–200 MB and contains cookies, IndexedDB state, local
storage, the works.

**About this directory: treat it like a copy of your Discord password.**
Anyone who gets a copy of it can read your DMs, post as you in every
channel you're in, and act as you on every server. We'll lock its file
permissions when we put it on the Pi.

#### Things that might go wrong during login

- **"This account requires further verification."** Discord wants you to
  verify via email or SMS. Open the email Discord just sent and click the
  verification link, then go back to the Chromium window. You may need to
  refresh.
- **You get logged out immediately after the verification email.** You
  forgot the "Remember me" checkbox, or your account has aggressive session
  shortening. Re-run `node login.js` and try again, this time making sure
  the checkbox is ticked.
- **Repeated captchas, or "New login attempt blocked".** Discord is being
  suspicious of the new browser. Log in to Discord on your normal browser
  first (so your IP is on a known device), wait a few minutes, then re-run
  the login helper.
- **The helper script crashes or the Chromium window doesn't open.** Make
  sure you ran `npx playwright install chromium` after `npm install`.
  Without that step, Playwright doesn't have a Chromium to launch.

### Step 3 — copy the profile to the Pi

Tar the profile up and copy it over:

```
tar -czf chrome-profile.tar.gz chrome-profile
scp chrome-profile.tar.gz pi@<pi-ip>:/tmp/
```

Then SSH into the Pi and unpack into the directory we'll mount as the
container's `/data` volume:

```
ssh pi@<pi-ip>
sudo mkdir -p /etc/discord_rela
sudo tar -xzf /tmp/chrome-profile.tar.gz -C /etc/discord_rela/
sudo chmod -R 700 /etc/discord_rela/chrome-profile
rm /tmp/chrome-profile.tar.gz
```

You should now have `/etc/discord_rela/chrome-profile/` on the Pi.

### Step 4 — write a config.toml

Still on the Pi, drop a minimal `config.toml` next to the profile:

```
sudo tee /etc/discord_rela/config.toml > /dev/null <<'EOF'
[irc]
bind = "0.0.0.0:6667"
# password = "letmein"        # uncomment + set to require an IRC PASS
server_name = "discord.bridge"
motd = "Welcome to the Discord IRC bridge."
hide_joins = true             # suppress per-Discord-user JOIN/PART noise

state_path = "/data/state.toml"

[discord]
socket_path = "/tmp/discord_rela.sock"
EOF
sudo chmod 600 /etc/discord_rela/config.toml
```

If you don't want random people on your LAN connecting, set `password` to
something. Anything else with a default value can stay as a default.

### Step 5 — build and run the container

The container isn't published anywhere — you build it from source on the
Pi yourself. Still on the Pi:

```
git clone https://github.com/Tombert/irc_discord_relay.git
cd discord_rela
docker build -t discord_rela .
```

The first build takes a while — Docker pulls the Playwright base image
(about 1.7 GB, contains a full Chromium), then builds the Rust binary
inside a Rust toolchain image, then installs the Node service deps. On a
Pi 4 expect 5 to 15 minutes from a cold cache. After that, incremental
rebuilds are quick because of layer caching.

Then run it:

```
docker run -d \
  --name discord_rela \
  -v /etc/discord_rela:/data \
  -p 6667:6667 \
  --restart unless-stopped \
  discord_rela
```

Note `discord_rela` at the end — that's the local image tag we built,
not a registry path.

#### Verifying it works

Watch the logs as the container comes up:

```
docker logs -f discord_rela
```

What you should see, in order:

1. `[entrypoint] starting node browser service`
2. `[main] launching chromium`
3. `[socket] listening on /tmp/discord_rela.sock`
4. `[entrypoint] socket ready after ...`
5. `[entrypoint] starting rust bridge`
6. `IRC server listening on 0.0.0.0:6667`
7. A few seconds later: `[discord] gateway connected: ...`
8. `[discord] ready: <your username> (<your user id>), <N> guilds, <M> channels`
9. `discord ready as <your username>`

The "discord ready" line is the one to look for — it means Chromium has
finished loading Discord, the gateway WebSocket is connected, and you're
authenticated as the right account. Hit Ctrl-C to stop following logs.

If you see this instead — `[main] no READY event after 90s. Most likely
the Chrome profile is not logged in to Discord.` — your profile is empty
or its session expired. Go back to step 2.

If the container restarts in a loop, run `docker logs discord_rela`
without `-f` and look at the most recent error. The most common causes
are: missing `config.toml`, missing or empty `chrome-profile/` directory,
malformed TOML, or the wrong volume mount path.

### Step 6 — connect your IRC client

Point your IRC client at:

- **Server:** the Pi's IP address
- **Port:** `6667`
- **Password:** whatever you set in `[irc].password`, or none if you didn't
- **Nick:** anything you like
- **TLS / SSL:** off
- **SASL:** off
- **Encoding:** ASCII

How exactly you enter these depends on your IRC client. On a DOS client,
you usually have a "Server" field, a "Port" field, and a "Pass" field
somewhere in a connection setup screen.

#### Your first session

When the connection succeeds, you'll see the standard IRC welcome
numerics, then you'll be **automatically dropped into a channel called
`&bridge`**. This is the control channel. The only other "user" in the
channel is named `root`.

Talk to root by either typing in `&bridge` or sending root a private
message — both work the same way.

**First, ask for a channel listing.** In your IRC client type:

```
list
```

(or `/msg root list` if your client requires explicit targeting). After a
moment, root will reply with something like:

```
  1. Programming Outpost / #general
  2. Programming Outpost / #rust
  3. Programming Outpost / #lounge
  4. Other Server       / #welcome
  5. Other Server       / #random
  (5 channels - use 'add <num> <#name>' to bind one)
```

These are every text channel in every Discord server your account is in.
The numbers are scoped to this `list` invocation only — if you run `list`
again later, the numbering may differ.

**Now bind one to an IRC channel name.** Pick a number and a name:

```
add 3 #pojr
```

This binds Discord channel #3 (Programming Outpost / #lounge in this
example) to the IRC channel `#pojr` and immediately drops you into
`#pojr`. From now on:

- Anything anyone says in that Discord channel will appear in `#pojr` as
  a `PRIVMSG` from a nick the bridge picks for them.
- Anything you say in `#pojr` from your IRC client will be posted to that
  Discord channel as you.

You can `add` as many channels as you want. Each one survives container
restarts because the bindings live in `state.toml`.

To stop bridging a channel, `del #pojr`. To see what's currently bound,
`channels`. The full command list is `help`.

Once you've bound at least one channel, you have a working bridge. The
rest of this README is reference material.

---

## Updating to a new version

Pull the latest source and rebuild on the Pi:

```
cd ~/discord_rela
git pull
docker build -t discord_rela .
docker stop discord_rela
docker rm discord_rela
docker run -d \
  --name discord_rela \
  -v /etc/discord_rela:/data \
  -p 6667:6667 \
  --restart unless-stopped \
  discord_rela
```

Your `/data` volume (config, state, profile) is preserved across the
stop/rm/run cycle, so your bound channels and nicks survive intact.

The rebuild is usually quick because Docker reuses cached layers — only
the layers affected by what changed in `git pull` get rebuilt.

---

## How sessions stay alive

Discord's session cookies are long-lived but not infinite. Eventually
Discord will invalidate the saved profile (you change your password, log
out everywhere, hit some account-security threshold). When that happens
you'll see authentication failures in the container logs and need to
**re-bake the profile** — go back to step 2 and produce a fresh
`chrome-profile.tar.gz`, copy it over the old one on the Pi, and restart
the container:

```
docker restart discord_rela
```

In practice this is rare: months between expirations is normal.

---

## Configuration reference

`config.toml`:

```toml
[irc]
bind = "0.0.0.0:6667"
# password = "letmein"           # optional, IRC PASS
server_name = "discord.bridge"
motd = "Welcome to the Discord IRC bridge."
hide_joins = true                # suppress per-Discord-user JOIN/PART noise

state_path = "/data/state.toml"

[discord]
socket_path = "/tmp/discord_rela.sock"

# Optional one-time channel seeds. Only used the first time the bridge
# starts (when state.toml does not yet exist). After that, manage channels
# at runtime through the &bridge control channel.
[[channels]]
discord_id = 123456789012345678
irc_name = "#general"
```

Field notes:

- `bind` — interface and port. `0.0.0.0:6667` listens on every interface.
  There is no TLS — the protocol is plaintext on purpose so a 286 can
  speak it.
- `password` — if set, the IRC client must send `PASS <password>` before
  `NICK`/`USER`. The only auth the bridge has, so set it if anyone else
  can reach the Pi.
- `hide_joins` — when `true` (default), Discord users do not get spoofed
  `JOIN`/`PART` lines on the IRC side. Their messages just appear as
  `PRIVMSG`s from a nick. Set `false` for BitlBee-style per-user JOINs
  (noisy in busy channels).
- `state_path` — TOML file holding bound channels and Discord-user→nick
  assignments. Survives restarts. Inside the container the natural path
  is `/data/state.toml` so it lands on your mounted volume.
- `socket_path` — Unix socket the Rust side uses to talk to the Node
  service. Default is `/tmp/discord_rela.sock`; the entrypoint script
  wires both processes to the same path. You only need to touch this if
  you're running the two halves outside Docker for some reason.

---

## Control channel commands

When you connect to the bridge, you're force-joined to `&bridge`. The
virtual user `root` lives there and accepts these commands. Either talk
in `&bridge` directly or `/msg root <command>` — both work.

```
list                  list all Discord channels with index numbers
add <num> <#name>     bind numbered channel to an IRC channel name
del <#name>           unbind an IRC channel
channels              show currently bound channels
save                  flush state to disk (also saved automatically)
help                  list these commands
```

The `list` numbering is scoped to the most recent `list` invocation.
Always run `list` immediately before `add`.

If you omit the `#` from a channel name (`add 3 pojr` instead of
`add 3 #pojr`), the bridge prepends one for you.

---

## Direct messages

DMs work both ways but with one constraint: the bridge has to know about
a Discord user before you can DM them.

**Inbound:** when a Discord user DMs you, the message arrives on your IRC
client as a normal `PRIVMSG <yournick>` from a nick the bridge picks for
that user. Most clients open a query window. The nick is sanitized to
ASCII, made unique, and persisted in `state.toml` so it stays the same
across restarts.

**Outbound:** `/msg <theirnick> hello` from your IRC client sends a
Discord DM. The bridge looks up the nick in its persistent map.

If you try to DM a nick the bridge has never seen, `root` replies in
`&bridge` with `unknown nick 'foo': can only DM users I have already
seen`. The fix is to get them to message you first (in a bridged channel
or in DM). Once the bridge has seen any message from them, the nick is in
the map forever.

---

## State persistence

`state.toml` is plain TOML. You can hand-edit it; the bridge reloads it
on next startup.

```toml
[[channels]]
discord_id = 123456789012345678
irc_name = "#pojr"

[[channels]]
discord_id = 234567890123456789
irc_name = "#random"

[nicks]
"345678901234567890" = "alice"
"456789012345678901" = "bob"
```

Written to whenever:

- A channel binding is added or removed
- A new Discord user is seen and gets a nick assignment
- The `save` command is run manually

In the Docker setup it lives at `/data/state.toml` inside the container,
which is `/etc/discord_rela/state.toml` on the host.

---

## Troubleshooting

**`docker logs` shows `no READY event after 90s, most likely the Chrome
profile is not logged in`.**
The profile in `/etc/discord_rela/chrome-profile/` is empty or its session
has expired. Re-bake the profile (step 2), copy it over (step 3),
`docker restart discord_rela`.

**`list` returns no channels.**
Either the profile is logged in to a different account than you expected,
or that account isn't in any guilds with text channels. Check
`docker logs discord_rela | grep 'discord ready'` to see which account
it logged in as.

**`add 3 #foo` says "no channel #3 - run 'list' first".**
The numbering only persists until the next `list`. Run `list` again,
then `add` immediately.

**My IRC client says "Password incorrect".**
You set `password` in `config.toml` but didn't tell the client. Most
clients have a "server password" field; some need `/pass` before
connecting.

**My DOS client shows garbled characters.**
The bridge transliterates outbound text to 7-bit ASCII, so you shouldn't
see high-bit junk. If you do, your client is interpreting the stream as
something other than ASCII (CP437, ISO-8859-1, etc.) — switch it to ASCII.

**The container restarts in a loop.**
`docker logs discord_rela` shows why. Common causes: missing
`config.toml`, missing or empty `chrome-profile/`, malformed TOML, port
6667 already in use on the Pi.

**The container uses a lot of memory.**
Headless Chromium with Discord loaded is 500 MB to 1 GB. Normal. Pi 4
with 4 GB or more is comfortable; 2 GB will swap; 1 GB will struggle.

**Discord randomly stops working after weeks or months.**
Session expired. Re-bake the profile. Same recovery as the first
troubleshooting item.

**Get me into the container to poke around.**
```
docker exec -it discord_rela bash
```

**Tail container logs.**
```
docker logs -f discord_rela
```

**Stop, start, restart.**
```
docker stop discord_rela
docker start discord_rela
docker restart discord_rela
```

---

## Limitations

By design:

- **Multiple IRC clients.** One connection at a time. A second connection
  has to wait for the first to drop.
- **TLS on the IRC side.** Plaintext only — the whole point is to be
  286-friendly.
- **Threads.** Discord threads are ignored.
- **Reactions.** Not relayed.
- **Edits and deletes.** A message that gets edited or deleted on Discord
  after relay is not updated on IRC. The original line stays.
- **Cold-start DMs to never-seen users.** See the DM section.
- **Voice / video.** No.
- **Discord-side message formatting.** No Markdown rendering, no custom
  emoji, no `@mention` resolution beyond raw text.

---

## Layout

```
discord_rela/
├── Cargo.toml                          # rust crate manifest
├── Cargo.lock
├── config.example.toml
├── README.md
├── Dockerfile                          # multi-stage, multi-arch
├── docker/
│   └── entrypoint.sh                   # supervises both processes in container
├── .github/workflows/build.yml         # ci: binaries + docker image
├── src/                                # rust irc bridge
│   ├── main.rs
│   ├── config.rs
│   ├── state.rs                        # persistent channel + nick state
│   ├── bridge.rs                       # message types between halves
│   ├── sanitize.rs                     # ascii/nick/wrap helpers
│   ├── irc.rs                          # rfc 1459 server + control channel
│   └── discord/
│       ├── mod.rs                      # mapping, command processor, forwarder
│       └── socket.rs                   # unix-socket client to the node side
└── discord_rela_browser/               # node playwright service
    ├── package.json
    ├── index.js                        # entry point
    ├── login.js                        # one-shot profile baker (run on laptop)
    ├── inject/early.js                 # captures auth header for fetch() use
    └── src/
        ├── discord_client.js           # gateway hook + send_* operations
        ├── socket_server.js            # json-line unix socket server
        └── zlib_decoder.js             # zlib-stream decompressor for the gateway
```
