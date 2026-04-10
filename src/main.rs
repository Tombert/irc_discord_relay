mod bridge;
mod config;
mod discord;
mod irc;
mod sanitize;
mod state;

use anyhow::Result;
use std::path::PathBuf;
use tokio::sync::mpsc;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("discord_rela=info,serenity=warn")),
        )
        .init();

    let config_path: PathBuf = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "config.toml".into())
        .into();
    info!("loading config from {}", config_path.display());
    let cfg = config::Config::load(&config_path)?;

    let state_path: PathBuf = cfg.state_path.clone().into();
    let st = state::State::load_or_seed(&state_path, cfg.channels.clone());
    info!(
        "state loaded from {} ({} channels, {} nicks)",
        state_path.display(),
        st.channels.len(),
        st.nicks.len()
    );

    let (to_irc_tx, to_irc_rx) = mpsc::channel::<bridge::ToIrc>(256);
    let (from_irc_tx, from_irc_rx) = mpsc::channel::<bridge::FromIrc>(256);

    let irc_cfg = cfg.irc.clone();
    let irc_handle = tokio::spawn(async move {
        if let Err(e) = irc::run(irc_cfg, to_irc_rx, from_irc_tx).await {
            tracing::error!("irc server error: {}", e);
        }
    });

    let discord_handle = tokio::spawn(async move {
        if let Err(e) = discord::run(cfg.discord, st, to_irc_tx, from_irc_rx).await {
            tracing::error!("discord client error: {}", e);
        }
    });

    let _ = tokio::join!(irc_handle, discord_handle);
    Ok(())
}
