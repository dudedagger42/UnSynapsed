//! Resolve a present interface to the physical device that owns it.
//! USB and Bluetooth paths are opaque and are never compared by prefix.
use anyhow::{Result, ensure};
use windows_sys::Win32::{
    Devices::{
        DeviceAndDriverInstallation::{
            CM_Get_Child, CM_Get_DevNode_PropertyW, CM_Get_Device_IDW,
            CM_Get_Device_Interface_PropertyW, CM_Get_Sibling, CM_Locate_DevNodeW,
            CR_NO_SUCH_DEVNODE, CR_SUCCESS,
        },
        Properties::{
            DEVPKEY_Device_ContainerId, DEVPKEY_Device_InstanceId, DEVPROP_TYPE_GUID,
            DEVPROP_TYPE_STRING,
        },
    },
    Foundation::DEVPROPKEY,
};

/// Windows gives this container to everything built into the computer, such as
/// a laptop's own keyboard.
const BUILT_IN: [u8; 16] = [
    0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255,
];

pub(super) fn interface_location(path: &str) -> Result<[u8; 16]> {
    Node::locate(&instance_id(path)?)?.location()
}
pub(super) fn interface_container(path: &str) -> Result<[u8; 16]> {
    Node::locate(&instance_id(path)?)?.container()
}
pub(super) fn instance_id(path: &str) -> Result<String> {
    ensure!(
        !path.is_empty() && !path.contains('\0'),
        "Invalid interface path"
    );
    let path: Vec<_> = path.encode_utf16().chain([0]).collect();
    let mut id = [0u16; 512];
    let mut n = std::mem::size_of_val(&id) as u32;
    let mut kind = 0;
    // SAFETY: terminated system path and a writable, aligned UTF-16 buffer.
    let status = unsafe {
        CM_Get_Device_Interface_PropertyW(
            path.as_ptr(),
            &DEVPKEY_Device_InstanceId,
            &mut kind,
            id.as_mut_ptr().cast(),
            &mut n,
            0,
        )
    };
    ensure!(
        status == CR_SUCCESS
            && kind == DEVPROP_TYPE_STRING
            && n.is_multiple_of(2)
            && (4..=1024).contains(&n),
        "Cannot identify this input interface"
    );
    let id = &id[..n as usize / 2];
    ensure!(
        id.last() == Some(&0) && !id[..id.len() - 1].contains(&0),
        "Invalid interface instance ID"
    );
    Ok(String::from_utf16(&id[..id.len() - 1])?)
}

pub(super) struct Node(u32);
impl Node {
    pub(super) fn locate(id: &str) -> Result<Self> {
        let mut node = 0;
        let id: Vec<_> = id.encode_utf16().chain([0]).collect();
        // SAFETY: Only a present devnode, using a terminated instance ID.
        ensure!(
            unsafe { CM_Locate_DevNodeW(&mut node, id.as_ptr(), 0) } == CR_SUCCESS,
            "Device disconnected"
        );
        Ok(Self(node))
    }
    fn property<const N: usize>(&self, key: &DEVPROPKEY, kind: u32) -> Result<([u8; N], usize)> {
        let mut buf = [0; N];
        let mut actual = 0;
        let mut n = N as u32;
        // SAFETY: Size is in bytes, storage lives through this synchronous call.
        let status = unsafe {
            CM_Get_DevNode_PropertyW(self.0, key, &mut actual, buf.as_mut_ptr(), &mut n, 0)
        };
        ensure!(
            status == CR_SUCCESS && kind == actual && (1..=N).contains(&(n as usize)),
            "Missing device property"
        );
        Ok((buf, n as usize))
    }
    /// Enumerate only the immediate children of an already verified HID
    /// collection. An unrelated device publishing the same GUID is ignored.
    pub(super) fn children(&self) -> Result<Vec<String>> {
        let mut result = Vec::new();
        let mut child = 0;
        // SAFETY: the configuration manager returns a devnode, not a handle.
        let mut status = unsafe { CM_Get_Child(&mut child, self.0, 0) };
        while status == CR_SUCCESS {
            ensure!(result.len() < 32, "Unexpected input device tree");
            let mut name = [0u16; 512];
            // SAFETY: output is measured in UTF-16 code units.
            let rc = unsafe { CM_Get_Device_IDW(child, name.as_mut_ptr(), name.len() as u32, 0) };
            let end = name.iter().position(|&w| w == 0);
            ensure!(
                rc == CR_SUCCESS && end.is_some_and(|v| v > 0),
                "Invalid device instance"
            );
            result.push(String::from_utf16(&name[..end.unwrap_or(0)])?);
            // SAFETY: first parameter is an output, the second is a copy.
            status = unsafe { CM_Get_Sibling(&mut child, child, 0) };
        }
        ensure!(
            status == CR_NO_SUCH_DEVNODE,
            "Input devices changed during discovery"
        );
        Ok(result)
    }
    pub(super) fn arrival(&self) -> Result<u64> {
        use windows_sys::Win32::Devices::Properties::{
            DEVPKEY_Device_LastArrivalDate, DEVPROP_TYPE_FILETIME,
        };
        let (date, n) =
            self.property::<8>(&DEVPKEY_Device_LastArrivalDate, DEVPROP_TYPE_FILETIME)?;
        ensure!(n == 8, "Missing USB arrival time");
        Ok(u64::from_le_bytes(date))
    }
    pub(super) fn container(&self) -> Result<[u8; 16]> {
        let id = self.location()?;
        ensure!(id != BUILT_IN, "Missing physical device identity");
        Ok(id)
    }
    /// The container, or [`BUILT_IN`] for a device inside the computer.
    /// Tells one product from another only together with its product ID.
    pub(super) fn location(&self) -> Result<[u8; 16]> {
        let (id, n) = self.property::<16>(&DEVPKEY_Device_ContainerId, DEVPROP_TYPE_GUID)?;
        ensure!(
            n == 16 && id != [0; 16] && id != [255; 16],
            "Missing physical device identity"
        );
        Ok(id)
    }
    pub(super) fn contains(&self, key: &DEVPROPKEY, kind: u32, service: &str) -> Result<bool> {
        let (buf, len) = self.property::<2048>(key, kind)?;
        ensure!(len.is_multiple_of(2), "Invalid device property");
        let words: Vec<_> = buf[..len]
            .chunks_exact(2)
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .collect();
        Ok(words
            .split(|&v| v == 0)
            .any(|s| String::from_utf16_lossy(s).eq_ignore_ascii_case(service)))
    }
}
