use super::*;
use crate::catalog::winrt::{Runtime, wait};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Weak,
    sync::mpsc::{self, Receiver},
    time::Duration,
};
use windows::{
    Devices::{
        Bluetooth::{BluetoothConnectionStatus, BluetoothLEDevice, GenericAttributeProfile::*},
        Enumeration::DeviceInformation,
    },
    Foundation::TypedEventHandler,
    Storage::Streams::{DataReader, DataWriter},
    core::{GUID, HSTRING},
};
#[derive(Default)]
struct Devices {
    entries: BTreeMap<Unit, (HSTRING, BluetoothLEDevice)>,
    // One live subscription per selected service, shared by the Pod and
    // profile operations. A weak entry never keeps a connection open.
    live: BTreeMap<Unit, Weak<Connection>>,
    runtime: Option<Runtime>,
}
thread_local! {static DEVICES:RefCell<Devices>=RefCell::new(Devices::default());}
pub(crate) fn known_units() -> Vec<Unit> {
    DEVICES.with_borrow_mut(|known| {
        known.entries.retain(|_, (_, dev)| {
            dev.ConnectionStatus()
                .is_ok_and(|s| s == BluetoothConnectionStatus::Connected)
        });
        known.entries.keys().copied().collect()
    })
}

fn characteristic(service: &GattDeviceService, id: GUID) -> Result<GattCharacteristic> {
    let result = wait(service.GetCharacteristicsForUuidAsync(id)?)?;
    ensure!(
        result.Status()? == GattCommunicationStatus::Success,
        "Bluetooth service inaccessible"
    );
    let chars = result.Characteristics()?;
    ensure!(
        chars.Size()? == 1,
        "Missing or ambiguous Bluetooth characteristic"
    );
    Ok(chars.GetAt(0)?)
}

fn bytes(buffer: &windows::Storage::Streams::IBuffer) -> Result<Vec<u8>> {
    let len = buffer.Length()? as usize;
    ensure!(
        (1..=512).contains(&len),
        "Invalid Bluetooth response length"
    );
    let mut b = vec![0; len];
    DataReader::FromBuffer(buffer)?.ReadBytes(&mut b)?;
    Ok(b)
}

fn accessory_pid(device: &BluetoothLEDevice, family: Family) -> Result<u16> {
    // Bluetooth SIG Device Information / PnP ID, USB-IF vendor namespace.
    let services = wait(
        device
            .GetGattServicesForUuidAsync(GUID::from_u128(0x0000180a_0000_1000_8000_00805f9b34fb))?,
    )?;
    let list = services.Services()?;
    ensure!(
        services.Status()? == GattCommunicationStatus::Success && list.Size()? == 1,
        "Missing Bluetooth device information"
    );
    let id = characteristic(
        &list.GetAt(0)?,
        GUID::from_u128(0x00002a50_0000_1000_8000_00805f9b34fb),
    )?;
    let reply = wait(id.ReadValueAsync()?)?;
    ensure!(
        reply.Status()? == GattCommunicationStatus::Success,
        "Missing Bluetooth PnP ID"
    );
    parse_pnp(&bytes(&reply.Value()?)?, family)
}
type Ccc = GattClientCharacteristicConfigurationDescriptorValue;
pub(super) fn write_mode(
    family: Family,
    properties: GattCharacteristicProperties,
) -> Result<GattWriteOption> {
    // Kitty uses write commands. The rzDevice30 paths request
    // writes with a response. Negotiate once, before sending any packets.
    let request = properties.contains(GattCharacteristicProperties::Write);
    let command = properties.contains(GattCharacteristicProperties::WriteWithoutResponse);
    Ok(if family.command(request, command)? {
        GattWriteOption::WriteWithoutResponse
    } else {
        GattWriteOption::WriteWithResponse
    })
}

pub(super) struct Connection {
    pub(super) service: GattDeviceService,
    tx: GattCharacteristic,
    write_mode: GattWriteOption,
    rx: GattCharacteristic,
    handle: i64,
    queue: Receiver<Vec<u8>>,
    subscribed: bool,
    pub(super) pid: u16,
}
impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.rx.RemoveValueChanged(self.handle);
        if self.subscribed
            && let Ok(op) = self
                .rx
                .WriteClientCharacteristicConfigurationDescriptorAsync(Ccc::None)
        {
            let _ = wait(op);
        }
        let _ = self.service.Close();
    }
}
impl Channel for Connection {
    fn send(&self, data: &[u8]) -> Result<()> {
        ensure!(
            matches!(self.queue.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "Unexpected pending Bluetooth notification"
        );
        let writer = DataWriter::new()?;
        writer.WriteBytes(data)?;
        ensure!(
            wait(
                self.tx
                    .WriteValueWithOptionAsync(&writer.DetachBuffer()?, self.write_mode)?
            )? == GattCommunicationStatus::Success,
            "Bluetooth command failed"
        );
        Ok(())
    }
    fn receive(&self) -> Result<Vec<u8>> {
        self.queue
            .recv_timeout(Duration::from_millis(1500))
            .context("No Bluetooth reply")
    }
}

impl Connection {
    pub(super) fn product(&self, family: Family) -> Result<u16> {
        accessory_pid(&self.service.Device()?, family)
    }

    fn connect(id: &HSTRING, family: Family) -> Result<Self> {
        let service = wait(GattDeviceService::FromIdAsync(id)?)?;
        let [uuid, out, input] = family.ids().map(GUID::from_u128);
        let device = service.Device()?;
        ensure!(
            service.Uuid()? == uuid
                && device.DeviceInformation()?.Pairing()?.IsPaired()?
                && device.ConnectionStatus()? == BluetoothConnectionStatus::Connected,
            "Bluetooth device is not paired and connected"
        );
        let mut pid = 0;
        if family != Family::Kitty {
            pid = accessory_pid(&device, family)?;
        }
        let tx = characteristic(&service, out)?;
        let write_mode = write_mode(family, tx.CharacteristicProperties()?)?;
        let rx = characteristic(&service, input)?;
        let state = wait(rx.ReadClientCharacteristicConfigurationDescriptorAsync()?)?;
        ensure!(
            state.Status()? == GattCommunicationStatus::Success,
            "Cannot check Bluetooth notifications"
        );
        let mode = state.ClientCharacteristicConfigurationDescriptor()?;
        ensure!(
            mode == Ccc::None || mode == Ccc::Notify,
            "Bluetooth characteristic in use"
        );
        let (sender, queue) = mpsc::sync_channel(16);
        let handle = rx.ValueChanged(&TypedEventHandler::<
            GattCharacteristic,
            GattValueChangedEventArgs,
        >::new(move |_, e| {
            if let Some(args) = e.as_ref()
                && let Ok(value) = args.CharacteristicValue()
                && let Ok(data) = bytes(&value)
                && !is_headset_event(family, &data)
            {
                let _ = sender.try_send(data);
            }
            Ok(())
        }))?;
        let mut conn = Self {
            service,
            tx,
            write_mode,
            rx,
            handle,
            queue,
            subscribed: false,
            pid,
        };
        if mode == Ccc::None {
            conn.subscribed = true;
            ensure!(
                wait(
                    conn.rx
                        .WriteClientCharacteristicConfigurationDescriptorAsync(Ccc::Notify)?
                )? == GattCommunicationStatus::Success,
                "Bluetooth notifications unavailable"
            );
        }
        if family == Family::Kitty {
            conn.pid = kitty_id(&conn)?;
        }
        Ok(conn)
    }
}
fn identity(pid: u16, id: &HSTRING) -> Unit {
    let path = id.to_string();
    if pid == crate::catalog::onboard::pod::PID
        && let Ok(container) = crate::catalog::devnode::interface_container(&path)
    {
        return Unit::paired(pid, &container);
    }
    Unit::paired(pid, path.as_bytes())
}
pub fn scan_for(target: Option<u16>) -> Result<()> {
    DEVICES.with_borrow_mut(|known| -> Result<()> {
        if known.runtime.is_none() {
            known.runtime = Some(Runtime::enter()?);
        }
        Ok(())
    })?;
    let mut entries = BTreeMap::new();

    let mut last_error = None;
    for family in [Family::Kitty, Family::Rz30, Family::Pod] {
        if target.is_some_and(|id| Family::of(id) != Some(family)) {
            continue;
        }
        let selector =
            GattDeviceService::GetDeviceSelectorFromUuid(GUID::from_u128(family.ids()[0]))?;
        let services = wait(DeviceInformation::FindAllAsyncAqsFilter(&selector)?)?;
        for i in 0..services.Size()?.min(32) {
            let item = services.GetAt(i)?;
            if !item.IsEnabled()? {
                continue;
            }
            let id = item.Id()?;
            if units::selected().is_some_and(|u| identity(u.pid, &id) != u) {
                continue;
            }
            match Connection::connect(&id, family) {
                Ok(conn) => {
                    if target.is_some_and(|id| id != conn.pid) {
                        continue;
                    }
                    ensure!(
                        entries
                            .insert(identity(conn.pid, &id), (id, conn.service.Device()?))
                            .is_none(),
                        "Ambiguous Bluetooth service"
                    );
                }
                Err(e) => last_error = Some(e),
            }
        }
    }
    let empty = entries.is_empty();
    DEVICES.with_borrow_mut(|known| known.entries = entries);
    if empty {
        if let Some(e) = last_error {
            return Err(e.context("No supported paired device responded"));
        }
        bail!("No supported paired Bluetooth device found. Connect it in Windows and scan again");
    }
    Ok(())
}

fn connect(pid: u16) -> Result<Connection> {
    let id = DEVICES.with_borrow(|devices| -> Result<_> {
        let unit = unique(pid, devices.entries.keys())?;
        Ok(devices.entries[&unit].0.clone())
    })?;
    let connection =
        Connection::connect(&id, Family::of(pid).context("Unknown Bluetooth device")?)?;
    ensure!(connection.pid == pid, "Bluetooth product changed");
    Ok(connection)
}

pub(super) fn shared(pid: u16) -> Result<Rc<Connection>> {
    if Family::of(pid) != Some(Family::Pod) && !supports_profiles(pid) {
        return connect(pid).map(Rc::new);
    }
    let (unit, id, live) = DEVICES.with_borrow_mut(|d| -> Result<_> {
        d.live.retain(|_, conn| conn.strong_count() > 0);
        let unit = unique(pid, d.entries.keys())?;
        Ok((
            unit,
            d.entries[&unit].0.clone(),
            d.live.get(&unit).and_then(Weak::upgrade),
        ))
    })?;
    if let Some(io) = live {
        ensure!(
            io.pid == pid
                && io.service.DeviceId()? == id
                && io.service.Device()?.ConnectionStatus()? == BluetoothConnectionStatus::Connected,
            "Bluetooth connection changed. Stop playback and scan again."
        );
        return Ok(io);
    }
    let io = Rc::new(connect(pid)?);
    DEVICES.with_borrow_mut(|d| {
        d.live.insert(unit, Rc::downgrade(&io));
    });
    Ok(io)
}

impl Connection {
    pub(super) fn pod_identity(&self, _input: pod::InputId) -> Result<pod::InputId> {
        Ok(pod::InputId::Container(
            crate::catalog::devnode::interface_container(&self.service.DeviceId()?.to_string())?,
        ))
    }
}
