//! Optional Windows Credential Manager storage. No enumeration, automatic
//! reconnect, roaming, app configuration files or bridge-side key deletion.
use super::{Bridge, Identity, valid_key};
use anyhow::{Result, ensure};
use std::{net::Ipv4Addr, ptr, sync::Arc};
use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
    CredWriteW,
};
use zeroize::{Zeroize, Zeroizing};

fn target(ip: Ipv4Addr) -> Result<Vec<u16>> {
    ensure!(ip.is_private(), "Use the Hue Bridge's private IPv4 address");
    Ok(format!("UnSynapsed/Hue/v1/{ip}")
        .encode_utf16()
        .chain([0])
        .collect())
}

const HEADER: &[u8; 4] = b"HUE1";
const STREAMING: &[u8; 4] = b"HUE2";
const PREFIX: usize = 4 + 4 + 16 + 32;

fn encode(bridge: &Bridge) -> Zeroizing<Vec<u8>> {
    let mut blob = Zeroizing::new(Vec::with_capacity(PREFIX + 16 + bridge.key.len()));
    blob.extend_from_slice(if bridge.client.is_some() {
        STREAMING
    } else {
        HEADER
    });
    blob.extend_from_slice(&bridge.ip.octets());
    blob.extend_from_slice(bridge.id().as_bytes());
    blob.extend_from_slice(&bridge.identity.fingerprint);
    if let Some(secret) = &bridge.client {
        blob.extend_from_slice(secret.as_slice());
    }
    blob.extend_from_slice(bridge.key.as_bytes());
    blob
}

fn decode(ip: Ipv4Addr, blob: &[u8]) -> Result<Bridge> {
    let streaming = blob.starts_with(STREAMING);
    let offset = PREFIX + if streaming { 16 } else { 0 };
    ensure!(
        (offset + 16..=offset + 128).contains(&blob.len())
            && (streaming || blob.starts_with(HEADER))
            && blob[4..8] == ip.octets()
            && blob[8..24].iter().all(u8::is_ascii_hexdigit),
        "Saved Hue credential does not match this bridge"
    );
    let key = std::str::from_utf8(&blob[offset..])?;
    ensure!(valid_key(key), "Invalid saved Hue key");
    Ok(Bridge {
        ip,
        identity: Identity {
            id: std::str::from_utf8(&blob[8..24])?.to_owned(),
            fingerprint: blob[24..PREFIX].try_into()?,
        },
        client: if streaming {
            Some(Arc::new(Zeroizing::new(blob[PREFIX..offset].try_into()?)))
        } else {
            None
        },
        key: Arc::new(Zeroizing::new(key.to_owned())),
    })
}

impl Bridge {
    pub fn remember(&self) -> Result<()> {
        let mut name = target(self.ip)?;
        let mut user: Vec<_> = "UnSynapsed".encode_utf16().chain([0]).collect();
        let mut data = encode(self);
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            TargetName: name.as_mut_ptr(),
            UserName: user.as_mut_ptr(),
            CredentialBlobSize: data.len() as u32,
            CredentialBlob: data.as_mut_ptr(),
            ..Default::default()
        };
        // SAFETY: all strings are terminated and the blob remains in scope.
        ensure!(
            unsafe { CredWriteW(&credential, 0) } != 0,
            "Windows could not save the Hue key"
        );
        Ok(())
    }

    pub fn recall(ip: Ipv4Addr) -> Result<Self> {
        let name = target(ip)?;
        let mut entry = ptr::null_mut();
        // SAFETY: CredReadW returns one allocation containing the credential
        // and blob. Copy only validated fields, wipe the OS-provided copy and
        // free it on both successful and failed decoding paths.
        let bridge = unsafe {
            ensure!(
                CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut entry) != 0 && !entry.is_null(),
                "No saved Hue key for this address"
            );
            let saved = &*entry;
            let result = if saved.CredentialBlob.is_null() || saved.CredentialBlobSize > 2560 {
                Err(anyhow::anyhow!("Invalid saved Hue credential"))
            } else {
                let data = std::slice::from_raw_parts_mut(
                    saved.CredentialBlob,
                    saved.CredentialBlobSize as usize,
                );
                let result = decode(ip, data);
                data.zeroize();
                result
            };
            CredFree(entry.cast());
            result?
        };
        bridge.check_identity()?;
        Ok(bridge)
    }

    pub fn forget(ip: Ipv4Addr) -> Result<()> {
        let name = target(ip)?;
        // SAFETY: the name is terminated and scoped to this app and IP.
        ensure!(
            unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) } != 0,
            "Windows could not remove a saved Hue key for this address"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn storage_is_scoped_to_the_ip_and_pins_the_original_certificate() {
        let ip = Ipv4Addr::new(192, 168, 1, 10);
        let bridge = Bridge {
            ip,
            identity: Identity {
                id: "001788fffe012345".into(),
                fingerprint: [17; 32],
            },
            key: Arc::new(Zeroizing::new("A".repeat(40))),
            client: None,
        };
        let data = encode(&bridge);
        let copy = decode(ip, &data).unwrap();
        assert!(
            copy.identity == bridge.identity && copy.key == bridge.key && copy.client.is_none()
        );
        let v2 = Bridge {
            client: Some(Arc::new(Zeroizing::new([7; 16]))),
            ..bridge
        };
        let old = decode(ip, &encode(&v2)).unwrap();
        assert!(old.client == v2.client && old.key == v2.key);
        assert!(decode(Ipv4Addr::new(192, 168, 1, 11), &data).is_err());
        assert!(target(Ipv4Addr::LOCALHOST).is_err());
        for n in 0..=PREFIX {
            assert!(decode(ip, &data[..n]).is_err());
        }
    }
}
