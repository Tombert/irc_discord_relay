/// Messages flowing from the IRC client side towards Discord.
#[derive(Debug, Clone)]
pub enum FromIrc {
    /// The (single) IRC client just finished registration.
    ClientConnected,
    /// The IRC client disconnected.
    Disconnect,
    /// The IRC client issued JOIN for a channel.
    Join { channel: String },
    /// The IRC client sent a PRIVMSG to a channel.
    ChannelMessage { channel: String, text: String },
    /// The IRC client sent a PRIVMSG to a nick (DM target).
    DirectMessage { nick: String, text: String },
    /// The IRC client typed a command in &bridge or to root.
    Command { text: String },
}

/// Messages flowing from Discord towards the IRC client.
#[derive(Debug, Clone)]
pub enum ToIrc {
    /// A Discord user posted a message in a bridged channel.
    ChannelMessage {
        channel: String,
        from_nick: String,
        text: String,
    },
    /// A Discord user sent a DM.
    DirectMessage { from_nick: String, text: String },
    /// Output from the bridge control logic, sent as `root` PRIVMSGs in `&bridge`.
    Control { lines: Vec<String> },
    /// Force the IRC client to JOIN a channel (used after `add` command).
    ForceJoin { channel: String },
    /// Force the IRC client to PART a channel (used after `del` command).
    ForcePart { channel: String },
}
