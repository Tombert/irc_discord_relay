use crate::bridge::{FromIrc, ToIrc};
use crate::config::IrcConfig;
use crate::sanitize::{ascii_clean, split_lines};
use anyhow::{anyhow, Result};
use std::collections::{HashMap, HashSet};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

const MAX_LINE: usize = 400;
const CONTROL_CHANNEL: &str = "&bridge";
const CONTROL_USER: &str = "root";

pub async fn run(
    cfg: IrcConfig,
    mut to_irc_rx: mpsc::Receiver<ToIrc>,
    from_irc_tx: mpsc::Sender<FromIrc>,
) -> Result<()> {
    let listener = TcpListener::bind(&cfg.bind).await?;
    info!("IRC server listening on {}", cfg.bind);

    loop {
        let (socket, addr) = listener.accept().await?;
        info!("client connected from {}", addr);

        match handle_client(socket, &cfg, &mut to_irc_rx, &from_irc_tx).await {
            Ok(()) => info!("client disconnected"),
            Err(e) => warn!("client session ended: {}", e),
        }
        let _ = from_irc_tx.send(FromIrc::Disconnect).await;
    }
}

struct Session {
    server_name: String,
    motd: String,
    expected_pass: Option<String>,
    given_pass: Option<String>,
    nick: String,
    user: String,
    realname: String,
    registered: bool,
    hide_joins: bool,
    joined_channels: HashSet<String>,
    spoofed_joins: HashMap<String, HashSet<String>>,
}

impl Session {
    fn new(cfg: &IrcConfig) -> Self {
        Self {
            server_name: cfg.server_name.clone(),
            motd: cfg.motd.clone(),
            expected_pass: cfg.password.clone(),
            given_pass: None,
            nick: String::new(),
            user: String::new(),
            realname: String::new(),
            registered: false,
            hide_joins: cfg.hide_joins,
            joined_channels: HashSet::new(),
            spoofed_joins: HashMap::new(),
        }
    }
}

async fn handle_client(
    socket: TcpStream,
    cfg: &IrcConfig,
    to_irc_rx: &mut mpsc::Receiver<ToIrc>,
    from_irc_tx: &mpsc::Sender<FromIrc>,
) -> Result<()> {
    let (reader, mut writer) = socket.into_split();
    let mut reader = BufReader::new(reader);
    let mut session = Session::new(cfg);
    let mut line_buf = String::new();

    loop {
        tokio::select! {
            res = reader.read_line(&mut line_buf) => {
                let n = res?;
                if n == 0 {
                    return Ok(());
                }
                let line = line_buf.trim_end_matches(['\r', '\n']).to_string();
                line_buf.clear();
                if let Err(e) = handle_command(&line, &mut session, &mut writer, from_irc_tx).await {
                    warn!("command error ({}): {}", line, e);
                    return Ok(());
                }
            }
            Some(msg) = to_irc_rx.recv() => {
                if !session.registered { continue; }
                if let Err(e) = handle_to_irc(msg, &mut session, &mut writer).await {
                    warn!("write error: {}", e);
                    return Ok(());
                }
            }
        }
    }
}

async fn send(writer: &mut OwnedWriteHalf, line: &str) -> Result<()> {
    debug!("-> {}", line);
    writer.write_all(line.as_bytes()).await?;
    writer.write_all(b"\r\n").await?;
    Ok(())
}

fn parse_line(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let mut rest: &str = line;
    if rest.starts_with(':') {
        let sp = rest.find(' ')?;
        rest = rest[sp + 1..].trim_start();
    }
    let cmd_end = rest.find(' ').unwrap_or(rest.len());
    let cmd = rest[..cmd_end].to_uppercase();
    rest = rest[cmd_end..].trim_start();

    let mut args = Vec::new();
    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix(':') {
            args.push(stripped.to_string());
            break;
        }
        let end = rest.find(' ').unwrap_or(rest.len());
        args.push(rest[..end].to_string());
        rest = rest[end..].trim_start();
    }
    Some((cmd, args))
}

async fn handle_command(
    line: &str,
    session: &mut Session,
    writer: &mut OwnedWriteHalf,
    from_irc_tx: &mpsc::Sender<FromIrc>,
) -> Result<()> {
    let Some((cmd, args)) = parse_line(line) else {
        return Ok(());
    };
    debug!("<- {} {:?}", cmd, args);

    match cmd.as_str() {
        "CAP" => {
            if args.first().map(String::as_str) == Some("LS") {
                let server = session.server_name.clone();
                send(writer, &format!(":{} CAP * LS :", server)).await?;
            }
        }
        "PASS" => {
            session.given_pass = args.into_iter().next();
        }
        "NICK" => {
            if let Some(n) = args.into_iter().next() {
                session.nick = n;
                try_register(session, writer, from_irc_tx).await?;
            }
        }
        "USER" => {
            if args.len() >= 4 {
                session.user = args[0].clone();
                session.realname = args[3].clone();
                try_register(session, writer, from_irc_tx).await?;
            }
        }
        "PING" => {
            let token = args.into_iter().next().unwrap_or_default();
            let server = session.server_name.clone();
            send(writer, &format!("PONG {} :{}", server, token)).await?;
        }
        "PONG" => {}
        "JOIN" => {
            let target_arg = args.into_iter().next().unwrap_or_default();
            for ch in target_arg.split(',') {
                if ch.is_empty() {
                    continue;
                }
                let ch = ch.to_string();
                if session.joined_channels.insert(ch.clone()) {
                    send_self_join(session, writer, &ch).await?;
                }
                let _ = from_irc_tx.send(FromIrc::Join { channel: ch }).await;
            }
        }
        "PART" => {
            if let Some(ch) = args.into_iter().next() {
                session.joined_channels.remove(&ch);
                session.spoofed_joins.remove(&ch);
                let nick = session.nick.clone();
                send(writer, &format!(":{}!{}@bridge PART {}", nick, nick, ch)).await?;
            }
        }
        "PRIVMSG" => {
            let mut iter = args.into_iter();
            let target = iter.next().unwrap_or_default();
            let text = iter.next().unwrap_or_default();
            if target == CONTROL_CHANNEL || target.eq_ignore_ascii_case(CONTROL_USER) {
                let _ = from_irc_tx.send(FromIrc::Command { text }).await;
            } else if target.starts_with('#') || target.starts_with('&') {
                let _ = from_irc_tx
                    .send(FromIrc::ChannelMessage {
                        channel: target,
                        text,
                    })
                    .await;
            } else {
                let _ = from_irc_tx
                    .send(FromIrc::DirectMessage { nick: target, text })
                    .await;
            }
        }
        "QUIT" => {
            let _ = send(writer, "ERROR :Closing link").await;
            return Err(anyhow!("client quit"));
        }
        "MODE" => {
            if let Some(target) = args.into_iter().next() {
                let nick = session.nick.clone();
                let server = session.server_name.clone();
                if target.starts_with('#') || target.starts_with('&') {
                    send(writer, &format!(":{} 324 {} {} +", server, nick, target)).await?;
                } else {
                    send(writer, &format!(":{} 221 {} +i", server, nick)).await?;
                }
            }
        }
        "WHO" => {
            if let Some(target) = args.into_iter().next() {
                let nick = session.nick.clone();
                let server = session.server_name.clone();
                send(
                    writer,
                    &format!(":{} 315 {} {} :End of /WHO list", server, nick, target),
                )
                .await?;
            }
        }
        "NAMES" => {
            if let Some(target) = args.into_iter().next() {
                let nick = session.nick.clone();
                let server = session.server_name.clone();
                send(
                    writer,
                    &format!(":{} 366 {} {} :End of /NAMES list", server, nick, target),
                )
                .await?;
            }
        }
        "WHOIS" => {
            if let Some(target) = args.into_iter().next() {
                let nick = session.nick.clone();
                let server = session.server_name.clone();
                send(
                    writer,
                    &format!(":{} 318 {} {} :End of /WHOIS list", server, nick, target),
                )
                .await?;
            }
        }
        "USERHOST" | "ISON" | "LIST" | "TOPIC" | "AWAY" => {}
        _ => {
            debug!("unhandled command: {}", cmd);
        }
    }
    Ok(())
}

async fn send_self_join(
    session: &Session,
    writer: &mut OwnedWriteHalf,
    channel: &str,
) -> Result<()> {
    let nick = &session.nick;
    let server = &session.server_name;
    send(writer, &format!(":{}!{}@bridge JOIN :{}", nick, nick, channel)).await?;
    send(
        writer,
        &format!(":{} 331 {} {} :No topic is set", server, nick, channel),
    )
    .await?;
    let names = if channel == CONTROL_CHANNEL {
        format!("@{} {}", CONTROL_USER, nick)
    } else {
        nick.clone()
    };
    send(
        writer,
        &format!(":{} 353 {} = {} :{}", server, nick, channel, names),
    )
    .await?;
    send(
        writer,
        &format!(":{} 366 {} {} :End of /NAMES list", server, nick, channel),
    )
    .await?;
    Ok(())
}

async fn try_register(
    session: &mut Session,
    writer: &mut OwnedWriteHalf,
    from_irc_tx: &mpsc::Sender<FromIrc>,
) -> Result<()> {
    if session.registered {
        return Ok(());
    }
    if session.nick.is_empty() || session.user.is_empty() {
        return Ok(());
    }

    if let Some(expected) = &session.expected_pass {
        if session.given_pass.as_deref() != Some(expected.as_str()) {
            let server = session.server_name.clone();
            let nick = session.nick.clone();
            send(
                writer,
                &format!(":{} 464 {} :Password incorrect", server, nick),
            )
            .await?;
            return Err(anyhow!("bad password"));
        }
    }

    session.registered = true;
    let nick = session.nick.clone();
    let server = session.server_name.clone();

    send(
        writer,
        &format!(":{} 001 {} :Welcome to the Discord bridge {}", server, nick, nick),
    )
    .await?;
    send(
        writer,
        &format!(
            ":{} 002 {} :Your host is {}, running discord-rela",
            server, nick, server
        ),
    )
    .await?;
    send(
        writer,
        &format!(":{} 003 {} :This server is a relay", server, nick),
    )
    .await?;
    send(
        writer,
        &format!(":{} 004 {} {} discord-rela o o", server, nick, server),
    )
    .await?;
    send(
        writer,
        &format!(":{} 375 {} :- {} Message of the day -", server, nick, server),
    )
    .await?;
    for line in session.motd.lines() {
        send(writer, &format!(":{} 372 {} :- {}", server, nick, line)).await?;
    }
    send(
        writer,
        &format!(":{} 376 {} :End of /MOTD command", server, nick),
    )
    .await?;

    // Force-join the control channel and welcome the user.
    session.joined_channels.insert(CONTROL_CHANNEL.to_string());
    send_self_join(session, writer, CONTROL_CHANNEL).await?;
    send(
        writer,
        &format!(
            ":{0}!{0}@bridge PRIVMSG {1} :Welcome. Type 'help' for commands, or 'list' to see Discord channels.",
            CONTROL_USER, CONTROL_CHANNEL
        ),
    )
    .await?;

    let _ = from_irc_tx.send(FromIrc::ClientConnected).await;
    Ok(())
}

async fn handle_to_irc(
    msg: ToIrc,
    session: &mut Session,
    writer: &mut OwnedWriteHalf,
) -> Result<()> {
    match msg {
        ToIrc::ChannelMessage {
            channel,
            from_nick,
            text,
        } => {
            if !session.joined_channels.contains(&channel) {
                session.joined_channels.insert(channel.clone());
                send_self_join(session, writer, &channel).await?;
            }
            if !session.hide_joins {
                let joined = session.spoofed_joins.entry(channel.clone()).or_default();
                if joined.insert(from_nick.clone()) {
                    send(
                        writer,
                        &format!(":{}!{}@discord JOIN :{}", from_nick, from_nick, channel),
                    )
                    .await?;
                }
            }
            for line in split_lines(&ascii_clean(&text), MAX_LINE) {
                if line.is_empty() {
                    continue;
                }
                send(
                    writer,
                    &format!(
                        ":{}!{}@discord PRIVMSG {} :{}",
                        from_nick, from_nick, channel, line
                    ),
                )
                .await?;
            }
        }
        ToIrc::DirectMessage { from_nick, text } => {
            let user_nick = session.nick.clone();
            for line in split_lines(&ascii_clean(&text), MAX_LINE) {
                if line.is_empty() {
                    continue;
                }
                send(
                    writer,
                    &format!(
                        ":{}!{}@discord PRIVMSG {} :{}",
                        from_nick, from_nick, user_nick, line
                    ),
                )
                .await?;
            }
        }
        ToIrc::Control { lines } => {
            for line in lines {
                for chunk in split_lines(&ascii_clean(&line), MAX_LINE) {
                    send(
                        writer,
                        &format!(
                            ":{0}!{0}@bridge PRIVMSG {1} :{2}",
                            CONTROL_USER, CONTROL_CHANNEL, chunk
                        ),
                    )
                    .await?;
                }
            }
        }
        ToIrc::ForceJoin { channel } => {
            if session.joined_channels.insert(channel.clone()) {
                send_self_join(session, writer, &channel).await?;
            }
        }
        ToIrc::ForcePart { channel } => {
            if session.joined_channels.remove(&channel) {
                let nick = session.nick.clone();
                send(writer, &format!(":{}!{}@bridge PART {}", nick, nick, channel)).await?;
            }
            session.spoofed_joins.remove(&channel);
        }
    }
    Ok(())
}
