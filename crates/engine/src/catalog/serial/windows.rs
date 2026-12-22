use super::known;
use anyhow::Result;
use std::{
    fs::File,
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
};
use windows_sys::{
    Win32::Devices::Communication::{
        BuildCommDCBW, COMMTIMEOUTS, DCB, GetCommState, GetCommTimeouts, SetCommState,
        SetCommTimeouts,
    },
    core::{GUID, w},
};

const COMPORT: GUID = GUID::from_u128(0x86e0d1e0_8089_11d0_9ce4_08003e301f73);

pub(super) fn devices() -> Result<Vec<(u16, String)>> {
    super::super::usb_windows::interfaces(&COMPORT, known)
}

pub(super) struct Port {
    pub(super) file: File,
    settings: DCB,
    timeouts: COMMTIMEOUTS,
}

impl Drop for Port {
    fn drop(&mut self) {
        // SAFETY: restore the saved configuration before releasing the
        // exclusive port, including after a timeout or protocol error.
        unsafe {
            SetCommTimeouts(self.file.as_raw_handle(), &self.timeouts);
            SetCommState(self.file.as_raw_handle(), &self.settings);
        }
    }
}

pub(super) fn open(path: String, two_stops: bool) -> Result<Port> {
    // Open the exact enumerated interface, never a default or recycled COM number.
    let file = File::options()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)?;
    let handle = file.as_raw_handle();
    let mut settings = DCB {
        DCBlength: size_of::<DCB>() as u32,
        ..Default::default()
    };
    let mut timeouts = COMMTIMEOUTS::default();
    // SAFETY: the port is held across all calls and every buffer has the SDK
    // layout. Chelsea uses 115200 baud and two stop bits on the USB CDC link.
    unsafe {
        if GetCommState(handle, &mut settings) == 0 || GetCommTimeouts(handle, &mut timeouts) == 0 {
            return Err(io::Error::last_os_error().into());
        }
        let port = Port {
            file,
            settings,
            timeouts,
        };
        let bounded = COMMTIMEOUTS {
            ReadIntervalTimeout: 10,
            ReadTotalTimeoutConstant: 50,
            WriteTotalTimeoutConstant: 250,
            ..Default::default()
        };
        // BuildCommDCB preserves unrelated bits. Start with only fBinary
        // so prior NUL filtering or flow control cannot alter a frame.
        settings._bitfield = 1;
        if BuildCommDCBW(
            if two_stops {
                w!("baud=115200 parity=n data=8 stop=2 dtr=on rts=on")
            } else {
                w!("baud=115200 parity=n data=8 stop=1 dtr=on rts=on")
            },
            &mut settings,
        ) == 0
            || SetCommTimeouts(handle, &bounded) == 0
            || SetCommState(handle, &settings) == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        Ok(port)
    }
}
