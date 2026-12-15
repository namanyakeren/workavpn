// Parser protokol OpenVPN management interface (tanpa file log).

#[derive(Debug, PartialEq)]
pub enum Event {
    State { name: String },
    Bytecount { rx: u64, tx: u64 },
    PasswordNeed(String),
    PasswordFailed(String),
    Log(String),
    Fatal(String),
    None,
}

const STATES: [&str; 12] = [
    "CONNECTED",
    "CONNECTING",
    "WAIT",
    "AUTH",
    "GET_CONFIG",
    "ASSIGN_IP",
    "ADD_ROUTES",
    "RECONNECTING",
    "EXITING",
    "RESOLVE",
    "TCP_CONNECT",
    "DISCONNECTED",
];

pub fn parse_line(line: &str) -> Event {
    let line = line.trim_end_matches(['\r', '\n']);

    if let Some(rest) = line.strip_prefix(">STATE:") {
        return state(rest);
    }
    if let Some(rest) = line.strip_prefix(">BYTECOUNT:") {
        let mut it = rest.split(',');
        if let (Some(a), Some(b)) = (it.next(), it.next()) {
            if let (Ok(rx), Ok(tx)) = (a.trim().parse(), b.trim().parse()) {
                return Event::Bytecount { rx, tx };
            }
        }
        return Event::None;
    }
    if let Some(rest) = line.strip_prefix(">PASSWORD:") {
        if let Some(rest) = rest.strip_prefix("Need ") {
            if let Some(kind) = quoted(rest) {
                return Event::PasswordNeed(kind);
            }
        }
        if rest.starts_with("Verification Failed") {
            return Event::PasswordFailed(quoted(rest).unwrap_or_else(|| "Auth".into()));
        }
        return Event::None;
    }
    if let Some(rest) = line.strip_prefix(">LOG:") {
        // detik,flag,pesan (pesan boleh mengandung koma)
        if let Some((_, rest)) = rest.split_once(',') {
            if let Some((_, text)) = rest.split_once(',') {
                return Event::Log(text.trim().to_string());
            }
        }
        return Event::None;
    }
    if let Some(rest) = line.strip_prefix(">FATAL:") {
        return Event::Fatal(rest.trim().to_string());
    }

    // Balasan perintah `state`: "1690000000,CONNECTED,SUCCESS,..."
    let mut it = line.split(',');
    let first = it.next().unwrap_or("");
    if !first.is_empty() && first.chars().all(|c| c.is_ascii_digit()) {
        if let Some(name) = it.next() {
            if is_state(name) {
                return Event::State { name: name.into() };
            }
        }
    }
    Event::None
}

fn is_state(name: &str) -> bool {
    STATES.contains(&name)
}

fn state(rest: &str) -> Event {
    let mut it = rest.split(',');
    let _ts = it.next();
    match it.next() {
        Some(name) if is_state(name) => Event::State { name: name.into() },
        _ => Event::None,
    }
}

fn quoted(s: &str) -> Option<String> {
    let start = s.find('\'')?;
    let end = start + 1 + s[start + 1..].find('\'')?;
    Some(s[start + 1..end].to_string())
}

/// Bungkus argumen perintah management dalam tanda kutip.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytecount() {
        assert_eq!(
            parse_line(">BYTECOUNT:1234,5678"),
            Event::Bytecount { rx: 1234, tx: 5678 }
        );
    }

    #[test]
    fn state_with_prefix() {
        assert_eq!(
            parse_line(">STATE:1690000000,CONNECTED,SUCCESS,10.8.0.2,203.0.113.5,1194,10.8.0.1,"),
            Event::State {
                name: "CONNECTED".into()
            }
        );
    }

    #[test]
    fn state_plain_reply() {
        assert_eq!(
            parse_line("1690000000,RECONNECTING,ping-restart,,,,,"),
            Event::State {
                name: "RECONNECTING".into()
            }
        );
    }

    #[test]
    fn password_need() {
        assert_eq!(
            parse_line(">PASSWORD:Need 'Auth' username/password"),
            Event::PasswordNeed("Auth".into())
        );
        assert_eq!(
            parse_line(">PASSWORD:Need 'Private Key' password"),
            Event::PasswordNeed("Private Key".into())
        );
    }

    #[test]
    fn password_failed() {
        assert_eq!(
            parse_line(">PASSWORD:Verification Failed: 'Auth'"),
            Event::PasswordFailed("Auth".into())
        );
    }

    #[test]
    fn log_line_keeps_commas() {
        assert_eq!(
            parse_line(">LOG:1690000000,I,TLS: Initial packet, len=42"),
            Event::Log("TLS: Initial packet, len=42".into())
        );
    }

    #[test]
    fn ignores_noise() {
        assert_eq!(parse_line("SUCCESS: state on"), Event::None);
        assert_eq!(parse_line(">INFO:hello"), Event::None);
        assert_eq!(parse_line(""), Event::None);
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("abc"), "\"abc\"");
        assert_eq!(quote("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }
}
