use crate::state::ChannelBinding;
use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Deserialize, Clone)]
pub struct Config {
    pub irc: IrcConfig,
    pub discord: DiscordConfig,
    #[serde(default = "default_state_path")]
    pub state_path: String,
    /// Optional seed for state.toml on first run. Ignored if state.toml exists.
    #[serde(default)]
    pub channels: Vec<ChannelBinding>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct IrcConfig {
    pub bind: String,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default = "default_server_name")]
    pub server_name: String,
    #[serde(default = "default_motd")]
    pub motd: String,
    /// Suppress spoofed JOIN/PART notifications for Discord users.
    /// On by default — busy channels would otherwise flood the client.
    #[serde(default = "default_true")]
    pub hide_joins: bool,
}

fn default_server_name() -> String {
    "discord.bridge".into()
}
fn default_motd() -> String {
    "Discord IRC bridge".into()
}
fn default_true() -> bool {
    true
}
fn default_state_path() -> String {
    "state.toml".into()
}

#[derive(Debug, Deserialize, Clone)]
pub struct DiscordConfig {
    /// Path to the Unix-domain socket where the Node browser service is listening.
    #[serde(default = "default_socket_path")]
    pub socket_path: String,
}

fn default_socket_path() -> String {
    "/tmp/discord_rela.sock".into()
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let s = std::fs::read_to_string(path)?;
        Ok(toml::from_str(&s)?)
    }
}
