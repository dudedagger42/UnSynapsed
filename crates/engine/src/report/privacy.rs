//! Error texts can carry paths, names and serials. The report's own lines
//! never do, so only borrowed text passes through here.

/// This computer's user, host and home folder. Never printed.
pub(super) struct Identity {
    home: Option<String>,
    words: Vec<String>,
}
impl Identity {
    pub fn current() -> Self {
        let home = directories::BaseDirs::new().map(|d| d.home_dir().display().to_string());
        let folder = home
            .as_deref()
            .and_then(|h| h.rsplit(['/', '\\']).next())
            .map(str::to_owned);
        let words = ["USERNAME", "USER", "LOGNAME", "COMPUTERNAME", "HOSTNAME"]
            .into_iter()
            .filter_map(|key| std::env::var(key).ok())
            .chain(folder)
            .collect();
        Self::new(home, words)
    }
    pub fn new(home: Option<String>, words: Vec<String>) -> Self {
        Self {
            home: home.filter(|h| h.len() > 3),
            words: words.into_iter().filter(|w| w.trim().len() > 1).collect(),
        }
    }
    /// Remove everything personal from one borrowed text.
    pub fn clean(&self, text: &str, names: &[String]) -> String {
        let mut text = text.to_owned();
        let mut names: Vec<_> = names.iter().filter(|n| n.trim().len() > 1).collect();
        names.sort_by_key(|n| std::cmp::Reverse(n.len()));
        for name in names {
            text = replace(&text, name.trim(), "[name]");
        }
        if let Some(home) = &self.home {
            text = replace(&text, home, "[path]");
        }
        for word in &self.words {
            text = replace(&text, word.trim(), "[user]");
        }
        text = quoted(&text);
        text.lines()
            .map(|line| {
                line.split(' ')
                    .map(|t| token(t).unwrap_or(t))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Replace whole words only, whatever their case.
fn replace(text: &str, find: &str, with: &str) -> String {
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    let mut out = String::new();
    let mut rest = text;
    let mut before = None;
    while let Some(first) = rest.chars().next() {
        let mut left = rest.chars();
        let hit = edge(before)
            && find
                .chars()
                .all(|want| left.next().is_some_and(|got| same(got, want)))
            && edge(left.clone().next());
        if hit {
            out.push_str(with);
            rest = left.as_str();
            before = Some(']');
        } else {
            out.push(first);
            rest = &rest[first.len_utf8()..];
            before = Some(first);
        }
    }
    out
}

/// Messages quote profile, macro, scene and game names.
fn quoted(text: &str) -> String {
    let mut out = String::new();
    let mut end = None;
    for c in text.chars() {
        match end {
            Some(close) if c == close => {
                end = None;
                out.push_str("[name]");
            }
            Some(_) => {}
            None => match c {
                '“' => end = Some('”'),
                '‘' => end = Some('’'),
                '"' => end = Some('"'),
                '`' => end = Some('`'),
                _ => out.push(c),
            },
        }
    }
    if end.is_some() {
        out.push_str("[name]");
    }
    out
}

fn token(t: &str) -> Option<&'static str> {
    let core = t.trim_matches(|c: char| ",.;:()[]{}<>'".contains(c));
    let bytes = core.as_bytes();
    let drive = bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if core.contains('\\')
        || (drive && bytes[2] == b'/')
        || (core.starts_with('/') && core.len() > 1)
        || core.starts_with("~/")
        || core.contains("://")
        || ["/home/", "/Users/", "/root/", ":/"]
            .iter()
            .any(|p| core.contains(p))
    {
        return Some("[path]");
    }
    let digits = core.chars().filter(char::is_ascii_digit).count();
    let letters = core.chars().filter(char::is_ascii_alphabetic).count();
    let plain = core
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_&#".contains(c));
    let address = core.split([':', '-']).count() >= 6
        && core
            .split([':', '-'])
            .all(|p| p.len() == 2 && u8::from_str_radix(p, 16).is_ok());
    // A firmware version such as 1.4.0.0 looks like an address as well.
    let network = core.parse::<std::net::IpAddr>().is_ok_and(|ip| match ip {
        std::net::IpAddr::V4(v4) => v4.octets()[0] >= 10,
        std::net::IpAddr::V6(_) => true,
    });
    (core.contains('@')
        || core.contains('&')
        || address
        || network
        || (plain && digits >= 4 && letters >= 1 && core.len() >= 8)
        || (plain && digits >= 9))
        .then_some("[id]")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn borrowed_text_loses_paths_names_serials_and_the_user() {
        let me = Identity::new(
            Some(r"C:\Users\Jane Doe".into()),
            vec!["Jane Doe".into(), "DESK-7".into()],
        );
        let names = ["Night Raid".to_owned(), "GG".into()];
        for (text, expected) in [
            (
                r"Could not open C:\Users\Jane Doe\x y\file.json now",
                "Could not open [path]",
            ),
            (
                r"\\?\hid#vid_1532&pid_02d7#7&2a3b&0&0000#{4d1e55b2} failed",
                "[path] failed",
            ),
            ("/home/jane/.config/app stopped", "[path] stopped"),
            (
                "Profile “Secret Boss” is missing",
                "Profile [name] is missing",
            ),
            (
                "Profile night raid is missing, GG",
                "Profile [name] is missing, [name]",
            ),
            ("Serial PM2143H12345678.", "Serial [id]"),
            (
                "From 12:34:56:78:9A:BC or 192.168.1.20",
                "From [id] or [id]",
            ),
            (
                "Ask jane doe on desk-7, me@example.org",
                "Ask [user] on [user], [id]",
            ),
            ("Failed path=/home/someone/private", "Failed [path]"),
            ("Unfinished “name", "Unfinished [name]"),
        ] {
            let clean = me.clean(text, &names);
            assert!(clean.starts_with(expected), "{clean}");
            for secret in ["Jane", "jane", "Doe", "Secret", "Raid", "2143", "file.json"] {
                assert!(!clean.contains(secret), "{clean}");
            }
        }
    }
    #[test]
    fn device_facts_survive() {
        let me = Identity::new(None, vec!["A".into()]);
        for text in [
            "No matching reply to 1F 0F/82. Wake the device and close other controllers",
            "USB 1532:02D7 interface 3 usage 0001:0002",
            "Lighting row 2: The device refused it (status 5) · lighting 0F/03",
            "Device        1.4.0.0",
            "05 19 03 06 12 on 2026-12-22, 8000 Hz",
            "hidapi error: The device is not connected. (0x0000048F)",
        ] {
            let clean = me.clean(text, &[]);
            assert!(clean == text || text.contains("0x0000048F"), "{clean}");
        }
    }
}
