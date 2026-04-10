use deunicode::deunicode;

/// Make a string safe for an IRC line targeted at a 286-era client.
/// Strips control characters, transliterates non-ASCII to ASCII, drops anything
/// outside the printable 7-bit range.
pub fn ascii_clean(s: &str) -> String {
    let d = deunicode(s);
    let mut out = String::with_capacity(d.len());
    for c in d.chars() {
        let cu = c as u32;
        if c == '\n' || c == '\r' {
            out.push(' ');
        } else if (0x20..=0x7e).contains(&cu) {
            out.push(c);
        } else {
            out.push('?');
        }
    }
    out.trim().to_string()
}

/// Sanitize an arbitrary name into a valid IRC nick.
/// IRC nicks: letter or special, then letter/digit/special. We cap at 16 chars.
pub fn nick_clean(s: &str) -> String {
    let d = deunicode(s);
    let mut out: String = d
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_[]\\^{}|".contains(*c))
        .collect();
    if out.is_empty() {
        out.push('x');
    }
    if out.chars().next().unwrap().is_ascii_digit() {
        out.insert(0, '_');
    }
    if out.len() > 16 {
        out.truncate(16);
    }
    out
}

/// Split an already-ASCII-clean message into IRC-safe chunks.
/// Splits on newlines first (input from ascii_clean has none, but we accept any),
/// then wraps long lines at the nearest space below `max` bytes.
pub fn split_lines(s: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    for raw in s.split('\n') {
        let line = raw.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let mut remaining = line;
        while remaining.len() > max {
            let cut = remaining[..max].rfind(' ').unwrap_or(max);
            out.push(remaining[..cut].to_string());
            remaining = remaining[cut..].trim_start();
        }
        if !remaining.is_empty() {
            out.push(remaining.to_string());
        }
    }
    out
}
