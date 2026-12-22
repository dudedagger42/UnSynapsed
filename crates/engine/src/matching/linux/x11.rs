//! XI 2.1 raw motion identifies a physical source even for a master pointer.
use super::*;
use std::collections::BTreeMap;
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        xinput::*,
        xproto::{AtomEnum, ConnectionExt as _},
    },
    rust_connection::RustConnection,
};

pub(super) struct Session {
    connection: RustConnection,
    sensors: BTreeMap<u16, bool>,
}

impl Session {
    pub(super) fn open(pid: u16) -> Result<Self> {
        let (conn, screen) = x11rb::connect(None)?;
        let version = conn.xinput_xi_query_version(2, 1)?.reply()?;
        ensure!(
            (version.major_version, version.minor_version) >= (2, 1),
            "XI 2.1 required"
        );
        let product = conn.intern_atom(true, b"Device Product ID")?.reply()?.atom;
        ensure!(product != 0, "Missing product identifiers");
        let mut sensors = BTreeMap::new();
        for d in conn.xinput_xi_query_device(0u16)?.reply()?.infos {
            if !d.enabled||d.type_!=DeviceType::SLAVE_POINTER||!(0..2).all(|n|d.classes.iter().any(|c|matches!(&c.data,DeviceClassData::Valuator(v) if v.number==n&&v.mode==ValuatorMode::RELATIVE))){continue;}
            if let XIGetPropertyItems::Data32(values) = conn
                .xinput_xi_get_property(d.deviceid, false, product, AtomEnum::INTEGER.into(), 0, 2)?
                .reply()?
                .items
                && values.len() == 2
            {
                sensors.insert(d.deviceid, values == [0x1532, u32::from(pid)]);
            }
        }
        ensure!(
            sensors.values().any(|&v| v) && sensors.values().any(|&v| !v),
            "Connect both mice"
        );
        let mask = EventMask {
            deviceid: 1,
            mask: vec![XIEventMask::RAW_MOTION],
        };
        conn.xinput_xi_select_events(conn.setup().roots[screen].root, &[mask])?
            .check()?;
        Ok(Self {
            connection: conn,
            sensors,
        })
    }

    pub(super) fn run(self, base: u16, update: impl Fn(Progress) -> Result<bool>) -> Result<()> {
        let mut m = Measure::new(base);
        loop {
            for _ in 0..1024 {
                let Some(event) = self.connection.poll_for_event()? else {
                    break;
                };
                let Event::XinputRawMotion(e) = event else {
                    continue;
                };
                let Some(&target) = self.sensors.get(&e.sourceid) else {
                    continue;
                };
                let mask = e.valuator_mask.first().copied().unwrap_or(0);
                let mut values = e.axisvalues_raw.into_iter();
                let mut axis = |bit| {
                    if mask & bit != 0u32 {
                        values
                            .next()
                            .map(|v| v.integral.saturating_add(i32::from(v.frac >= 1 << 31)))
                            .unwrap_or(0)
                    } else {
                        0
                    }
                };
                m.add(target, usize::from(e.sourceid), axis(1u32), axis(2u32))?;
            }
            if update(m.poll()?)? {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }
}
