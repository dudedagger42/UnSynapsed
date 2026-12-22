use anyhow::{Context, Result, bail, ensure};
use std::{
    io::{self, Read, Write},
    thread,
    time::{Duration, Instant},
};

// The serial firmware speaks a WebSocket subset with the fixed example
// nonce and a zero mask. This exchange never opens a network connection.
const UPGRADE: &[u8] = b"GET /index.html HTTP/1.1\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";
const ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";
const CLOSE: [u8; 6] = [0x88, 0x80, 0, 0, 0, 0];

fn read(port: &mut impl Read, mut data: &mut [u8], until: Instant) -> Result<()> {
    while !data.is_empty() {
        ensure!(Instant::now() < until, "Stream Controller timed out");
        match port.read(data) {
            Ok(0) => thread::sleep(Duration::from_millis(4)),
            Ok(n) => data = &mut data[n..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(4));
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn handshake(port: &mut (impl Read + Write)) -> Result<()> {
    port.write_all(UPGRADE)?;
    let until = Instant::now() + Duration::from_secs(1);
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        ensure!(header.len() < 1024, "Oversized controller handshake");
        let mut next = [0];
        read(port, &mut next, until)?;
        header.push(next[0]);
    }
    let mut lines = std::str::from_utf8(&header)?.lines();
    ensure!(
        lines
            .next()
            .is_some_and(|status| status.starts_with("HTTP/1.1 101 "))
            && lines.any(|line| line.split_once(':').is_some_and(|(name, value)| name
                .eq_ignore_ascii_case("Sec-WebSocket-Accept")
                && value.trim() == ACCEPT)),
        "Unexpected Stream Controller handshake"
    );
    Ok(())
}

#[derive(PartialEq, Eq)]
pub(super) struct Identity {
    serial: [u8; 28],
    version: [u8; 9],
}
impl Identity {
    pub(super) fn firmware(&self) -> [u8; 3] {
        [self.version[0], self.version[1], self.version[2]]
    }
}

enum Command {
    Serial,
    Version,
    Brightness(u8),
}

// Chelsea's 0x03 and 0x07 queries, plus the one-byte 0x09 setter
// documented in https://github.com/foxxyz/loupedeck/blob/master/device.js
fn command(port: &mut (impl Read + Write), transaction: u8, command: Command) -> Result<Vec<u8>> {
    let (opcode, len, arg) = match command {
        Command::Serial => (3, 3, 0),
        Command::Version => (7, 3, 0),
        Command::Brightness(n @ 1..=10) => (9, 4, n),
        Command::Brightness(_) => bail!("Invalid screen brightness"),
    };
    let request = [0x82, 0x80 | len, 0, 0, 0, 0, len, opcode, transaction, arg];
    port.write_all(&request[..6 + len as usize])?;
    let until = Instant::now() + Duration::from_secs(1);
    for _ in 0..16 {
        let mut frame = [0; 2];
        read(port, &mut frame, until)?;
        let [kind, len] = frame;
        ensure!(
            kind == 0x82 && (3..=125).contains(&len),
            "Invalid controller frame"
        );
        let mut payload = [0; 125];
        read(port, &mut payload[..len as usize], until)?;
        ensure!(payload[0] == len, "Invalid controller payload size");
        // Button and touch events may arrive before the requested reply.
        if payload[1] != opcode || payload[2] != transaction {
            continue;
        }
        return Ok(payload[3..len as usize].to_vec());
    }
    bail!("Missing matching controller response")
}

fn identify(port: &mut (impl Read + Write), first: u8) -> Result<Identity> {
    let response = command(port, first, Command::Version)?;
    let version: [u8; 9] = response
        .as_slice()
        .try_into()
        .context("Invalid firmware response")?;
    ensure!(
        version[..3] != [0; 3] && version[..3] != [255; 3],
        "Missing controller firmware"
    );
    let response = command(port, first + 1, Command::Serial)?;
    let serial: [u8; 28] = response
        .as_slice()
        .try_into()
        .context("Invalid controller serial response")?;
    let text = serial.trim_ascii_end();
    let end = text.iter().position(|b| *b == 0).unwrap_or(text.len());
    let id = text[..end].trim_ascii();
    ensure!(
        text[end..].iter().all(|&b| b == 0 || b == b' ')
            && id.iter().all(|b| b.is_ascii_graphic() || *b == b' ')
            && id.iter().filter(|b| b.is_ascii_alphanumeric()).count() >= 4
            && id.iter().any(|b| *b != id[0]),
        "Missing or malformed Stream Controller serial number"
    );
    Ok(Identity { serial, version })
}

pub(super) fn exchange(
    port: &mut (impl Read + Write),
    first: u8,
    edit: Option<(&Identity, u8)>,
) -> Result<Identity> {
    ensure!((2..=28).contains(&first), "Invalid controller transaction");
    handshake(port)?;
    let result = identify(port, first).and_then(|current| {
        if let Some((previous, level)) = edit {
            ensure!(
                &current == previous,
                "Stream Controller changed. Read again"
            );
            // Keep this exact handle through the write. A matching opcode
            // and transaction acknowledge receipt only. Never infer a
            // current level or retry a write after a lost response.
            command(port, first + 2, Command::Brightness(level))
                .context("Brightness may have changed. No confirmed acknowledgment")?;
        }
        Ok(current)
    });
    let _ = port.write_all(&CLOSE);
    result
}

#[cfg(test)]
mod tests;
