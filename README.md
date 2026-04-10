# discord_rela

A small Rust program that bridges a single IRC client to Discord. Designed for
the case where you have an old IRC client (DOS, an Amiga, a serial terminal,
whatever) and want it to talk to Discord. The bridge runs somewhere modern (a
Raspberry Pi works fine) and presents a plain-text RFC 1459 IRC server on one
side and a Discord bot on the other.

The IRC side is deliberately minimal: no TLS, no SASL, no IRCv3, no UTF-8.
Everything outbound to IRC is transliterated to 7-bit ASCII so even a 286 with
a CGA card can read it.

The runtime model is borrowed from
[BitlBee](https://www.bitlbee.org/): a virtual control channel called
`&bridge` with a virtual user called `root`. You talk to `root` to list and
bind Discord channels at runtime, the way you'd use `&bitlbee` to manage IM
accounts in BitlBee.

---

## Architecture

```
   286 / IRC client                Pi running discord_rela              Discord
  ┌──────────────┐    plain TCP   ┌────────────────────────┐   HTTPS   ┌──────┐
  │ irc-client   │◄──────────────►│ rfc 1459 server        │           │      │
  │ (DOS)        │   port 6667    │     │                  │           │      │
  └──────────────┘                │     ▼                  │           │      │
                                  │ in-process bridge      │◄─────────►│ bot  │
                                  │     ▲                  │ websocket │      │
                                  │     │                  │           │      │
                                  │ serenity discord client│           │      │
                                  └────────────────────────┘           └──────┘
```

One IRC client at a time. The bridge keeps a persistent state file
(`state.toml` by default) holding channel bindings and nick assignments so
your nick map and bound channels survive restarts.

---

## Discord setup

You need a bot account on Discord. Bot tokens are the supported, ToS-friendly
way for a program to act on Discord.

1. Go to <https://discord.com/developers/applications> and click **New
   Application**. Give it a name (anything works, e.g. `discord_rela`).
2. In the left sidebar pick **Bot**.
3. Click **Reset Token** and copy the token that appears. Treat it like a
   password — anyone with this string can act as the bot. You'll paste it into
   `config.toml` later.
4. On the same page, scroll down to **Privileged Gateway Intents** and turn
   **MESSAGE CONTENT INTENT** on. Without this the bot can connect but every
   incoming message will have an empty body. (`PRESENCE` and `SERVER MEMBERS`
   intents are not required.)
5. In the left sidebar pick **OAuth2** then **URL Generator**.
6. Under **Scopes**, tick `bot`.
7. Under **Bot Permissions**, tick at minimum:
   - `View Channels`
   - `Send Messages`
   - `Read Message History`
   - `Send Messages in Threads` (optional, only if you ever want thread
     support added later)
8. Copy the generated URL at the bottom of the page, paste it into a browser,
   and pick the Discord server you want to bridge into. Repeat for each server
   you want.
9. **In the Discord client itself**, turn on Developer Mode under **User
   Settings → Advanced → Developer Mode**. You don't strictly need it because
   the `list` command in the bridge enumerates channels for you, but it's
   handy if you ever want to copy a channel ID directly.

That's all the Discord side needs. The bot account does not need to be in
your friends list, and it does not need to be marked as online.

---

## Building

The bridge is a single Rust binary with no runtime dependencies beyond glibc.
Stable Rust 1.75 or newer is supported.

### Option 1: download a prebuilt binary (recommended)

Each push to `main` and each tag publishes binaries for three Linux targets.
On the GitHub Actions tab (or the Releases page if you've cut a tag) grab one
of:

| File | When to use |
| --- | --- |
| `discord_rela-x86_64-unknown-linux-gnu` | Normal x86_64 Linux |
| `discord_rela-armv7-unknown-linux-gnueabihf` | 32-bit Pi OS on Pi 2 / 3 / 4 |
| `discord_rela-aarch64-unknown-linux-gnu` | 64-bit Pi OS on Pi 3 / 4 / 5 |

Pi Zero / original Pi (ARMv6) is not in the matrix by default. If you need
that, add `arm-unknown-linux-gnueabihf` to `.github/workflows/build.yml` and
push, or build from source on the Pi itself.

After downloading, mark it executable and put it somewhere on `PATH`:

```
chmod +x discord_rela-aarch64-unknown-linux-gnu
sudo mv discord_rela-aarch64-unknown-linux-gnu /usr/local/bin/discord_rela
```

### Option 2: build from source on the Pi

Slow but always works:

```
sudo apt install -y rustc cargo build-essential pkg-config
git clone https://github.com/<you>/discord_rela.git
cd discord_rela
cargo build --release
sudo install -m 755 target/release/discord_rela /usr/local/bin/
```

If your distro's `rustc` is too old, install via [rustup](https://rustup.rs/)
instead.

### Option 3: cross-compile from your dev machine

```
cargo install cross --locked
cross build --release --target aarch64-unknown-linux-gnu
# binary is at target/aarch64-unknown-linux-gnu/release/discord_rela
```

Substitute `armv7-unknown-linux-gnueabihf` for 32-bit Pi OS.

---

## Configuration

Copy `config.example.toml` to `config.toml` and edit it. The minimum is the
Discord token; everything else has sane defaults.

```toml
[irc]
bind = "0.0.0.0:6667"
# password = "letmein"          # optional, IRC PASS
server_name = "discord.bridge"
motd = "Welcome to the Discord IRC bridge."
hide_joins = true               # suppress per-Discord-user JOIN/PART noise

state_path = "state.toml"

[discord]
token = "PUT_BOT_TOKEN_HERE"

# Optional initial channel bindings. Only used the first time the bridge
# starts (when state.toml does not yet exist). After that, manage channels
# at runtime via the &bridge control channel (see below).
[[channels]]
discord_id = 123456789012345678
irc_name = "#general"
```

Notes on the fields:

- `bind` — interface and port. `0.0.0.0:6667` listens on every interface;
  pick a LAN-only interface or firewall it if you don't want it open. There
  is no TLS — the protocol is plaintext on purpose so a 286 can speak it.
- `password` — if set, the IRC client must send `PASS <password>` before
  `NICK`/`USER`. Most clients have a way to configure a server password.
  This is the only auth the bridge has, so set it if anyone else is on the
  network.
- `hide_joins` — when `true` (default), Discord users do not get spoofed
  `JOIN`/`PART` lines on the IRC side. Their messages just appear as
  `PRIVMSG`s from a nick. Set `false` if you want each Discord author to
  visibly join the channel before speaking (BitlBee-style; flooded by
  default in busy channels).
- `state_path` — file the bridge writes channel bindings and nick
  assignments to. Created on first run. Survives restarts.
- `[[channels]]` — only consulted on the first run when there is no state
  file. After that the state file is authoritative; bind and unbind via the
  `&bridge` control channel at runtime.

---

## Running it

Foreground, for testing:

```
discord_rela /path/to/config.toml
```

If you don't pass a path it looks for `./config.toml`. Set
`RUST_LOG=discord_rela=debug` to watch the IRC protocol traffic and the
Discord events.

### As a systemd service on the Pi

Create `/etc/systemd/system/discord_rela.service`:

```ini
[Unit]
Description=Discord-IRC bridge
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
ExecStart=/usr/local/bin/discord_rela /etc/discord_rela/config.toml
WorkingDirectory=/etc/discord_rela
Restart=on-failure
RestartSec=5
User=discord_rela
Group=discord_rela

[Install]
WantedBy=multi-user.target
```

Then:

```
sudo useradd --system --home /etc/discord_rela discord_rela
sudo mkdir -p /etc/discord_rela
sudo cp config.toml /etc/discord_rela/
sudo chown -R discord_rela:discord_rela /etc/discord_rela
sudo chmod 600 /etc/discord_rela/config.toml
sudo systemctl daemon-reload
sudo systemctl enable --now discord_rela
sudo systemctl status discord_rela
journalctl -u discord_rela -f
```

The state file ends up in `/etc/discord_rela/state.toml` because that's the
working directory.

---

## Connecting your IRC client

The bridge speaks RFC 1459 over plain TCP. Most clients of any era will work
out of the box if you tell them:

- **Server:** the IP of the machine running the bridge
- **Port:** `6667` (or whatever you put in `bind`)
- **Password:** whatever you put in `[irc].password`, if anything
- **Nick:** anything you like
- **TLS / SSL:** off
- **SASL:** off
- **Encoding:** ASCII (the bridge transliterates to 7-bit ASCII outbound, so
  this is the safe pick)

On a DOS client you usually just put the IP in the server field, set the
port, and connect. There is nothing special about the protocol — the bridge
implements `PASS`, `NICK`, `USER`, `PING`, `PONG`, `JOIN`, `PART`, `PRIVMSG`,
`QUIT`, plus stub replies for `MODE`, `WHO`, `NAMES`, `WHOIS`, `LIST`,
`TOPIC`, `USERHOST`, `ISON`, `AWAY` so picky clients don't get confused.

---

## Using the bridge: the &bridge control channel

When you connect, the bridge force-joins you to a channel called `&bridge`.
There is one other "user" in there called `root`. To run a command, either
talk in `&bridge` or send a `PRIVMSG` to `root` — both work the same way.

`root`'s replies appear as messages in `&bridge`.

### Listing Discord channels

```
list
```

Prints every text channel in every server the bot is a member of, with an
index number:

```
  1. Programming Outpost / #general
  2. Programming Outpost / #rust
  3. Programming Outpost / #lounge
  4. Other Server       / #welcome
  (4 channels - use 'add <num> <#name>' to bind one)
```

The numbers are scoped to the most recent `list` call, so always run `list`
right before `add`.

### Binding a channel

```
add 3 #pojr
```

Binds the channel at index 3 to the IRC channel `#pojr`. The bridge
immediately force-joins your IRC client to `#pojr`, writes the binding to
`state.toml`, and from then on Discord messages in that channel relay to
`#pojr` and PRIVMSGs to `#pojr` relay back to Discord.

If you omit the `#`, the bridge prepends one for you. The IRC name is
arbitrary — it doesn't have to match the Discord channel name.

### Unbinding a channel

```
del #pojr
```

Removes the binding, parts the IRC client from `#pojr`, and updates the
state file.

### Other commands

```
channels    show currently bound channels
save        flush state to disk (it's also flushed on every change)
help        list commands
```

---

## Direct messages

DMs work both ways but with one constraint: the bridge has to know about a
Discord user before you can DM them.

### Inbound DMs

When a Discord user DMs the bot, the message arrives on your IRC client as a
normal `PRIVMSG <yournick> :...` from a nick the bridge picks for that user.
Most clients open a query window automatically. The nick is sanitized to
ASCII, made unique, and persisted in `state.toml` so it stays the same
across restarts.

### Outbound DMs

`PRIVMSG <theirnick> hello` — sent however your client expresses it,
typically `/msg <nick> hello` or `/query <nick>` followed by typing — relays
to a Discord DM. The bridge looks up `<theirnick>` in its persistent
nick→user-id map.

If you try to DM a nick the bridge has never seen, `root` replies in
`&bridge` with `unknown nick 'foo': can only DM users I have already seen`.
Workaround: get them to message you in any bridged channel first, or DM the
bot. After that the nick is in the map forever.

There's no command yet to look someone up by Discord username and start a
DM cold. That would need the privileged `GUILD_MEMBERS` intent and a search
command — easy to add if it turns out to matter.

---

## State persistence

The state file is plain TOML. You can hand-edit it if you want; the bridge
will reload it on next startup.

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

The bridge writes to this file whenever:

- A channel binding is added or removed
- A new Discord user is seen and gets a nick assignment
- The `save` command is run manually

The state file path comes from `state_path` in `config.toml` and is resolved
relative to the bridge's working directory. The systemd unit above sets
`WorkingDirectory=/etc/discord_rela`, so the file lives there.

---

## Troubleshooting

**The bridge connects to Discord but every message body is empty.**
You forgot to enable the **Message Content Intent** in the Discord developer
portal. Toggle it on, then restart the bridge.

**The bot is online but `list` says "(no channels found)".**
The bot isn't in any servers yet. Re-run the OAuth2 URL Generator step in the
Discord setup section and invite it to a server.

**`add 3 #foo` says "no channel #3 - run 'list' first".**
The numbering only persists until the next `list`. Run `list` again, then
`add` immediately after.

**My IRC client says "Password incorrect".**
You set `password` in `config.toml` but didn't tell the client. Most clients
have a "server password" field; some need `/pass` before connecting.

**My DOS client shows garbled characters.**
The bridge already transliterates to 7-bit ASCII, so you shouldn't see
high-bit characters. If you do, your client is interpreting something
otherwise — check that it's set to ASCII, not CP437 or similar.

**Messages from one channel are missing.**
That channel probably isn't bound. Run `channels` in `&bridge` to see what's
bound; run `list` and `add` to bind it.

**The bridge crashes on startup with a TOML parse error.**
Your `config.toml` or `state.toml` is malformed. The error message will
include a line number.

**Cross build fails on `ring`.**
If you're cross-compiling outside the provided GitHub workflow, make sure
you're using `cross` rather than plain `cargo build --target ...`. `cross`
ships toolchains for ARM in its Docker images; bare cargo expects you to
have the right linker installed yourself.

---

## Limitations

By design, things the bridge does not do:

- **Multiple IRC clients.** One connection at a time. A second connection
  has to wait for the first to drop.
- **TLS.** Plaintext only — the whole point is to be 286-friendly.
- **Threads.** Discord threads are ignored.
- **Reactions.** Not relayed.
- **Edits and deletes.** A message that gets edited or deleted on Discord
  after relay is not updated on IRC. The original line stays.
- **Cold-start DMs to never-seen users.** See the DM section above.
- **Voice / video.** No.
- **Discord-side message formatting.** The bridge doesn't render Markdown,
  custom emoji, or `@mentions` to anything fancier than the underlying text.

These are deliberate omissions to keep the protocol surface small. If any of
them turn out to matter, they're additive changes.

---

## Layout

```
discord_rela/
├── Cargo.toml
├── config.example.toml
├── README.md
├── .github/workflows/build.yml     # cross-platform CI
└── src/
    ├── main.rs        # entry point: load config + state, spawn halves
    ├── config.rs      # config TOML schema
    ├── state.rs       # persistent state TOML schema (channels + nicks)
    ├── bridge.rs      # message types between the two halves
    ├── sanitize.rs    # ASCII transliteration, nick cleanup, line wrapping
    ├── irc.rs         # single-client RFC 1459 server + control channel
    └── discord.rs     # serenity client + DM + command dispatcher
```
