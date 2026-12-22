//! A proposed format with one file per device, see `docs/device-files.md`.
//! Only tests read it. The app still uses the tables, and these tests prove
//! that each file says exactly what the tables say about its model.
use super::*;
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Device {
    format: u8,
    model: Id,
    name: String,
    kind: String,
    connections: Connections,
    #[serde(default)]
    features: Features,
    #[serde(default)]
    lighting: Lighting,
    /// Left out if nothing is recorded about onboard storage.
    memory: Option<Memory>,
    cooling: Option<Cooling>,
    #[serde(default)]
    quirks: Quirks,
    #[serde(default)]
    tests: Vec<Record>,
}

/// Four uppercase hexadecimal digits, as in the tables.
#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(try_from = "String")]
struct Id(u16);
impl TryFrom<String> for Id {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        match u16::from_str_radix(&s, 16) {
            Ok(id) if format!("{id:04X}") == s => Ok(Self(id)),
            _ => Err(format!("{s:?} is not an ID such as \"00AA\"")),
        }
    }
}

/// Says which part of the device answers a request. This is not a command.
#[derive(Deserialize, Clone, Copy)]
#[serde(try_from = "String")]
struct Transaction(u8);
impl TryFrom<String> for Transaction {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        match u8::from_str_radix(&s, 16) {
            Ok(id @ (0 | 0x1f | 0x3f | 0x9f | 0xff)) if format!("{id:02X}") == s => Ok(Self(id)),
            _ => Err(format!("{s:?} is not a known transaction ID")),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connections {
    built_in: Option<Connection>,
    cable: Option<Connection>,
    receiver: Option<Connection>,
    dock: Option<Connection>,
    hyperflux: Option<Connection>,
    bluetooth: Option<Connection>,
}
impl Connections {
    fn all(&self) -> impl Iterator<Item = (Via, &Connection)> {
        [
            (Via::BuiltIn, &self.built_in),
            (Via::Cable, &self.cable),
            (Via::Receiver, &self.receiver),
            (Via::Dock, &self.dock),
            (Via::Hyperflux, &self.hyperflux),
            (Via::Bluetooth, &self.bluetooth),
        ]
        .into_iter()
        .filter_map(|(via, c)| Some((via, c.as_ref()?)))
    }
}
#[derive(Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[serde(rename_all = "snake_case")]
enum Via {
    BuiltIn,
    Cable,
    /// The receiver that comes with the device.
    Receiver,
    /// A dock or receiver that is a product of its own.
    Dock,
    /// The HyperFlux V2 mat. It has other limits than the docks.
    Hyperflux,
    Bluetooth,
}
impl Via {
    fn paired(self) -> bool {
        matches!(self, Self::Dock | Self::Hyperflux)
    }
}

/// One value for every connection, or one for each.
enum Per<T> {
    Same(T),
    Each(BTreeMap<Via, T>),
}
impl<T> Per<T> {
    fn on(&self, via: Via) -> Option<&T> {
        match self {
            Self::Same(value) => Some(value),
            Self::Each(each) => each.get(&via),
        }
    }
    /// A value for a connection without the feature is a mistake.
    fn check(&self, name: &str, offered: &BTreeSet<Via>, all: bool) -> Result<()> {
        if let Self::Each(each) = self {
            let named = each.keys().copied().collect::<BTreeSet<_>>();
            ensure!(
                named.is_subset(offered) && (!all || named == *offered),
                "{name} names {named:?}, but the connections are {offered:?}"
            );
        }
        Ok(())
    }
}
// Unlike an untagged enum, this keeps the parser's own error messages.
impl<'de, T: DeserializeOwned> Deserialize<'de> for Per<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = toml::Value::deserialize(d)?;
        if value.is_table() {
            value.try_into().map(Self::Each)
        } else {
            value.try_into().map(Self::Same)
        }
        .map_err(serde::de::Error::custom)
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connection {
    id: Id,
    interface: Option<Interface>,
    /// The docks or receivers that can pair with this device.
    #[serde(default)]
    through: Vec<Id>,
    transaction_id: Option<Transaction>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Interface {
    Same(u8),
    Split(SplitInterface),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SplitInterface {
    windows: u8,
    other: u8,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
enum Status {
    /// Seen working on this model and connection. Needs a test record.
    Confirmed,
    /// Seen failing on this model and connection. Needs a test record.
    Broken,
    /// From a real source for this model, but nobody has shown it works.
    Known,
    /// Not backed by a source. The app must never send it.
    Guess,
    /// This connection does not offer the feature.
    None,
}
type Statuses = Per<Status>;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Features {
    dpi: Option<Dpi>,
    dpi_stages: Option<Plain>,
    polling: Option<Polling>,
    battery: Option<Plain>,
    low_battery_warning: Option<Plain>,
    sleep: Option<Plain>,
    wheel: Option<Bare>,
    game_mode: Option<Bare>,
    switch_optimization: Option<Bare>,
    power_timers: Option<Plain>,
}
/// The code sets the transaction ID of these.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bare {
    status: Statuses,
}
/// Uses the transaction ID of the connection unless it names another.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plain {
    status: Statuses,
    transaction_id: Option<Per<Transaction>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dpi {
    status: Statuses,
    max: Per<u16>,
    transaction_id: Option<Per<Transaction>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Polling {
    status: Statuses,
    protocol: Per<PollingProtocol>,
    /// Only fast polling has one.
    max: Option<Per<u16>>,
    /// A higher maximum from some firmware version of the device.
    #[serde(default)]
    newer_firmware: BTreeMap<Via, NewerFirmware>,
    transaction_id: Option<Per<Transaction>>,
}
#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
enum PollingProtocol {
    Profile,
    Fast,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewerFirmware {
    from: [u8; 4],
    max: u16,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Lighting {
    chroma: Option<Plain>,
    brightness: Option<Brightness>,
    logo: Option<Logo>,
    map: Option<Map>,
    windows_lighting: Option<Bare>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Brightness {
    status: Statuses,
    protocol: Per<BrightnessProtocol>,
    lights: Option<Per<Vec<Light>>>,
    transaction_id: Option<Per<Transaction>>,
}
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum BrightnessProtocol {
    Extended,
    Standard,
    Blade,
}
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Light {
    All = 0,
    Wheel = 1,
    Logo = 4,
    Backlight = 5,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Logo {
    status: Statuses,
    protocol: LogoProtocol,
}
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum LogoProtocol {
    Blade,
}
/// Positions stay in `leds.tsv`. This names the keyboard layouts it covers.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Map {
    status: Statuses,
    layouts: BTreeSet<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Memory {
    status: Option<Statuses>,
    protocol: MemoryProtocol,
    #[serde(default)]
    profiles: u8,
    transaction_id: Option<Transaction>,
    #[serde(default)]
    switching: Vec<Switching>,
    #[serde(default)]
    actions: Vec<String>,
    source: String,
}
#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum MemoryProtocol {
    None,
    Rz25,
}
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Switching {
    Up,
    Down,
    Next,
    Previous,
    Specific,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cooling {
    status: Statuses,
    #[serde(default)]
    check_adapter: bool,
    modes: Vec<CoolingMode>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CoolingMode {
    name: String,
    code: u8,
    power: Power,
    /// Only if the mode has another number on battery.
    battery_code: Option<u8>,
    #[serde(default)]
    set_rpm: bool,
    #[serde(default)]
    set_levels: bool,
    rpm: Rpm,
    #[serde(default)]
    cooling_pad: bool,
}
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Power {
    Adapter,
    Battery,
    Both,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rpm {
    min: u16,
    default: u16,
    max: u16,
}

/// Exceptions that the code implements by name.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Quirks {
    #[serde(default)]
    max_fan_switch: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    covers: Vec<String>,
    connection: Via,
    result: Outcome,
    by: String,
    app: String,
    os: String,
    firmware: Option<String>,
    date: String,
    how: String,
    /// What the app did unlike this file. Then the test proves nothing about
    /// the file, but it is still worth knowing.
    differs: Option<String>,
}
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    /// Used it and saw the result.
    Works,
    /// Only read from the device. Nothing was changed.
    Reads,
    Fails,
}

impl Device {
    fn parse(text: &str) -> Result<Self> {
        let device: Self = toml::from_str(text)?;
        device.check()?;
        Ok(device)
    }

    fn statuses(&self) -> BTreeMap<&'static str, &Statuses> {
        let mut all = BTreeMap::new();
        macro_rules! collect {
            ($($group:ident.$name:ident),*) => {$(
                if let Some(feature) = &self.$group.$name {
                    all.insert(
                        concat!(stringify!($group), ".", stringify!($name)),
                        &feature.status,
                    );
                }
            )*};
        }
        collect!(
            features.dpi,
            features.dpi_stages,
            features.polling,
            features.battery,
            features.low_battery_warning,
            features.sleep,
            features.wheel,
            features.game_mode,
            features.switch_optimization,
            features.power_timers,
            lighting.chroma,
            lighting.brightness,
            lighting.logo,
            lighting.map,
            lighting.windows_lighting
        );
        if let Some(status) = self.memory.as_ref().and_then(|m| m.status.as_ref()) {
            all.insert("memory", status);
        }
        if let Some(cooling) = &self.cooling {
            all.insert("cooling", &cooling.status);
        }
        all
    }

    /// Connections with controls. The others are only identified.
    fn live(&self) -> BTreeSet<Via> {
        self.connections
            .all()
            .filter(|(via, c)| c.interface.is_some() || via.paired())
            .map(|(via, _)| via)
            .collect()
    }

    /// Whether a connection has a feature.
    fn offers(&self, name: &str, via: Via) -> bool {
        let statuses = self.statuses();
        let status = statuses.get(name).and_then(|s| s.on(via));
        self.live().contains(&via) && status.is_some_and(|s| *s != Status::None)
    }

    /// Values given per connection must fit the connections with the feature.
    fn check_values(&self) -> Result<()> {
        let live = self.live();
        let (f, l) = (&self.features, &self.lighting);
        let on = |name: &str| {
            live.iter()
                .copied()
                .filter(|&via| self.offers(name, via))
                .collect::<BTreeSet<_>>()
        };
        for (name, own) in [
            ("features.dpi", f.dpi.as_ref().map(|f| &f.transaction_id)),
            (
                "features.polling",
                f.polling.as_ref().map(|f| &f.transaction_id),
            ),
            (
                "lighting.brightness",
                l.brightness.as_ref().map(|f| &f.transaction_id),
            ),
        ]
        .into_iter()
        .chain(
            [
                ("features.dpi_stages", &f.dpi_stages),
                ("features.battery", &f.battery),
                ("features.low_battery_warning", &f.low_battery_warning),
                ("features.sleep", &f.sleep),
                ("features.power_timers", &f.power_timers),
                ("lighting.chroma", &l.chroma),
            ]
            .map(|(name, f)| (name, f.as_ref().map(|f| &f.transaction_id))),
        ) {
            if let Some(Some(own)) = own {
                own.check(name, &on(name), false)?;
            }
        }
        if let Some(dpi) = &f.dpi {
            dpi.max.check("dpi max", &on("features.dpi"), true)?;
        }
        if let Some(b) = &l.brightness {
            let on = on("lighting.brightness");
            b.protocol.check("brightness protocol", &on, true)?;
            if let Some(lights) = &b.lights {
                lights.check("brightness lights", &on, true)?;
            }
        }
        if let Some(p) = &f.polling {
            let on = on("features.polling");
            p.protocol.check("polling protocol", &on, true)?;
            let fast = on
                .into_iter()
                .filter(|&via| p.protocol.on(via) == Some(&PollingProtocol::Fast))
                .collect::<BTreeSet<_>>();
            ensure!(
                p.max.is_some() != fast.is_empty(),
                "Fast polling needs a maximum, profile polling has none"
            );
            if let Some(max) = &p.max {
                max.check("polling max", &fast, true)?;
            }
            for (via, newer) in &p.newer_firmware {
                let max = p.max.as_ref().and_then(|m| m.on(*via));
                ensure!(
                    fast.contains(via) && max.is_some_and(|max| newer.max > *max),
                    "Newer firmware must raise the maximum of a fast connection"
                );
            }
        }
        Ok(())
    }

    /// What the newest test of a feature shows. A failure wins on one day.
    fn shown(&self, name: &str, via: Via) -> Option<Status> {
        self.tests
            .iter()
            .filter(|r| {
                r.connection == via && r.differs.is_none() && r.covers.iter().any(|n| n == name)
            })
            .filter_map(|r| match r.result {
                Outcome::Works => Some((&r.date, false)),
                Outcome::Fails => Some((&r.date, true)),
                Outcome::Reads => None,
            })
            .max()
            .map(|(_, failed)| {
                if failed {
                    Status::Broken
                } else {
                    Status::Confirmed
                }
            })
    }

    fn check(&self) -> Result<()> {
        ensure!(self.format == 1, "Unknown format {}", self.format);
        ensure!(
            self.connections.all().any(|(_, c)| c.id == self.model),
            "No connection has the model's own ID"
        );
        for (via, c) in self.connections.all() {
            ensure!(
                c.interface.is_some() || via.paired() || c.transaction_id.is_none(),
                "{via:?} has a transaction ID but no interface"
            );
            // A dock passes requests on to the radio that the device's own
            // receiver uses too. The interface belongs to the dock.
            ensure!(
                via.paired() != c.through.is_empty()
                    && (!via.paired()
                        || c.interface.is_none()
                            && self.connections.receiver.as_ref().map(|r| r.id) == Some(c.id)),
                "Only a dock names what it goes through, and it uses the receiver's ID"
            );
            ensure!(
                via == Via::Bluetooth || (via == Via::BuiltIn) == (self.kind == "Laptop"),
                "Laptops are built_in, other devices are not"
            );
        }
        if let Some(m) = &self.memory {
            ensure!(
                (m.protocol == MemoryProtocol::None) == m.status.is_none(),
                "Onboard memory needs a status, unless there is none"
            );
            ensure!(
                !m.actions.iter().any(|a| a.is_empty() || a.contains(',')),
                "List each action on its own"
            );
        }
        let (live, statuses) = (self.live(), self.statuses());
        for r in &self.tests {
            ensure!(
                live.contains(&r.connection),
                "A test names a connection without controls"
            );
            ensure!(is_date(&r.date), "Write a date as 2026-12-31");
            ensure!(
                !r.covers.is_empty()
                    && ![&r.by, &r.app, &r.os, &r.how]
                        .into_iter()
                        .chain(&r.firmware)
                        .chain(&r.differs)
                        .any(|s| s.trim().is_empty()),
                "A test needs a person, an app, a system, a description and what it covers"
            );
            for name in &r.covers {
                ensure!(
                    statuses.contains_key(name.as_str()),
                    "A test covers {name}, which this device does not have"
                );
            }
        }
        for (name, status) in statuses {
            status.check(name, &live, true)?;
            for &via in &live {
                let status = *status.on(via).context("Missing status")?;
                let shown = self.shown(name, via);
                ensure!(
                    match status {
                        Status::Confirmed | Status::Broken => shown == Some(status),
                        Status::Known | Status::Guess | Status::None => shown.is_none(),
                    },
                    "{name} is {status:?} on {via:?}, but its tests show {shown:?}"
                );
            }
        }
        self.check_values()
    }

    /// The lines of `catalog.tsv` for this device, ordered by ID. The table
    /// has no lines for docks, which reuse the line of the receiver.
    fn catalog(&self) -> Result<Vec<String>> {
        let mut rows = self
            .connections
            .all()
            .filter(|(via, _)| !via.paired())
            .map(|(via, c)| self.catalog_row(via, c))
            .collect::<Result<Vec<_>>>()?;
        rows.sort();
        Ok(rows)
    }

    fn catalog_row(&self, via: Via, c: &Connection) -> Result<String> {
        let variant = match via {
            Via::BuiltIn | Via::Cable => "Main",
            Via::Receiver => "Receiver",
            Via::Bluetooth => "BLE",
            Via::Dock | Via::Hyperflux => bail!("The table has no lines for docks"),
        };
        let (id, model) = (c.id.0, self.model.0);
        let start = format!("{id:04X}\t{model:04X}\t{variant}\t{}", self.kind);
        let interface = match &c.interface {
            None => return Ok(format!("{start}\t-\t0\t-\t-\t-\t-\t-\t{}", self.name)),
            Some(Interface::Same(n)) => n.to_string(),
            Some(Interface::Split(s)) => format!("{}/{}", s.other, s.windows),
        };
        let tx = |own: &Option<Per<Transaction>>| -> Result<String> {
            let id = own.as_ref().and_then(|own| own.on(via));
            let id = id.copied().or(c.transaction_id);
            let id = id.context("A feature needs the connection's transaction ID")?;
            Ok(format!("{:02X}", id.0))
        };
        let offers = |name| self.offers(name, via);
        let plain = |name, f: &Option<Plain>| {
            f.as_ref()
                .filter(|_| offers(name))
                .map(|f| tx(&f.transaction_id))
                .transpose()
        };
        let (f, l) = (&self.features, &self.lighting);

        let mut lights = vec![];
        let mut options = vec![];
        if let Some(b) = &l.brightness
            && offers("lighting.brightness")
        {
            let named = b.lights.as_ref().and_then(|l| l.on(via));
            let named = named.map(Vec::as_slice).unwrap_or_default();
            let code = match b.protocol.on(via).context("No brightness protocol")? {
                BrightnessProtocol::Extended => "E",
                BrightnessProtocol::Standard => "S",
                BrightnessProtocol::Blade => {
                    ensure!(
                        named.is_empty() && b.transaction_id.is_none(),
                        "The code sets the light and transaction ID of a Blade"
                    );
                    options.push("blade".to_owned());
                    ""
                }
            };
            ensure!(
                code.is_empty() || !named.is_empty(),
                "Name the lights with a brightness"
            );
            for &light in named {
                let tx = tx(&b.transaction_id)?;
                lights.push(format!("{code}{tx}{:02X}", light as u8));
            }
        }
        if let Some(logo) = &l.logo
            && offers("lighting.logo")
        {
            options.push(match logo.protocol {
                LogoProtocol::Blade => "logo".into(),
            });
        }
        let (max, primary) = if let Some(dpi) = &f.dpi
            && offers("features.dpi")
        {
            let max = dpi.max.on(via).context("No DPI maximum")?;
            (*max, tx(&dpi.transaction_id)?)
        } else {
            ensure!(lights.len() <= 1, "Only mice have several lights");
            (0, lights.pop().unwrap_or("-".into()))
        };
        let polling = match &f.polling {
            Some(p) if offers("features.polling") => {
                let tx = tx(&p.transaction_id)?;
                match p.protocol.on(via).context("No polling protocol")? {
                    PollingProtocol::Profile => format!("P{tx}"),
                    // One line serves the receiver and the docks, so it has
                    // the highest rate of them. The code lowers it again.
                    PollingProtocol::Fast => {
                        let max = self
                            .connections
                            .all()
                            .filter(|(_, other)| other.id == c.id)
                            .filter_map(|(via, _)| p.max.as_ref()?.on(via))
                            .max()
                            .context("No polling maximum")?;
                        format!("{tx}/{max}")
                    }
                }
            }
            _ => "-".into(),
        };
        if offers("features.game_mode") {
            options.push("game".into());
        }
        if offers("features.switch_optimization") {
            options.push("switches".into());
        }
        for (option, name, feature) in [
            ("timers", "features.power_timers", &f.power_timers),
            ("stages", "features.dpi_stages", &f.dpi_stages),
            ("sleep", "features.sleep", &f.sleep),
            (
                "threshold",
                "features.low_battery_warning",
                &f.low_battery_warning,
            ),
        ] {
            options.extend(plain(name, feature)?.map(|tx| format!("{option}={tx}")));
        }
        if offers("features.wheel") {
            options.push("scroll".into());
        }
        options.extend(lights.iter().map(|code| format!("led={code}")));
        if options.is_empty() {
            options.push("-".into());
        }
        Ok(format!(
            "{start}\t{interface}\t{max}\t{primary}\t{polling}\t{}\t{}\t{}\t{}",
            plain("features.battery", &f.battery)?.unwrap_or("-".into()),
            plain("lighting.chroma", &l.chroma)?.unwrap_or("-".into()),
            options.join(","),
            self.name
        ))
    }

    /// The line of `onboard.tsv` for this model.
    fn onboard(&self) -> Option<String> {
        let m = self.memory.as_ref()?;
        let list = |s: String| if s.is_empty() { "-".into() } else { s };
        let protocol = match m.protocol {
            MemoryProtocol::None => "none",
            MemoryProtocol::Rz25 => "rz25",
        };
        let switching = m
            .switching
            .iter()
            .map(|s| match s {
                Switching::Up => 'U',
                Switching::Down => 'D',
                Switching::Next => 'N',
                Switching::Previous => 'P',
                Switching::Specific => 'S',
            })
            .collect();
        Some(format!(
            "{:04X}\t{protocol}\t{}\t{}\t{}\t{}\t{}",
            self.model.0,
            m.profiles,
            m.transaction_id
                .map_or("-".into(), |id| format!("{:02X}", id.0)),
            list(switching),
            list(m.actions.join(",")),
            m.source
        ))
    }

    /// The lines of `cooling.tsv` for this model.
    fn cooling(&self) -> Result<Vec<String>> {
        let Some(cooling) = &self.cooling else {
            return Ok(vec![]);
        };
        let hundreds = |rpm: u16| {
            ensure!(rpm.is_multiple_of(100), "Fan speeds go in steps of 100 RPM");
            Ok(rpm / 100)
        };
        let row = |m: &CoolingMode| {
            let name = match m.name.as_str() {
                "HyperBoost" => "Hyperboost",
                "Hyperboost" => bail!("Write HyperBoost, as the app does"),
                name => name,
            };
            let power = match (m.power, m.battery_code) {
                (Power::Adapter, None) => "AC",
                (Power::Battery, None) => "DC",
                (Power::Both, None) => "Both",
                (Power::Both, Some(6)) => "DC6",
                _ => bail!("Unexpected battery code"),
            };
            let mut flags = [
                (m.set_levels, "levels"),
                (m.set_rpm, "fixed"),
                (m.cooling_pad, "pad"),
                (cooling.check_adapter, "adapter"),
            ]
            .into_iter()
            .filter_map(|(set, name)| set.then_some(name))
            .collect::<Vec<_>>();
            if flags.is_empty() {
                flags.push("-");
            }
            Ok(format!(
                "{:04X}\t{name}\t{}\t{power}\t{}\t{}\t{}\t{}",
                self.model.0,
                m.code,
                hundreds(m.rpm.min)?,
                hundreds(m.rpm.default)?,
                hundreds(m.rpm.max)?,
                flags.join(",")
            ))
        };
        cooling.modes.iter().map(row).collect()
    }
}

fn is_date(s: &str) -> bool {
    let parts = s.split('-').collect::<Vec<_>>();
    let [year, month, day] = parts[..] else {
        return false;
    };
    let within = |s: &str, len, range: std::ops::RangeInclusive<u16>| {
        s.len() == len
            && s.bytes().all(|b| b.is_ascii_digit())
            && s.parse().is_ok_and(|n| range.contains(&n))
    };
    within(year, 4, 2020..=2099) && within(month, 2, 1..=12) && within(day, 2, 1..=31)
}

fn files() -> Vec<(String, Device)> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../devices/models");
    let mut files = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            assert!(name.ends_with(".toml"), "{name} is not a device file");
            let text = std::fs::read_to_string(&path).unwrap();
            let device = Device::parse(&text).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            (name, device)
        })
        .collect::<Vec<_>>();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

/// Every line of a table whose column holds this ID.
fn lines(table: &str, column: usize, id: Id) -> Vec<String> {
    let id = format!("{:04X}", id.0);
    table
        .lines()
        .filter(|l| !l.starts_with('#') && l.split('\t').nth(column) == Some(&id))
        .map(str::to_owned)
        .collect()
}

#[test]
fn device_files_say_exactly_what_the_tables_say() {
    let files = files();
    let models = files
        .iter()
        .map(|(_, d)| d.model.0)
        .collect::<BTreeSet<_>>();
    assert_eq!(models.len(), files.len(), "Two files describe one model");
    assert!(models.is_superset(&[0xaa, 0x226, 0x29f, 0x2d7].into()));
    for (name, d) in files {
        let table = include_str!("../../../../devices/catalog.tsv");
        assert_eq!(d.catalog().unwrap(), lines(table, 1, d.model), "{name}");
        let table = include_str!("../../../../devices/onboard.tsv");
        let onboard = Vec::from_iter(d.onboard());
        assert_eq!(onboard, lines(table, 0, d.model), "{name}");
        let table = include_str!("../../../../devices/cooling.tsv");
        assert_eq!(d.cooling().unwrap(), lines(table, 0, d.model), "{name}");
    }
}

#[test]
fn device_files_match_the_led_maps_and_shared_data() {
    for (name, d) in files() {
        let id = d.model.0;
        let layouts = crate::studio::layout::variants(id).map(|(layout, _)| layout);
        assert_eq!(
            layouts.collect::<BTreeSet<_>>(),
            d.lighting.map.map(|m| m.layouts).unwrap_or_default(),
            "{name}"
        );
        // Key positions, default assignments and settings pages stay in the
        // shared tables, which are looked up by model.
        let buttons = &PRODUCTS[&id].layout().buttons;
        assert!(
            buttons
                .iter()
                .any(|b| crate::product::defaults::menu(id, &b.id).is_some()),
            "{name}"
        );
        assert!(!crate::panels::for_tab(id, "Lighting").is_empty(), "{name}");
        // The format has no field for a stock fan curve yet.
        for mode in 0..=u8::MAX {
            assert!(
                system::cooling::profile::factory(id, mode).is_none(),
                "{name} cannot show its fan curve"
            );
        }
    }
}

#[test]
fn device_file_quirks_match_the_code() {
    for (name, d) in files() {
        assert_eq!(
            d.quirks.max_fan_switch,
            system::cooling::supports_max_fan(d.model.0),
            "{name}"
        );
    }
}

/// A device behind a dock. Nothing here may send a request.
struct Paired(u16);
impl crate::link::Transport for Paired {
    fn paired_receiver(&self) -> Option<(u16, bool)> {
        Some((self.0, false))
    }
    fn send(&mut self, _: &[u8; 90]) -> Result<()> {
        panic!("Sent a request")
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        panic!("Read a reply")
    }
}

/// The table has one line for a device's receiver and all docks. What
/// differs between them is in code, and the files must agree with that.
#[test]
fn device_files_match_the_code_on_every_connection() {
    let mut docks = 0;
    for (name, d) in files() {
        let polling = d.features.polling.as_ref();
        for (via, c) in d.connections.all() {
            let id = c.id.0;
            let at = format!("{name} {via:?}");
            // Windows can only take over the lighting of a direct connection.
            assert_eq!(
                d.offers("lighting.windows_lighting", via),
                !via.paired() && dynamic_lighting::address(id).is_some(),
                "{at}"
            );
            let through = if via.paired() {
                c.through.iter().map(|r| Some(r.0)).collect()
            } else {
                vec![None]
            };
            for dock in through {
                let at = format!("{at} {dock:04X?}");
                let table = PRODUCTS[&id].controls.iter().copied().find(|c| {
                    matches!(c, Control::ProfilePolling(_) | Control::FastPolling { .. })
                });
                let with = |firmware| {
                    dock.and_then(|dock| polling::paired_mouse(id, dock, false, firmware))
                        .or(table)
                };
                let rate = |control| match control {
                    Some(Control::FastPolling { max, .. }) => {
                        Some(max.min(polling::limit(id, dock, false)))
                    }
                    _ => None,
                };
                let file = polling.and_then(|p| p.max.as_ref()?.on(via)).copied();
                assert_eq!(rate(with(None)), file, "{at}");
                assert_eq!(
                    with(None).is_some(),
                    d.offers("features.polling", via),
                    "{at}"
                );
                match polling.and_then(|p| p.newer_firmware.get(&via)) {
                    None => assert_eq!(rate(with(Some([254; 4]))), file, "{at}"),
                    Some(newer) => {
                        let version = u32::from_be_bytes(newer.from);
                        let older = (version - 1).to_be_bytes();
                        assert_eq!(rate(with(Some(older))), file, "{at}");
                        assert_eq!(rate(with(Some(newer.from))), Some(newer.max), "{at}");
                    }
                }
                let Some(dock) = dock else { continue };
                docks += 1;
                let own = &d.features.low_battery_warning;
                if let Some(own) = own.as_ref().and_then(|f| f.transaction_id.as_ref()) {
                    let link = Link {
                        pid: id,
                        io: Box::new(Paired(dock)),
                    };
                    let direct = d.connections.receiver.as_ref().map(|_| Via::Receiver);
                    let direct = own.on(direct.unwrap()).unwrap().0;
                    let expected = own.on(via).or(c.transaction_id.as_ref()).unwrap().0;
                    assert_eq!(
                        power::threshold_transactions(&link, direct).unwrap(),
                        (expected, expected),
                        "{at}"
                    );
                }
            }
        }
        // Every dock that can pair is listed, and under the right name.
        if let Some(receiver) = &d.connections.receiver {
            let listed = |c: &Option<Connection>| {
                let ids = c.iter().flat_map(|c| &c.through).map(|r| r.0);
                ids.collect::<BTreeSet<_>>()
            };
            let (mats, others) = crate::pairing::RECEIVERS
                .iter()
                .map(|r| r.0)
                .filter(|&r| crate::pairing::supports(r, receiver.id.0))
                .partition::<BTreeSet<_>, _>(|&r| r == 0xcf);
            assert_eq!(listed(&d.connections.dock), others, "{name}");
            assert_eq!(listed(&d.connections.hyperflux), mats, "{name}");
        }
    }
    assert_eq!(docks, 6, "The mouse has four docks and the keyboard two");
}

#[test]
fn a_connection_can_lack_a_feature_or_have_its_own_settings() {
    let mouse = include_str!("../../../../devices/models/basilisk-v3-pro.toml");
    let edit = |from: &str, to: &str| {
        assert!(mouse.contains(from), "{from}");
        Device::parse(&mouse.replacen(from, to, 1)).map(|d| d.catalog().unwrap())
    };
    let columns = |row: &str| row.split('\t').map(str::to_owned).collect::<Vec<_>>();
    let rows = edit(
        r#"battery = { status = "known" }"#,
        r#"battery = { status = { cable = "none", receiver = "known", dock = "known", hyperflux = "known" } }"#,
    )
    .unwrap();
    assert_eq!(columns(&rows[0])[8], "-", "No battery reading on a cable");
    assert_eq!(columns(&rows[1])[8], "1F");
    let rows = edit(
        "max = 30000",
        "max = { cable = 30000, receiver = 20000, dock = 20000, hyperflux = 20000 }",
    )
    .unwrap();
    assert_eq!(columns(&rows[0])[5], "30000");
    assert_eq!(columns(&rows[1])[5], "20000");
    let error = edit("max = 30000", "max = { cable = 30000 }").unwrap_err();
    assert!(error.to_string().contains("dpi max names"), "{error}");
}

#[test]
fn device_files_with_mistakes_are_refused() {
    let mouse = include_str!("../../../../devices/models/basilisk-v3-pro.toml");
    let laptop = include_str!("../../../../devices/models/blade-16-2023.toml");
    let keyboard = include_str!("../../../../devices/models/huntsman-elite.toml");
    let dpi = r#"["features.dpi"]"#;
    for (good, from, to, message) in [
        (mouse, "max = 30000", "maximum = 30000", "unknown field"),
        (mouse, "dpi_stages", "dpi_steps", "unknown field"),
        (mouse, r#""profile""#, r#""turbo""#, "unknown variant"),
        (mouse, r#""rz25""#, r#""rz52""#, "unknown variant"),
        (
            mouse,
            r#"wheel = { status = "known" }"#,
            "wheel = {}",
            "missing field",
        ),
        (mouse, r#"id = "00AB""#, r#"id = "AB""#, "is not an ID"),
        (mouse, r#"= "FF""#, r#"= "42""#, "known transaction ID"),
        (
            mouse,
            r#"model = "00AA""#,
            r#"model = "00AF""#,
            "model's own ID",
        ),
        (mouse, "format = 1", "format = 2", "Unknown format"),
        (mouse, r#""CycleDown", ""#, r#""CycleDown,"#, "each action"),
        (keyboard, "cable = {", "built_in = {", "built_in"),
        // A status can neither exceed nor hide what the tests show.
        (
            mouse,
            r#"cable = "known""#,
            r#"cable = "confirmed""#,
            "show None",
        ),
        (mouse, r#"cable = "known", "#, "", "names {Receiver"),
        (
            mouse,
            r#"dock = "fast""#,
            r#"dock = "profile""#,
            "needs a maximum",
        ),
        (mouse, "max = 8000", "max = 2000", "must raise the maximum"),
        (mouse, r#", through = ["00CF"]"#, "", "Only a dock"),
        (
            mouse,
            r#"receiver = "confirmed""#,
            r#"receiver = "guess""#,
            "Some(Confirmed)",
        ),
        (
            mouse,
            r#"receiver = "confirmed""#,
            r#"receiver = "none""#,
            "Some(Confirmed)",
        ),
        (
            mouse,
            r#"result = "works""#,
            r#"result = "reads""#,
            "show None",
        ),
        (
            mouse,
            r#"result = "works""#,
            r#"result = "fails""#,
            "Some(Broken)",
        ),
        (
            laptop,
            r#"status = "broken""#,
            r#"status = "known""#,
            "Some(Broken)",
        ),
        (
            mouse,
            r#"connection = "receiver""#,
            r#"connection = "bluetooth""#,
            "without controls",
        ),
        (mouse, dpi, r#"["features.game_mode"]"#, "does not have"),
        (mouse, dpi, "[]", "what it covers"),
        (mouse, "2026-12-20", "2026-20-12", "Write a date"),
    ] {
        assert!(good.contains(from), "{from}");
        let error = match Device::parse(&good.replacen(from, to, 1)) {
            Ok(_) => panic!("Accepted {to}"),
            Err(e) => format!("{e:#}"),
        };
        assert!(error.contains(message), "{to}: {error}");
    }
}
