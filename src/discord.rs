use crate::bridge::{FromIrc, ToIrc};
use crate::config::DiscordConfig;
use crate::sanitize::nick_clean;
use crate::state::State;
use anyhow::Result;
use serenity::all::{
    ChannelId, ChannelType, GatewayIntents, GuildChannel, Http, Message, Ready, UserId,
};
use serenity::async_trait;
use serenity::client::{Client, Context, EventHandler};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};
use tracing::{error, info, warn};

#[derive(Default)]
struct Mapping {
    irc_to_discord: HashMap<String, ChannelId>,
    discord_to_irc: HashMap<ChannelId, String>,
    user_to_nick: HashMap<u64, String>,
    nick_to_user: HashMap<String, u64>,
    used_nicks: HashSet<String>,
    http: Option<Arc<Http>>,
    /// Last `list` output, used to resolve `add <num>` to a channel id.
    last_listing: Vec<(ChannelId, String, String)>,
    state: State,
}

impl Mapping {
    fn assign_nick(&mut self, user_id: u64, name: &str) -> String {
        if let Some(n) = self.user_to_nick.get(&user_id) {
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
        self.user_to_nick.insert(user_id, candidate.clone());
        self.nick_to_user.insert(candidate.clone(), user_id);
        self.state.record_nick(user_id, candidate.clone());
        if let Err(e) = self.state.save() {
            warn!("failed to save state after nick assign: {}", e);
        }
        candidate
    }

    fn add_channel_binding(&mut self, discord_id: u64, irc_name: String) {
        let cid = ChannelId::new(discord_id);
        if let Some(old_irc) = self.discord_to_irc.remove(&cid) {
            self.irc_to_discord.remove(&old_irc);
        }
        if let Some(old_cid) = self.irc_to_discord.remove(&irc_name) {
            self.discord_to_irc.remove(&old_cid);
        }
        self.irc_to_discord.insert(irc_name.clone(), cid);
        self.discord_to_irc.insert(cid, irc_name.clone());
        self.state.add_channel(discord_id, irc_name);
        if let Err(e) = self.state.save() {
            warn!("failed to save state after add: {}", e);
        }
    }

    fn remove_channel_binding(&mut self, irc_name: &str) -> Option<ChannelId> {
        let cid = self.irc_to_discord.remove(irc_name)?;
        self.discord_to_irc.remove(&cid);
        self.state.remove_channel_by_irc(irc_name);
        if let Err(e) = self.state.save() {
            warn!("failed to save state after remove: {}", e);
        }
        Some(cid)
    }
}

struct Handler {
    mapping: Arc<Mutex<Mapping>>,
    to_irc_tx: mpsc::Sender<ToIrc>,
}

#[async_trait]
impl EventHandler for Handler {
    async fn ready(&self, ctx: Context, ready: Ready) {
        info!("discord ready as {}", ready.user.name);
        let mut m = self.mapping.lock().await;
        m.http = Some(ctx.http.clone());
    }

    async fn message(&self, _ctx: Context, msg: Message) {
        if msg.author.bot {
            return;
        }

        let display_name = msg
            .author
            .global_name
            .clone()
            .unwrap_or_else(|| msg.author.name.clone());

        let mut text = msg.content.clone();
        for att in &msg.attachments {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&att.url);
        }
        if text.is_empty() {
            return;
        }

        let is_dm = msg.guild_id.is_none();

        let nick = {
            let mut m = self.mapping.lock().await;
            m.assign_nick(msg.author.id.get(), &display_name)
        };

        if is_dm {
            let _ = self
                .to_irc_tx
                .send(ToIrc::DirectMessage {
                    from_nick: nick,
                    text,
                })
                .await;
        } else {
            let irc_chan = {
                let m = self.mapping.lock().await;
                match m.discord_to_irc.get(&msg.channel_id) {
                    Some(c) => c.clone(),
                    None => return,
                }
            };
            let _ = self
                .to_irc_tx
                .send(ToIrc::ChannelMessage {
                    channel: irc_chan,
                    from_nick: nick,
                    text,
                })
                .await;
        }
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
            let cid = ChannelId::new(cb.discord_id);
            m.irc_to_discord.insert(cb.irc_name.clone(), cid);
            m.discord_to_irc.insert(cid, cb.irc_name.clone());
        }
        for (uid_str, nick) in &state.nicks {
            if let Ok(uid) = uid_str.parse::<u64>() {
                m.user_to_nick.insert(uid, nick.clone());
                m.nick_to_user.insert(nick.clone(), uid);
                m.used_nicks.insert(nick.clone());
            }
        }
        m.state = state;
    }

    let handler = Handler {
        mapping: mapping.clone(),
        to_irc_tx: to_irc_tx.clone(),
    };

    let intents = GatewayIntents::GUILDS
        | GatewayIntents::GUILD_MESSAGES
        | GatewayIntents::MESSAGE_CONTENT
        | GatewayIntents::DIRECT_MESSAGES;

    let mut client = Client::builder(&cfg.token, intents)
        .event_handler(handler)
        .await?;

    let mapping_for_forwarder = mapping.clone();
    let to_irc_for_forwarder = to_irc_tx.clone();
    let from_irc_handle = tokio::spawn(async move {
        forward_irc_to_discord(mapping_for_forwarder, from_irc_rx, to_irc_for_forwarder).await;
    });

    if let Err(e) = client.start().await {
        error!("discord client error: {}", e);
    }
    let _ = from_irc_handle.await;
    Ok(())
}

async fn forward_irc_to_discord(
    mapping: Arc<Mutex<Mapping>>,
    mut from_irc_rx: mpsc::Receiver<FromIrc>,
    to_irc_tx: mpsc::Sender<ToIrc>,
) {
    while let Some(msg) = from_irc_rx.recv().await {
        match msg {
            FromIrc::ChannelMessage { channel, text } => {
                let (cid, http) = {
                    let m = mapping.lock().await;
                    let Some(cid) = m.irc_to_discord.get(&channel).copied() else {
                        continue;
                    };
                    let Some(http) = m.http.clone() else {
                        continue;
                    };
                    (cid, http)
                };
                if let Err(e) = cid.say(&http, text).await {
                    warn!("failed to send to discord: {}", e);
                }
            }
            FromIrc::DirectMessage { nick, text } => {
                let (uid_opt, http_opt) = {
                    let m = mapping.lock().await;
                    (
                        m.nick_to_user.get(&nick).copied(),
                        m.http.clone(),
                    )
                };
                let Some(uid) = uid_opt else {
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
                let Some(http) = http_opt else {
                    continue;
                };
                let user = UserId::new(uid);
                match user.create_dm_channel(http.as_ref()).await {
                    Ok(dm) => {
                        if let Err(e) = dm.id.say(&http, text).await {
                            warn!("dm send failed: {}", e);
                            let _ = to_irc_tx
                                .send(ToIrc::Control {
                                    lines: vec![format!("dm send to {} failed: {}", nick, e)],
                                })
                                .await;
                        }
                    }
                    Err(e) => {
                        warn!("create_dm failed: {}", e);
                        let _ = to_irc_tx
                            .send(ToIrc::Control {
                                lines: vec![format!("could not open dm with {}: {}", nick, e)],
                            })
                            .await;
                    }
                }
            }
            FromIrc::Command { text } => {
                let lines = process_command(&mapping, &to_irc_tx, &text).await;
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
    to_irc_tx: &mpsc::Sender<ToIrc>,
    cmd: &str,
) -> Vec<String> {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    let head = parts.first().map(|s| s.to_lowercase());
    match head.as_deref() {
        None => help_text(),
        Some("help") | Some("?") => help_text(),
        Some("list") | Some("ls") => list_command(mapping).await,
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

async fn list_command(mapping: &Arc<Mutex<Mapping>>) -> Vec<String> {
    let http = {
        let m = mapping.lock().await;
        match m.http.clone() {
            Some(h) => h,
            None => return vec!["discord not ready yet".into()],
        }
    };

    let guilds = match http.get_guilds(None, None).await {
        Ok(g) => g,
        Err(e) => return vec![format!("failed to list guilds: {}", e)],
    };

    let mut out = Vec::new();
    let mut listing: Vec<(ChannelId, String, String)> = Vec::new();
    let mut idx = 1usize;

    for g in guilds {
        let channels = match http.get_channels(g.id).await {
            Ok(c) => c,
            Err(e) => {
                out.push(format!("could not list {}: {}", g.name, e));
                continue;
            }
        };
        let mut text_channels: Vec<GuildChannel> = channels
            .into_iter()
            .filter(|c| matches!(c.kind, ChannelType::Text | ChannelType::News))
            .collect();
        text_channels.sort_by_key(|c| c.position);
        for ch in text_channels {
            out.push(format!("{:>3}. {} / #{}", idx, g.name, ch.name));
            listing.push((ch.id, g.name.clone(), ch.name.clone()));
            idx += 1;
        }
    }

    if listing.is_empty() {
        out.push("(no channels found - is the bot in any guilds?)".into());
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
        m.add_channel_binding(cid.get(), name.clone());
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
    let mut entries: Vec<(&String, &ChannelId)> = m.irc_to_discord.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    for (irc, cid) in entries {
        out.push(format!("  {} -> {}", irc, cid.get()));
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
