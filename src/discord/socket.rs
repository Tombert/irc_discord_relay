use anyhow::{anyhow, Result};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, Mutex};
use tracing::{debug, info, warn};

/// A pending command awaiting an `event: send_ok | channel_list | error`
/// reply from the Node service. Replies are matched in FIFO order.
struct Pending {
    /// What `op` we sent — used to sanity-check the matching reply.
    op: &'static str,
    tx: oneshot::Sender<Result<Value>>,
}

/// Unix-socket client for the Node service. One instance per process,
/// shared via Arc. Sends commands serially; reads run on a dedicated task.
pub struct DiscordSocket {
    socket_path: PathBuf,
    inner: Mutex<Inner>,
}

struct Inner {
    writer: Option<tokio::net::unix::OwnedWriteHalf>,
    pending: VecDeque<Pending>,
}

impl DiscordSocket {
    /// Create the client and spawn a connection-management task that keeps
    /// the connection alive and pushes async events into `events_tx`.
    pub async fn connect(
        socket_path: PathBuf,
        events_tx: mpsc::Sender<Value>,
    ) -> Arc<Self> {
        let me = Arc::new(Self {
            socket_path: socket_path.clone(),
            inner: Mutex::new(Inner {
                writer: None,
                pending: VecDeque::new(),
            }),
        });

        let me_clone = me.clone();
        tokio::spawn(async move {
            me_clone.run_connection_loop(events_tx).await;
        });

        me
    }

    async fn run_connection_loop(self: Arc<Self>, events_tx: mpsc::Sender<Value>) {
        let mut backoff = 1u64;
        loop {
            info!("connecting to node service at {}", self.socket_path.display());
            match UnixStream::connect(&self.socket_path).await {
                Ok(stream) => {
                    info!("connected to node service");
                    backoff = 1;
                    self.handle_session(stream, &events_tx).await;
                    info!("node service disconnected");
                }
                Err(e) => {
                    warn!("could not connect to node service: {}", e);
                }
            }
            // Fail any pending commands
            {
                let mut inner = self.inner.lock().await;
                inner.writer = None;
                while let Some(p) = inner.pending.pop_front() {
                    let _ = p.tx.send(Err(anyhow!("node service disconnected")));
                }
            }
            tokio::time::sleep(Duration::from_secs(backoff)).await;
            backoff = (backoff * 2).min(30);
        }
    }

    async fn handle_session(&self, stream: UnixStream, events_tx: &mpsc::Sender<Value>) {
        let (read_half, write_half) = stream.into_split();
        {
            let mut inner = self.inner.lock().await;
            inner.writer = Some(write_half);
        }

        let mut reader = BufReader::new(read_half);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) => return, // EOF
                Ok(_) => {}
                Err(e) => {
                    warn!("read error: {}", e);
                    return;
                }
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let value: Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(e) => {
                    warn!("bad JSON from node ({}): {}", e, trimmed);
                    continue;
                }
            };
            self.dispatch_incoming(value, events_tx).await;
        }
    }

    async fn dispatch_incoming(&self, value: Value, events_tx: &mpsc::Sender<Value>) {
        let event = value.get("event").and_then(|v| v.as_str()).unwrap_or("");
        match event {
            // Synchronous responses to commands the bridge sent.
            "send_ok" | "channel_list" | "pong" => {
                let mut inner = self.inner.lock().await;
                if let Some(p) = inner.pending.pop_front() {
                    debug!("matched response '{}' to pending '{}'", event, p.op);
                    let _ = p.tx.send(Ok(value));
                } else {
                    warn!("response '{}' with no pending command", event);
                }
            }
            "error" => {
                // Errors may be replies to a command or unsolicited.
                // We treat them as command replies if there's something pending.
                let mut inner = self.inner.lock().await;
                if let Some(p) = inner.pending.pop_front() {
                    let msg = value
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("(no message)")
                        .to_string();
                    let _ = p.tx.send(Err(anyhow!("node error: {}", msg)));
                } else {
                    warn!("unsolicited error from node: {}", value);
                }
            }
            // Asynchronous push events from Discord.
            _ => {
                let _ = events_tx.send(value).await;
            }
        }
    }

    /// Send a command and wait for its response. Caller passes a JSON-encoded
    /// command body and the static `op` name (for diagnostics and tracking).
    pub async fn request(&self, op: &'static str, body: Value) -> Result<Value> {
        let (tx, rx) = oneshot::channel();
        let line = format!("{}\n", body);

        {
            let mut inner = self.inner.lock().await;
            let writer = inner
                .writer
                .as_mut()
                .ok_or_else(|| anyhow!("not connected to node service"))?;
            writer.write_all(line.as_bytes()).await?;
            inner.pending.push_back(Pending { op, tx });
        }

        // Wait at most 30 seconds for a response.
        match tokio::time::timeout(Duration::from_secs(30), rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(anyhow!("response channel cancelled")),
            Err(_) => Err(anyhow!("timed out waiting for response to {}", op)),
        }
    }
}
