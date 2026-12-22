//! Small loopback-only HTTP/1.x transport for native REST clients. No
//! proxying, browser access, filesystem, DNS, TLS interception or LAN bind.
use httparse::{EMPTY_HEADER, Request, Status};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

const HEADER_LIMIT: usize = 8192;
const BODY_LIMIT: usize = 2 * 1024 * 1024;
const IO_LIMIT: Duration = Duration::from_secs(4);

pub(super) struct Message {
    pub method: String,
    pub path: String,
    pub body: Value,
    close: bool,
}

struct Head {
    size: usize,
    length: usize,
    method: String,
    path: String,
    close: bool,
    expect: bool,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid local SDK request")
}

fn header(data: &[u8], port: u16) -> io::Result<Option<Head>> {
    let mut headers = [EMPTY_HEADER; 40];
    let mut req = Request::new(&mut headers);
    let Status::Complete(size) = req.parse(data).map_err(|_| invalid())? else {
        return if data.len() < HEADER_LIMIT {
            Ok(None)
        } else {
            Err(invalid())
        };
    };
    if size > HEADER_LIMIT {
        return Err(invalid());
    }
    let method = req.method.ok_or_else(invalid)?;
    let path = req.path.ok_or_else(invalid)?;
    if !matches!(method, "GET" | "POST" | "PUT" | "DELETE")
        || !path.starts_with('/')
        || path.len() > 96
    {
        return Err(invalid());
    }
    let mut length = None;
    let mut host = false;
    let mut close = req.version != Some(1);
    let mut expect = false;
    for field in req.headers.iter() {
        let value = std::str::from_utf8(field.value)
            .map_err(|_| invalid())?
            .trim();
        let name = field.name.to_ascii_lowercase();
        match name.as_str() {
            "host" => {
                if host
                    || !(value.eq_ignore_ascii_case(&format!("localhost:{port}"))
                        || value == format!("127.0.0.1:{port}")
                        || value == format!("[::1]:{port}"))
                {
                    return Err(invalid());
                }
                host = true;
            }
            // Reject cross-origin and browser requests, including form posts.
            // A local program has to opt in through the documented API.
            "origin" | "referer" | "transfer-encoding" | "upgrade" | "content-encoding" => {
                return Err(invalid());
            }
            "expect" => {
                if expect || req.version != Some(1) || !value.eq_ignore_ascii_case("100-continue") {
                    return Err(invalid());
                }
                expect = true;
            }
            key if key.starts_with("sec-fetch-") => return Err(invalid()),
            "content-length" => {
                if length.is_some() || !value.bytes().all(|v| v.is_ascii_digit()) {
                    return Err(invalid());
                }
                let n = value.parse::<usize>().map_err(|_| invalid())?;
                if n > BODY_LIMIT {
                    return Err(invalid());
                }
                length = Some(n);
            }
            "connection" => {
                close |= value
                    .split(',')
                    .any(|s| s.trim().eq_ignore_ascii_case("close"))
            }
            _ => {}
        }
    }
    let length = length.unwrap_or_default();
    if !host {
        return Err(invalid());
    }
    Ok(Some(Head {
        size,
        length,
        method: method.into(),
        path: path.into(),
        close,
        // .NET clients can set Expect on the whole session, including
        // bodyless heartbeats and DELETE. Reply directly in that case.
        expect: expect && length != 0,
    }))
}

async fn read(s: &mut TcpStream, port: u16, buf: &mut Vec<u8>) -> io::Result<Option<Message>> {
    let mut block = [0u8; 8192];
    let head = loop {
        if let Some(head) = header(buf, port)? {
            break head;
        }
        let size = s.read(&mut block).await?;
        if size == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&block[..size]);
    };
    let end = head.size + head.length;
    // Older .NET clients may wait for this before sending the first
    // byte. Only invite a body after validating all headers and bounds.
    if head.expect && buf.len() < end {
        s.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
    }
    while buf.len() < end {
        let size = s.read(&mut block).await?;
        if size == 0 {
            return Err(invalid());
        }
        buf.extend_from_slice(&block[..size]);
    }
    let body = if head.length == 0 {
        Value::Null
    } else {
        serde_json::from_slice(&buf[head.size..end]).map_err(|_| invalid())?
    };
    buf.drain(..end);
    Ok(Some(Message {
        method: head.method,
        path: head.path,
        body,
        close: head.close,
    }))
}

pub(super) async fn respond(
    s: &mut TcpStream,
    status: &str,
    body: Value,
    close: bool,
) -> io::Result<()> {
    let data = body.to_string();
    let connection = if close { "close" } else { "keep-alive" };
    let message = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: {connection}\r\nContent-Length: {}\r\n\r\n{data}",
        data.len()
    );
    timeout(IO_LIMIT, s.write_all(message.as_bytes())).await??;
    Ok(())
}

pub(super) async fn handle(
    mut socket: TcpStream,
    mut dispatch: impl FnMut(Message) -> (Value, bool),
) -> io::Result<()> {
    if !socket.peer_addr()?.ip().is_loopback() || !socket.local_addr()?.ip().is_loopback() {
        return Err(invalid());
    }
    socket.set_nodelay(true)?;
    let port = socket.local_addr()?.port();
    let mut buf = Vec::with_capacity(4096);
    for turn in 1..=1024 {
        let message = match timeout(IO_LIMIT, read(&mut socket, port, &mut buf)).await? {
            Ok(Some(m)) => m,
            Ok(None) => break,
            Err(_) => {
                return respond(&mut socket, "400 Bad Request", json!({"result":87}), true).await;
            }
        };
        let close = message.close || turn == 1024;
        let (reply, end) = dispatch(message);
        respond(&mut socket, "200 OK", reply, close || end).await?;
        if close || end {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_loopback_hosts_and_unambiguous_lengths_are_accepted() {
        let parse = |h: &str| {
            header(
                format!("POST /razer/chromasdk HTTP/1.1\r\n{h}\r\n\r\n").as_bytes(),
                54235,
            )
        };
        let valid = "Host: localhost:54235";
        assert!(parse(valid).unwrap().is_some());
        for bad in [
            "Host: localhost:1234",
            "Host: localhost.evil:54235",
            "Host: untrusted.invalid:54235",
            "Origin: null",
            "Transfer-Encoding: chunked",
            "Content-Length: -1",
            "Content-Length: 10\r\nContent-length: 10",
            "Content-Length: 3000000",
            "Upgrade: websocket",
            "Referer: http://localhost/",
            "Sec-Fetch-Site: cross-site",
            "Expect: 100-continue\r\nTransfer-Encoding: chunked",
            "Expect: unknown\r\nContent-Length: 3",
            "Expect: 100-continue\r\nExpect: 100-continue",
            "Content-Length: 4\r\nExpect: 100-continue\r\nExpect: 100-continue",
        ] {
            assert!(parse(&format!("{valid}\r\n{bad}")).is_err(), "{bad}");
        }
        assert!(parse("Host: example.com:54235").is_err());
        assert!(parse("Host: 127.0.0.1:54235").unwrap().is_some());
        assert!(parse("").is_err());
        assert!(
            header(b"PUT /chromasdk/mouse HTTP/1.1\r\n", 54235)
                .unwrap()
                .is_none()
        );
    }
}
