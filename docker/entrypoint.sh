#!/bin/bash
# Container entrypoint. Starts the Node browser service in the background,
# waits for its Unix socket, then starts the Rust IRC bridge. Owns both as
# children, forwards signals, and exits when either child dies. tini (PID 1)
# handles zombie reaping.

set -uo pipefail

CONFIG="${DISCORD_RELA_CONFIG:-/data/config.toml}"
SOCKET="${DISCORD_RELA_SOCKET:-/tmp/discord_rela.sock}"
PROFILE="${DISCORD_RELA_PROFILE:-/data/chrome-profile}"

if [[ ! -f "$CONFIG" ]]; then
    echo "[entrypoint] $CONFIG not found"
    echo "[entrypoint] mount your config at /data/config.toml or set DISCORD_RELA_CONFIG"
    exit 1
fi

if [[ ! -d "$PROFILE" ]] || [[ -z "$(ls -A "$PROFILE" 2>/dev/null || true)" ]]; then
    echo "[entrypoint] WARNING: chrome profile at $PROFILE is empty"
    echo "[entrypoint] discord will not be logged in until you bake a profile"
    echo "[entrypoint] (see README -> 'First-time login' for the helper script)"
fi

# Clear any stale socket from an unclean previous shutdown.
rm -f "$SOCKET"

NODE_PID=0
RUST_PID=0

cleanup() {
    echo "[entrypoint] shutting down children"
    if [[ "$RUST_PID" -ne 0 ]]; then
        kill -TERM "$RUST_PID" 2>/dev/null || true
    fi
    if [[ "$NODE_PID" -ne 0 ]]; then
        kill -TERM "$NODE_PID" 2>/dev/null || true
    fi
    # Give them a moment to exit cleanly, then SIGKILL.
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        if ! kill -0 "$RUST_PID" 2>/dev/null && ! kill -0 "$NODE_PID" 2>/dev/null; then
            break
        fi
        sleep 0.5
    done
    kill -KILL "$RUST_PID" 2>/dev/null || true
    kill -KILL "$NODE_PID" 2>/dev/null || true
    exit 0
}
trap cleanup TERM INT

# Start the Node browser service.
echo "[entrypoint] starting node browser service"
cd /app/discord_rela_browser
node index.js --profile "$PROFILE" --socket "$SOCKET" &
NODE_PID=$!

# Wait for the socket to appear. Up to 30 seconds.
for i in $(seq 1 60); do
    if [[ -S "$SOCKET" ]]; then
        echo "[entrypoint] socket ready after $((i * 5))00ms"
        break
    fi
    if ! kill -0 "$NODE_PID" 2>/dev/null; then
        echo "[entrypoint] node service died before creating socket"
        wait "$NODE_PID" 2>/dev/null || true
        exit 1
    fi
    sleep 0.5
done

if [[ ! -S "$SOCKET" ]]; then
    echo "[entrypoint] socket never appeared, killing node and giving up"
    kill -TERM "$NODE_PID" 2>/dev/null || true
    wait "$NODE_PID" 2>/dev/null || true
    exit 1
fi

# Start the Rust IRC bridge.
echo "[entrypoint] starting rust bridge"
cd /data
/usr/local/bin/discord_rela "$CONFIG" &
RUST_PID=$!

# Block until either child exits.
wait -n "$NODE_PID" "$RUST_PID"
EXITED=$?
echo "[entrypoint] a child exited with status $EXITED, tearing down the other"
cleanup
