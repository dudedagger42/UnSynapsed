//! Only explicit searches browse the lighting service. Every TCP peer must
//! be on a directly attached IPv4 subnet. Never resolve a host via DNS.
use super::*;
use if_addrs::IfAddr;
use mdns_sd::{ServiceDaemon, ServiceEvent};
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    time::{Duration, Instant},
};

const SERVICE: &str = "_wled._tcp.local.";
// This address belongs to the Key Light's isolated setup access point.
// It is NOT a private IP. It is only valid on the dedicated setup subnet.
pub(super) const AP: Ipv4Addr = Ipv4Addr::new(128, 168, 1, 1);
const PORT: u16 = 10003;

fn eligible(peer: Ipv4Addr, ip: Ipv4Addr, mask: Ipv4Addr, setup: bool) -> bool {
    let net = u32::from(mask);
    let host = u32::from(peer) & !net;
    let equal_net = (u32::from(peer) ^ u32::from(ip)) & net == 0;
    let allowed = if setup {
        peer == AP && net == 0xffffff00
    } else {
        (ip.is_private() && peer.is_private()) || (ip.is_link_local() && peer.is_link_local())
    };
    allowed && ip != peer && net != 0 && equal_net && host != 0 && host != !net
}

pub(super) fn connect(peer: Ipv4Addr, setup: bool) -> Result<TcpStream> {
    connect_on(peer, setup, PORT)
}

pub(super) fn hue(peer: Ipv4Addr) -> Result<TcpStream> {
    ensure!(
        peer.is_private(),
        "Use the Hue Bridge's private IPv4 address"
    );
    connect_on(peer, false, 443)
}

fn route(peer: Ipv4Addr, setup: bool) -> Result<(Ipv4Addr, Option<u32>, String)> {
    let mut routes = if_addrs::get_if_addrs()?.into_iter().filter_map(|i| {
        if let IfAddr::V4(v) = i.addr
            && eligible(peer, v.ip, v.netmask, setup)
        {
            Some((v.ip, i.index, i.name))
        } else {
            None
        }
    });
    let (ip, index, name) = routes.next().context(if setup {
        "Join your Key Light's setup Wi-Fi first. Its local setup interface was not found."
    } else {
        "The light must be on a directly connected private IPv4 network."
    })?;
    ensure!(
        routes.next().is_none(),
        "Multiple matching interfaces. Disconnect the duplicate network first."
    );
    Ok((ip, index, name))
}

// Use the same interface selection and one-hop limit for DTLS and HTTPS.
// The UDP peer can only be the IP of the previously paired bridge.
pub(super) fn hue_socket(peer: Ipv4Addr) -> Result<std::net::UdpSocket> {
    ensure!(
        peer.is_private(),
        "Use the Hue Bridge's private IPv4 address"
    );
    local_frames(peer, 2100)
}

// Use the same verified route and one-hop boundary for Aether Frame V2.
pub(super) fn frames(peer: Ipv4Addr, tcp: &TcpStream) -> Result<std::net::UdpSocket> {
    let socket = local_frames(peer, 10005)?;
    ensure!(
        socket.local_addr()?.ip() == tcp.local_addr()?.ip() && tcp.peer_addr()?.ip() == peer,
        "The light changed network interfaces"
    );
    Ok(socket)
}

fn local_frames(peer: Ipv4Addr, port: u16) -> Result<std::net::UdpSocket> {
    let (ip, _, _) = route(peer, false)?;
    let socket = std::net::UdpSocket::bind((ip, 0))?;
    socket.set_ttl(1)?;
    socket.connect((peer, port))?;
    socket.set_nonblocking(true)?;
    Ok(socket)
}

fn connect_on(peer: Ipv4Addr, setup: bool, port: u16) -> Result<TcpStream> {
    let (ip, index, name) = route(peer, setup)?;
    let s = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    s.set_ttl_v4(1)?;
    s.bind(&SocketAddr::from((ip, 0)).into())?;
    if setup {
        pin(&s, index.context("Missing setup interface index")?, &name)?;
    }
    let timeout = Duration::from_secs(3);
    s.set_write_timeout(Some(timeout))?;
    s.set_read_timeout(Some(timeout))?;
    s.connect_timeout(&SocketAddr::from((peer, port)).into(), timeout)
        .context("The light did not answer. Check its power and Wi-Fi connection")?;
    Ok(s.into())
}
#[cfg(windows)]
fn pin(s: &Socket, index: u32, _: &str) -> Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::*;
    let opt = index.to_be_bytes();
    // SAFETY: s owns the socket and opt holds the 4-byte network-order index.
    let rc = unsafe {
        setsockopt(
            s.as_raw_socket() as SOCKET,
            IPPROTO_IP,
            IP_UNICAST_IF,
            opt.as_ptr(),
            4,
        )
    };
    ensure!(
        rc == 0,
        "Could not bind the setup socket to the light's network"
    );
    Ok(())
}
#[cfg(target_os = "linux")]
fn pin(s: &Socket, _: u32, name: &str) -> Result<()> {
    Ok(s.bind_device(Some(name.as_bytes()))?)
}
#[cfg(target_os = "macos")]
fn pin(s: &Socket, index: u32, _: &str) -> Result<()> {
    Ok(s.bind_device_by_index_v4(Some(
        std::num::NonZeroU32::new(index).context("Missing interface")?,
    ))?)
}

fn product(metadata: &str) -> Option<u16> {
    let upper = metadata.to_ascii_uppercase();
    let mut vid = None;
    let mut pid = None;
    for part in upper.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '=') {
        let Some((k, v)) = part.split_once(['_', '=']) else {
            continue;
        };
        let value = u16::from_str_radix(v.trim_start_matches("0X"), 16).ok();
        match k {
            "VID" => vid = value,
            "PID" => pid = value,
            _ => (),
        }
    }
    pid.filter(|p| vid == Some(0x1532) && room_lights::supported(*p))
}

pub(super) fn discover() -> Result<Vec<Candidate>> {
    browse(SERVICE)
}

pub(super) fn hue_bridges() -> Result<Vec<Ipv4Addr>> {
    Ok(browse("_hue._tcp.local.")?
        .into_iter()
        .map(|c| c.ip)
        .filter(|ip| ip.is_private() && route(*ip, false).is_ok())
        .collect())
}

fn browse(service: &str) -> Result<Vec<Candidate>> {
    let daemon = ServiceDaemon::new()?;
    let result = (|| -> Result<_> {
        let events = daemon.browse(service)?;
        let end = Instant::now() + Duration::from_secs(5);
        let mut found = BTreeMap::new();
        while Instant::now() < end && found.len() < 64 {
            let Ok(event) = events.recv_timeout(end.saturating_duration_since(Instant::now()))
            else {
                break;
            };
            if let ServiceEvent::ServiceResolved(info) = event {
                let mut text = format!("{} {}", info.get_fullname(), info.get_hostname());
                for prop in info.get_properties().iter() {
                    text.push_str(&format!(" {}={}", prop.key(), prop.val_str()));
                }
                let pid = product(&text);
                for ip in info.get_addresses_v4() {
                    if ip.is_private() || ip.is_link_local() {
                        found.insert(ip, Candidate { ip, pid });
                    }
                }
            }
        }
        Ok(found.into_values().collect())
    })();
    let _ = daemon.stop_browse(service);
    let _ = daemon.shutdown();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scope_is_direct_private_lan_or_isolated_setup() {
        let ip = |s: &str| s.parse().unwrap();
        let local = ip("192.168.0.77");
        let mask = ip("255.255.255.0");
        assert!(eligible(ip("192.168.0.3"), local, mask, false));
        for invalid in [
            "192.168.0.0",
            "192.168.0.77",
            "192.168.0.255",
            "192.168.1.3",
            "127.0.0.1",
            "8.8.8.8",
            "128.168.1.1",
        ] {
            assert!(!eligible(ip(invalid), local, mask, false));
        }
        assert!(!eligible(AP, local, mask, true));
        let setup = ip("128.168.1.8");
        assert!(!eligible(AP, setup, mask, false));
        assert!(!eligible(AP, setup, ip("255.255.0.0"), true));
        assert!(eligible(AP, setup, mask, true));
    }
    #[test]
    fn recognize_razer_service_metadata() {
        assert_eq!(
            product("ProductType_LIGHT&VID_1532&PID_030C&EID_00&NAME_Light"),
            Some(0x30c)
        );
        assert_eq!(product("vid=1532 pid=0317"), Some(0x317));
        assert_eq!(product("vid=0001 pid=0317"), None);
        assert_eq!(product("VID_1532&PID_00E8"), None);
    }
}
