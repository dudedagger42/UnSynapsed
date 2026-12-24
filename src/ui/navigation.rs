//! Stable IDs are used only where the preferences format requires them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub(super) enum Screen {
    Dashboard = 0,
    Customize = 1,
    Macro = 2,
    Performance = 3,
    Scrolling = 4,
    Lighting = 5,
    Power = 6,
    Profiles = 7,
    Calibration = 8,
    DockLighting = 9,
    Games = 10,
    Settings = 11,
    GamerRoom = 12,
    Devices = 13,
    Shortcuts = 14,
    Pairing = 15,
    LinkedDevices = 16,
    General = 17,
    Product = 18,
    Modules = 19,
}

/// The active top-level tab. These groups are UI state, never persisted IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Workspace {
    Dashboard,
    Studio,
    Macros,
    Games,
    Settings,
    Product,
    Mouse,
    Dock,
}

impl Screen {
    const ALL: [Self; 20] = [
        Self::Dashboard,
        Self::Customize,
        Self::Macro,
        Self::Performance,
        Self::Scrolling,
        Self::Lighting,
        Self::Power,
        Self::Profiles,
        Self::Calibration,
        Self::DockLighting,
        Self::Games,
        Self::Settings,
        Self::GamerRoom,
        Self::Devices,
        Self::Shortcuts,
        Self::Pairing,
        Self::LinkedDevices,
        Self::General,
        Self::Product,
        Self::Modules,
    ];
    pub(super) fn from_id(id: usize) -> Option<Self> {
        Self::ALL.into_iter().find(|page| *page as usize == id)
    }

    pub(super) fn group(self) -> Workspace {
        match self {
            Self::Dashboard | Self::Devices | Self::Modules | Self::Shortcuts => {
                Workspace::Dashboard
            }
            Self::GamerRoom => Workspace::Studio,
            Self::Macro => Workspace::Macros,
            Self::Games | Self::LinkedDevices => Workspace::Games,
            Self::Settings | Self::Profiles | Self::General => Workspace::Settings,
            Self::DockLighting | Self::Pairing => Workspace::Dock,
            Self::Product => Workspace::Product,
            Self::Customize
            | Self::Performance
            | Self::Scrolling
            | Self::Lighting
            | Self::Power
            | Self::Calibration => Workspace::Mouse,
        }
    }

    /// Dedicated receivers and direct connections have their own editors.
    /// Other transports for the same model still use the catalog page.
    pub(super) fn dedicated(pid: u16) -> Option<Self> {
        let route = crate::model::ROUTES.iter().find(|r| r.pid == pid)?;
        Some(if route.paired().is_some() {
            Self::Pairing
        } else {
            Self::Customize
        })
    }
}
