//! Shared by the app and the optional Windows driver. This interface only
//! identifies fixed physical positions. No virtual keys, scan codes, output
//! commands, process IDs or device paths can be supplied by the caller.

pub const WHEELS: &[u16] = &[
    0x0226, 0x0228, 0x024e, 0x025a, 0x025c, 0x025d, 0x0266, 0x026c, 0x0287, 0x028d, 0x0290, 0x0292,
    0x0293, 0x0295, 0x0296, 0x0298, 0x02a5, 0x02a6, 0x02a7, 0x02b3, 0x02b4, 0x02c2, 0x02c4, 0x02c9,
    0x02cc, 0x02cf, 0x02d0, 0x02d2, 0x02d4, 0x02d5, 0x02d7, 0x02d8, 0x02e6, 0x02f0, 0x02f4, 0x02f5,
];
pub const CLICK: u32 = 21;
pub const UP: u32 = 22;
pub const DOWN: u32 = 23;
pub const DIRECTIONS: u32 = 24;
pub const STICK: u32 = 15 << DIRECTIONS;
pub const ROTATION: u32 = (1 << UP) | (1 << DOWN);
pub const KEYPAD_WHEEL: u32 = ROTATION | (1 << CLICK);
pub const MAX_STEPS: i32 = 10;

// MI_01 is specifically Col01. Other numbered collections, including
// paired pointing devices, must never be opened.
pub const PORTS: [&str; 3] = ["00", "01&Col01", "02"];

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Source(pub u32);

impl Source {
    pub const fn new(pid: u16, port: u16) -> Self {
        Self(pid as u32 | ((port as u32) << 16))
    }

    pub const fn pid(self) -> u16 {
        self.0 as u16
    }

    pub const fn port(self) -> u16 {
        (self.0 >> 16) as u16
    }

    pub fn allowed(self) -> u32 {
        match (self.pid(), self.port()) {
            (0x0050, 1 | 2) => 0x7f,
            (0x0053, 1 | 2) => 0xfff,
            (0x022b | 0x0244, 0 | 1) => STICK | ((1 << CLICK) - 1),
            (0x022b | 0x0244, 2) => KEYPAD_WHEEL,
            (pid, 2) if WHEELS.contains(&pid) => ROTATION,
            _ => 0,
        }
    }

    pub fn accepts(self, mask: u32) -> bool {
        mask != 0 && mask & !self.allowed() == 0 && matches!(mask & STICK, 0 | STICK)
    }
}

// CTL_CODE(0x83b5, 0x800, METHOD_BUFFERED, FILE_READ_DATA | FILE_WRITE_DATA).
pub const IOCTL: u32 = 0x83b5_e000;
pub const VERSION: u32 = 0x5553_0001;
pub const PROBE: u32 = 0;
pub const BEGIN: u32 = 1;
pub const POLL: u32 = 2;
pub const END: u32 = 3;
pub const CAPACITY: usize = 64;

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Request {
    pub version: u32,
    pub source: Source,
    pub action: u32,
    pub mask: u32,
    pub sequence: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Event {
    pub tick: u64,
    pub position: u32,
    /// A button edge (0 or 1), or the number of wheel detents.
    pub value: u32,
}

#[repr(C)]
pub struct Reply {
    pub version: u32,
    pub source: Source,
    pub mask: u32,
    pub sequence: u32,
    pub count: u32,
    pub reserved: u32,
    pub events: [Event; CAPACITY],
}

impl Reply {
    pub const EMPTY: Self = Self {
        version: VERSION,
        source: Source(0),
        mask: 0,
        sequence: 0,
        count: 0,
        reserved: 0,
        events: [Event {
            tick: 0,
            position: 0,
            value: 0,
        }; CAPACITY],
    };
}

const _: () = assert!(size_of::<Request>() == 20);
const _: () = assert!(size_of::<Reply>() == 1048);
