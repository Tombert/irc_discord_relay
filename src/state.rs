use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ChannelBinding {
    pub discord_id: u64,
    pub irc_name: String,
}

#[derive(Debug, Default, Serialize, Deserialize, Clone)]
pub struct State {
    #[serde(default)]
    pub channels: Vec<ChannelBinding>,
    /// Discord user ID (as decimal string) -> assigned IRC nick.
    /// Strings because TOML map keys must be strings.
    #[serde(default)]
    pub nicks: BTreeMap<String, String>,
    #[serde(skip)]
    pub path: PathBuf,
}

impl State {
    pub fn load_or_seed(path: &Path, seed_channels: Vec<ChannelBinding>) -> Self {
        if let Ok(s) = std::fs::read_to_string(path) {
            if let Ok(mut st) = toml::from_str::<State>(&s) {
                st.path = path.to_path_buf();
                return st;
            }
        }
        let st = State {
            channels: seed_channels,
            nicks: BTreeMap::new(),
            path: path.to_path_buf(),
        };
        let _ = st.save();
        st
    }

    pub fn save(&self) -> Result<()> {
        let s = toml::to_string_pretty(self)?;
        std::fs::write(&self.path, s)?;
        Ok(())
    }

    pub fn add_channel(&mut self, discord_id: u64, irc_name: String) {
        self.channels
            .retain(|c| c.discord_id != discord_id && c.irc_name != irc_name);
        self.channels.push(ChannelBinding {
            discord_id,
            irc_name,
        });
    }

    pub fn remove_channel_by_irc(&mut self, irc_name: &str) -> Option<u64> {
        if let Some(pos) = self.channels.iter().position(|c| c.irc_name == irc_name) {
            Some(self.channels.remove(pos).discord_id)
        } else {
            None
        }
    }

    pub fn record_nick(&mut self, user_id: u64, nick: String) {
        self.nicks.insert(user_id.to_string(), nick);
    }
}
