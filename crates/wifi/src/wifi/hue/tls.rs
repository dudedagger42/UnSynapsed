//! Hue certificates identify the bridge by its 16-digit bridge ID.
//! Validate the Signify chain and TLS signatures, then
//! bind all authenticated requests to the exact leaf seen during pairing.
use super::super::network;
use anyhow::{Context, Result, ensure};
use ring::digest::{SHA256, digest};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, Error, RootCertStore, SignatureScheme,
    StreamOwned,
    client::{
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        verify_server_cert_signed_by_trust_anchor,
    },
    crypto::{
        CryptoProvider, WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature,
    },
    pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject},
    server::ParsedCertificate,
};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpStream},
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Identity {
    pub id: String,
    pub fingerprint: [u8; 32],
}

// Signify's root-bridge and Hue Root CA 01. Public trust anchors as
// published at https://github.com/openhue/openhue-go/blob/main/certs.go
// and https://developers.meethue.com/develop/application-design-guidance/using-https/
fn anchors() -> Result<RootCertStore> {
    let mut roots = RootCertStore::empty();
    for cert in CertificateDer::pem_slice_iter(include_bytes!("roots.pem")) {
        roots.add(cert?)?;
    }
    ensure!(roots.len() == 2, "Missing Hue authorities");
    Ok(roots)
}

#[derive(Debug)]
struct HueVerifier {
    roots: RootCertStore,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for HueVerifier {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        verify_server_cert_signed_by_trust_anchor(
            &ParsedCertificate::try_from(leaf)?,
            &self.roots,
            chain,
            now,
            self.algorithms.all,
        )?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, cert, signature, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, signature, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

// webpki exposes the validated subject as the contents of an RDNSequence.
// Accept only short, single-valued RDNs, and exactly one UTF8/Printable CN.
fn field<'a>(data: &mut &'a [u8], tag: u8) -> Option<&'a [u8]> {
    let [kind, size @ 0..=127, rest @ ..] = *data else {
        return None;
    };
    if *kind != tag {
        return None;
    }
    let (value, tail) = rest.split_at_checked(usize::from(*size))?;
    *data = tail;
    Some(value)
}

fn bridge_name(mut subject: &[u8]) -> Option<String> {
    let mut id = None;
    while !subject.is_empty() {
        let mut set = field(&mut subject, 0x31)?;
        let mut attribute = field(&mut set, 0x30)?;
        if !set.is_empty() {
            return None;
        }
        if field(&mut attribute, 6)? == [0x55, 4, 3] {
            let [0x0c | 0x13, 16, value @ ..] = attribute else {
                return None;
            };
            if id.is_some() || value.len() != 16 || !value.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            id = Some(std::str::from_utf8(value).ok()?.to_ascii_lowercase());
        }
    }
    id
}

fn identify(leaf: &CertificateDer<'_>, expected: Option<&Identity>) -> Result<Identity> {
    let parsed = webpki::EndEntityCert::try_from(leaf)
        .ok()
        .context("Invalid Hue certificate")?;
    let name = bridge_name(parsed.subject()).context("Missing Hue Bridge ID")?;
    pin(name, leaf.as_ref(), expected)
}

fn pin(name: String, der: &[u8], expected: Option<&Identity>) -> Result<Identity> {
    let mut fingerprint = [0; 32];
    fingerprint.copy_from_slice(digest(&SHA256, der).as_ref());
    let identity = Identity {
        id: name,
        fingerprint,
    };
    ensure!(
        expected.is_none_or(|saved| saved == &identity),
        "The Hue certificate changed. Verify the bridge and pair again"
    );
    Ok(identity)
}

// Enforce a deadline across the handshake, headers and body, even if the
// peer dribbles bytes more frequently than the socket's idle timeout.
struct Socket(TcpStream, Instant);
impl Socket {
    fn remaining(&self) -> io::Result<Duration> {
        self.1
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
}
impl Read for Socket {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        self.0.set_read_timeout(Some(self.remaining()?))?;
        self.0.read(data)
    }
}
impl Write for Socket {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.set_write_timeout(Some(self.remaining()?))?;
        self.0.write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

fn hue_provider() -> CryptoProvider {
    // Keep the same backend as ureq and dtls without adding a second TLS provider.
    #[expect(
        deprecated,
        reason = "ring lacks post-quantum key exchange but supports Hue bridge TLS"
    )]
    rustls::crypto::ring::default_provider()
}

pub(super) fn connect(
    ip: Ipv4Addr,
    expected: Option<&Identity>,
) -> Result<(impl Read + Write, Identity)> {
    let provider = Arc::new(hue_provider());
    let verifier = HueVerifier {
        roots: anchors()?,
        algorithms: provider.signature_verification_algorithms,
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let mut tls = ClientConnection::new(Arc::new(config), ServerName::IpAddress(ip.into()))?;
    let mut socket = Socket(network::hue(ip)?, Instant::now() + Duration::from_secs(5));
    tls.complete_io(&mut socket)
        .context("Cannot verify the Hue TLS connection")?;
    ensure!(!tls.is_handshaking(), "Incomplete Hue TLS handshake");
    let leaf = tls
        .peer_certificates()
        .and_then(|certs| certs.first())
        .context("Missing Hue certificate")?;
    let identity = identify(leaf, expected)?;
    Ok((StreamOwned::new(tls, socket), identity))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_two_hue_authorities_are_trusted() {
        let roots = anchors().unwrap();
        assert_eq!(roots.len(), 2);
        let verifier = HueVerifier {
            roots,
            algorithms: hue_provider().signature_verification_algorithms,
        };
        let server = ServerName::IpAddress(Ipv4Addr::new(192, 168, 1, 12).into());
        for (cert, expected) in CertificateDer::pem_slice_iter(include_bytes!("roots.pem")).zip([
            "f0bd8e6509e82f774d63bc009d5388c969fe3dcf7d6d541d6351b72b898d8acf",
            "d8b89448b2af8e1676185ac07219ee9dcbc8f01c122a026a2a4b7b5cfe0328b8",
        ]) {
            let cert = cert.unwrap();
            let hash = digest(&SHA256, cert.as_ref());
            assert_eq!(
                hash.as_ref()
                    .iter()
                    .map(|n| format!("{n:02x}"))
                    .collect::<String>(),
                expected
            );
            assert!(identify(&cert, None).is_err());
            assert!(
                verifier
                    .verify_server_cert(&cert, &[], &server, &[], UnixTime::now())
                    .is_err()
            );
        }
    }

    #[test]
    fn both_the_bridge_id_and_leaf_must_match_before_sending_a_key() {
        let id = "001788fffe012345";
        let saved = pin(id.into(), b"leaf A", None).unwrap();
        assert!(pin(id.into(), b"leaf A", Some(&saved)).is_ok());
        assert!(pin(id.into(), b"leaf B", Some(&saved)).is_err());
        assert!(pin("001788fffe112345".into(), b"leaf A", Some(&saved)).is_err());
    }

    #[test]
    fn exactly_one_complete_bridge_common_name() {
        let cn = b"\x31\x19\x30\x17\x06\x03\x55\x04\x03\x0c\x10001788FFFE012345";
        assert_eq!(bridge_name(cn).unwrap(), "001788fffe012345");
        assert!(bridge_name(&[&cn[..], &cn[..]].concat()).is_none());
        for index in 0..cn.len() {
            assert!(bridge_name(&cn[..index]).is_none());
        }
        let mut invalid = *cn;
        invalid[7] = 7;
        assert!(bridge_name(&invalid).is_none());
    }
}
