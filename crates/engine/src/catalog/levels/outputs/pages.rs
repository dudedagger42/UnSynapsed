//! Default-audio banners are per tab. The physical product, the selected OS
//! endpoint and the previous default must all still match after a click.
use super::{
    Flow, Key, List,
    routing::{Command, route},
};
use anyhow::{Result, ensure};

pub fn prompt(model: u16, tab: &str) -> Option<Flow> {
    let available = match model {
        1306 | 1308 | 1310 | 1312 | 1313 | 1319 | 1320 | 1321 | 1331 | 1337 | 1339 | 1353
        | 1364 | 1365 | 1383 | 1387 | 1390 | 1411 | 1412 => {
            matches!(tab, "Sound" | "Enhancement" | "Mic" | "Demo")
        }
        1325 => matches!(tab, "Sound" | "Enhancement" | "Mic"),
        1330 | 1370 | 1372 | 1374 | 1443 => tab == "Sound",
        1392 | 1442 => matches!(tab, "Sound" | "Surround" | "Demo"),
        1398 | 1401 | 1427 | 2638 | 2641 | 4124 | 4126 => matches!(
            tab,
            "Sound" | "Calibration" | "Enhancement" | "Mic" | "Power" | "Demo"
        ),
        1404 | 2644 | 4130 => matches!(tab, "Sound" | "Mic" | "Power"),
        1415 => matches!(
            tab,
            "Sound" | "Enhancement" | "Mic" | "Lighting" | "Power" | "Demo"
        ),
        _ => false,
    };
    available.then_some(if tab == "Mic" {
        Flow::Capture
    } else {
        Flow::Playback
    })
}
pub fn volume_mixer(model: u16, tab: &str) -> bool {
    match tab {
        "Sound" => {
            matches!(model,694..=696|709..=711|736|737|777|1303|1304|1313|1318..=1321|1325|1328|1330..=1332|1335|1337|1339|1352..=1354|1364|1365|1370|1372|1374|1376|1378|1383|1387|1389|1390|1392|1396|1398|1401|1404|1406|1407|1411|1412|1415|1420|1427|1439|1442..=1444|1451|1453|1459|1462|1465|2638|2641|2644|2657|2660|2664|2668|2689|3922|3942|4124|4126|4130)
        }
        "Audio" => matches!(model, 3872 | 3873),
        _ => false,
    }
}

pub struct Request {
    pub pid: u16,
    pub flow: Flow,
    pub select: Option<(Key, Key)>,
}
impl Request {
    pub fn run(&self) -> Result<List> {
        let pid = self.pid;
        let p = crate::catalog::PRODUCTS
            .get(&pid)
            .ok_or_else(|| anyhow::anyhow!("Unknown audio product."))?;
        ensure!(
            !p.bluetooth
                && p.tabs()
                    .iter()
                    .any(|tab| prompt(p.model, tab) == Some(self.flow)),
            "This device has no matching audio panel."
        );
        let command = match self.select {
            Some((active, target)) => Command::Product {
                pid,
                active,
                target,
            },
            None => Command::Read,
        };
        Ok(route(self.flow, command)?.list)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_microphone_tabs_offer_input_changes() {
        let mut prompts = 0;
        let mut mixers = 0;
        for model in 0..=0x1100 {
            if prompt(model, "Sound") == Some(Flow::Playback) {
                prompts += 1;
            }
            if volume_mixer(model, "Sound") || volume_mixer(model, "Audio") {
                mixers += 1;
            }
        }
        assert_eq!((prompts, mixers), (38, 74));
        assert_eq!(prompt(1306, "Sound"), Some(Flow::Playback));
        assert_eq!(prompt(1306, "Mic"), Some(Flow::Capture));
        assert_eq!(prompt(1374, "Sound"), Some(Flow::Playback));
        assert_eq!(prompt(1374, "Mic"), None);
        assert_eq!(prompt(1398, "Calibration"), Some(Flow::Playback));
        assert_eq!(prompt(1451, "Mic"), None);
        assert_eq!(prompt(1398, "Customize"), None);
    }
}
