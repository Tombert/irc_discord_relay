mod socket;

use crate::bridge::{FromIrc, ToIrc};
use crate::config::DiscordConfig;
use crate::sanitize::nick_clean;
use crate::state::State;
use anyhow::Result;
use serde_json::{json, Value};
use socket::DiscordSocket;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};
use tracing::{info, warn};

#[derive(Default)]
pub(crate) struct Mapping {
    /// IRC channel name -> Discord channel id (string).
    pub irc_to_discord: HashMap<String, String>,
    pub discord_to_irc: HashMap<String, String>,
    pub user_to_nick: HashMap<String, String>,
    pub nick_to_user: HashMap<String, String>,
    pub used_nicks: HashSet<String>,
    /// Last `list` output: (channel_id, guild_name, channel_name).
    pub last_listing: Vec<(String, String, String)>,
    pub state: State,
    pub self_id: Option<String>,
}

impl Mapping {
    fn assign_nick(&mut self, user_id: &str, name: &str) -> String {
        if let Some(n) = self.user_to_nick.get(user_id) {
            return n.clone();
        }
        let base = nick_clean(name);
        let mut candidate = base.clone();
        let mut suffix: u32 = 1;
        while self.used_nicks.contains(&candidate) {
            suffix += 1;
            let suffix_str = suffix.to_string();
            let trim_to = base.len().min(16usize.saturating_sub(suffix_str.len()));
            candidate = format!("{}{}", &base[..trim_to], suffix_str);
        }
        self.used_nicks.insert(candidate.clone());
        self.user_to_nick.insert(user_id.to_string(), candidate.clone());
        self.nick_to_user.insert(candidate.clone(), user_id.to_string());
        if let Ok(uid_num) = user_id.parse::<u64>() {
            self.state.record_nick(uid_num, candidate.clone());
            if let Err(e) = self.state.save() {
                warn!("failed to save state after nick assign: {}", e);
            }
        }
        candidate
    }

    fn add_channel_binding(&mut self, channel_id: String, irc_name: String) {
        if let Some(old_irc) = self.discord_to_irc.remove(&channel_id) {
            self.irc_to_discord.remove(&old_irc);
        }
        if let Some(old_cid) = self.irc_to_discord.remove(&irc_name) {
            self.discord_to_irc.remove(&old_cid);
        }
        self.irc_to_discord
            .insert(irc_name.clone(), channel_id.clone());
        self.discord_to_irc.insert(channel_id.clone(), irc_name.clone());
        if let Ok(cid_num) = channel_id.parse::<u64>() {
            self.state.add_channel(cid_num, irc_name);
            if let Err(e) = self.state.save() {
                warn!("failed to save state after add: {}", e);
            }
        }
    }

    fn remove_channel_binding(&mut self, irc_name: &str) -> Option<String> {
        let cid = self.irc_to_discord.remove(irc_name)?;
        self.discord_to_irc.remove(&cid);
        self.state.remove_channel_by_irc(irc_name);
        if let Err(e) = self.state.save() {
            warn!("failed to save state after remove: {}", e);
        }
        Some(cid)
    }
}

pub async fn run(
    cfg: DiscordConfig,
    state: State,
    to_irc_tx: mpsc::Sender<ToIrc>,
    from_irc_rx: mpsc::Receiver<FromIrc>,
) -> Result<()> {
    let mapping = Arc::new(Mutex::new(Mapping::default()));
    {
        let mut m = mapping.lock().await;
        for cb in &state.channels {
            m.irc_to_discord
                .insert(cb.irc_name.clone(), cb.discord_id.to_string());
            m.discord_to_irc
                .insert(cb.discord_id.to_string(), cb.irc_name.clone());
        }
        for (uid_str, nick) in &state.nicks {
            m.user_to_nick.insert(uid_str.clone(), nick.clone());
            m.nick_to_user.insert(nick.clone(), uid_str.clone());
            m.used_nicks.insert(nick.clone());
        }
        m.state = state;
    }

    // Channel for async events pushed by the Node service (READY, MESSAGE_CREATE).
    let (events_tx, events_rx) = mpsc::channel::<Value>(256);

    let socket_path: PathBuf = cfg.socket_path.into();
    let sock = DiscordSocket::connect(socket_path, events_tx).await;

    let event_handle = {
        let mapping = mapping.clone();
        let to_irc_tx = to_irc_tx.clone();
        tokio::spawn(async move {
            handle_events(events_rx, mapping, to_irc_tx).await;
        })
    };

    let forward_handle = {
        let mapping = mapping.clone();
        let to_irc_tx = to_irc_tx.clone();
        let sock = sock.clone();
        tokio::spawn(async move {
            forward_irc_to_discord(mapping, sock, from_irc_rx, to_irc_tx).await;
        })
    };

    let _ = tokio::join!(event_handle, forward_handle);
    Ok(())
}

async fn handle_events(
    mut events_rx: mpsc::Receiver<Value>,
    mapping: Arc<Mutex<Mapping>>,
    to_irc_tx: mpsc::Sender<ToIrc>,
) {
    while let Some(value) = events_rx.recv().await {
        let event = value.get("event").and_then(|v| v.as_str()).unwrap_or("");
        match event {
            "ready" => {
                let self_id = value
                    .get("self_id")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let username = value
                    .get("username")
                    .and_then(|v| v.as_str())
                    .unwrap_or("?");
                info!("discord ready as {} ({})", username, self_id.as_deref().unwrap_or("?"));
                if let Some(id) = self_id {
                    let mut m = mapping.lock().await;
                    m.self_id = Some(id);
                }
            }
            "message" => {
                handle_message_event(value, &mapping, &to_irc_tx).await;
            }
            other => {
                tracing::debug!("unhandled event from node: {}", other);
            }
        }
    }
}

async fn handle_message_event(
    v: Value,
    mapping: &Arc<Mutex<Mapping>>,
    to_irc_tx: &mpsc::Sender<ToIrc>,
) {
    let channel_id = match v.get("channel_id").and_then(|s| s.as_str()) {
        Some(s) => s.to_string(),
        None => return,
    };
    let author_id = match v.get("author_id").and_then(|s| s.as_str()) {
        Some(s) => s.to_string(),
        None => return,
    };
    let author_name = v
        .get("author_name")
        .and_then(|s| s.as_str())
        .unwrap_or("?")
        .to_string();
    let content = v
        .get("content")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string();
    let is_dm = v.get("is_dm").and_then(|b| b.as_bool()).unwrap_or(false);
    let attachments: Vec<String> = v
        .get("attachments")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let mut text = content;
    for url in attachments {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&url);
    }
    if text.is_empty() {
        return;
    }

    // Skip our own echoes (Node should already filter, but defence in depth).
    {
        let m = mapping.lock().await;
        if let Some(self_id) = &m.self_id {
            if author_id == *self_id {
                return;
            }
        }
    }

    let nick = {
        let mut m = mapping.lock().await;
        m.assign_nick(&author_id, &author_name)
    };

    if is_dm {
        let _ = to_irc_tx
            .send(ToIrc::DirectMessage {
                from_nick: nick,
                text,
            })
            .await;
    } else {
        let irc_chan = {
            let m = mapping.lock().await;
            match m.discord_to_irc.get(&channel_id) {
                Some(c) => c.clone(),
                None => return,
            }
        };
        let _ = to_irc_tx
            .send(ToIrc::ChannelMessage {
                channel: irc_chan,
                from_nick: nick,
                text,
            })
            .await;
    }
}

async fn forward_irc_to_discord(
    mapping: Arc<Mutex<Mapping>>,
    sock: Arc<DiscordSocket>,
    mut from_irc_rx: mpsc::Receiver<FromIrc>,
    to_irc_tx: mpsc::Sender<ToIrc>,
) {
    while let Some(msg) = from_irc_rx.recv().await {
        match msg {
            FromIrc::ChannelMessage { channel, text } => {
                let cid = {
                    let m = mapping.lock().await;
                    match m.irc_to_discord.get(&channel).cloned() {
                        Some(c) => c,
                        None => continue,
                    }
                };
                let body = json!({
                    "op": "send_message",
                    "channel_id": cid,
                    "content": text,
                });
                if let Err(e) = sock.request("send_message", body).await {
                    warn!("send_message failed: {}", e);
                    let _ = to_irc_tx
                        .send(ToIrc::Control {
                            lines: vec![format!("send to {} failed: {}", channel, e)],
                        })
                        .await;
                }
            }
            FromIrc::DirectMessage { nick, text } => {
                let uid = {
                    let m = mapping.lock().await;
                    m.nick_to_user.get(&nick).cloned()
                };
                let Some(uid) = uid else {
                    let _ = to_irc_tx
                        .send(ToIrc::Control {
                            lines: vec![format!(
                                "unknown nick '{}': can only DM users I have already seen",
                                nick
                            )],
                        })
                        .await;
                    continue;
                };
                let body = json!({
                    "op": "send_dm",
                    "user_id": uid,
                    "content": text,
                });
                if let Err(e) = sock.request("send_dm", body).await {
                    warn!("send_dm failed: {}", e);
                    let _ = to_irc_tx
                        .send(ToIrc::Control {
                            lines: vec![format!("dm to {} failed: {}", nick, e)],
                        })
                        .await;
                }
            }
            FromIrc::Command { text } => {
                let lines = process_command(&mapping, &sock, &to_irc_tx, &text).await;
                if !lines.is_empty() {
                    let _ = to_irc_tx.send(ToIrc::Control { lines }).await;
                }
            }
            FromIrc::Join { channel } => {
                info!("IRC client joined {}", channel);
            }
            FromIrc::ClientConnected => {
                info!("IRC client connected, syncing bound channels");
                let bindings: Vec<String> = {
                    let m = mapping.lock().await;
                    m.irc_to_discord.keys().cloned().collect()
                };
                for chan in bindings {
                    let _ = to_irc_tx.send(ToIrc::ForceJoin { channel: chan }).await;
                }
            }
            FromIrc::Disconnect => {
                info!("IRC client disconnected");
            }
        }
    }
}

// ---------- commands ----------

async fn process_command(
    mapping: &Arc<Mutex<Mapping>>,
    sock: &Arc<DiscordSocket>,
    to_irc_tx: &mpsc::Sender<ToIrc>,
    cmd: &str,
) -> Vec<String> {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    let head = parts.first().map(|s| s.to_lowercase());
    match head.as_deref() {
        None => help_text(),
        Some("help") | Some("?") => help_text(),
        Some("list") | Some("ls") => list_command(mapping, sock).await,
        Some("add") => add_command(mapping, to_irc_tx, &parts).await,
        Some("del") | Some("remove") | Some("rm") => del_command(mapping, to_irc_tx, &parts).await,
        Some("channels") | Some("show") => channels_command(mapping).await,
        Some("save") => save_command(mapping).await,
        Some(other) => vec![
            format!("unknown command: {}", other),
            "type 'help' for the command list".into(),
        ],
    }
}

fn help_text() -> Vec<String> {
    vec![
        "commands:".into(),
        "  list                  list all Discord channels with index numbers".into(),
        "  add <num> <#name>     bind numbered channel to an IRC channel name".into(),
        "  del <#name>           unbind an IRC channel".into(),
        "  channels              show currently bound channels".into(),
        "  save                  save state to disk".into(),
        "  help                  this help".into(),
        "DMs: any PRIVMSG to a known nick is sent as a Discord DM.".into(),
    ]
}

async fn list_command(mapping: &Arc<Mutex<Mapping>>, sock: &Arc<DiscordSocket>) -> Vec<String> {
    let body = json!({ "op": "list_channels" });
    let resp = match sock.request("list_channels", body).await {
        Ok(v) => v,
        Err(e) => return vec![format!("list failed: {}", e)],
    };

    let channels = match resp.get("channels").and_then(|c| c.as_array()) {
        Some(arr) => arr,
        None => return vec!["list returned no channels field".into()],
    };

    let mut out = Vec::new();
    let mut listing: Vec<(String, String, String)> = Vec::new();
    for (i, ch) in channels.iter().enumerate() {
        let id = ch.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let guild_name = ch.get("guild_name").and_then(|v| v.as_str()).unwrap_or("?");
        let name = ch.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        out.push(format!("{:>3}. {} / #{}", i + 1, guild_name, name));
        listing.push((id.to_string(), guild_name.to_string(), name.to_string()));
    }

    if listing.is_empty() {
        out.push("(no channels found)".into());
    } else {
        out.push(format!(
            "({} channels - use 'add <num> <#name>' to bind one)",
            listing.len()
        ));
    }

    {
        let mut m = mapping.lock().await;
        m.last_listing = listing;
    }

    out
}

async fn add_command(
    mapping: &Arc<Mutex<Mapping>>,
    to_irc_tx: &mpsc::Sender<ToIrc>,
    parts: &[&str],
) -> Vec<String> {
    if parts.len() < 3 {
        return vec!["usage: add <num> <#name>".into()];
    }
    let Ok(num) = parts[1].parse::<usize>() else {
        return vec![format!("'{}' is not a number", parts[1])];
    };
    let mut name = parts[2].to_string();
    if !name.starts_with('#') && !name.starts_with('&') {
        name.insert(0, '#');
    }

    let resolved = {
        let m = mapping.lock().await;
        let Some(idx) = num.checked_sub(1) else {
            return vec!["number must be >= 1".into()];
        };
        m.last_listing.get(idx).cloned()
    };
    let Some((cid, guild_name, ch_name)) = resolved else {
        return vec![format!("no channel #{} - run 'list' first", num)];
    };

    {
        let mut m = mapping.lock().await;
        m.add_channel_binding(cid, name.clone());
    }

    let _ = to_irc_tx
        .send(ToIrc::ForceJoin {
            channel: name.clone(),
        })
        .await;

    vec![format!("bound {} -> {} / #{}", name, guild_name, ch_name)]
}

async fn del_command(
    mapping: &Arc<Mutex<Mapping>>,
    to_irc_tx: &mpsc::Sender<ToIrc>,
    parts: &[&str],
) -> Vec<String> {
    if parts.len() < 2 {
        return vec!["usage: del <#name>".into()];
    }
    let mut name = parts[1].to_string();
    if !name.starts_with('#') && !name.starts_with('&') {
        name.insert(0, '#');
    }
    let removed = {
        let mut m = mapping.lock().await;
        m.remove_channel_binding(&name)
    };
    if removed.is_some() {
        let _ = to_irc_tx
            .send(ToIrc::ForcePart {
                channel: name.clone(),
            })
            .await;
        vec![format!("unbound {}", name)]
    } else {
        vec![format!("{} is not bound", name)]
    }
}

async fn channels_command(mapping: &Arc<Mutex<Mapping>>) -> Vec<String> {
    let m = mapping.lock().await;
    if m.irc_to_discord.is_empty() {
        return vec!["no channels bound".into()];
    }
    let mut out = vec!["bound channels:".into()];
    let mut entries: Vec<(&String, &String)> = m.irc_to_discord.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    for (irc, cid) in entries {
        out.push(format!("  {} -> {}", irc, cid));
    }
    out
}

async fn save_command(mapping: &Arc<Mutex<Mapping>>) -> Vec<String> {
    let m = mapping.lock().await;
    match m.state.save() {
        Ok(()) => vec![format!("saved to {}", m.state.path.display())],
        Err(e) => vec![format!("save failed: {}", e)],
    }
}
