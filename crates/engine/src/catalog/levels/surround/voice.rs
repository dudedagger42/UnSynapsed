//! Foreground mic monitoring. The route is ephemeral and cannot come from a
//! profile, an imported shortcut or a previously selected default device.
use super::super::{Channel, Flow, PRODUCTS, binding};
use super::{Route, backend, outputs};
use anyhow::{Context, Result, ensure};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub eq: [i8; 10],
    pub hz: [u16; 10],
    pub denoise: u8,
    pub clarity: u8,
    pub normalize: u8,
    pub gate: u8,
}
impl Plan {
    pub(super) fn valid(&self) -> bool {
        [self.denoise, self.clarity, self.normalize, self.gate]
            .iter()
            .all(|v| *v <= 100)
            && self
                .eq
                .iter()
                .zip(self.hz)
                .all(|(v, h)| (-12..=12).contains(v) && (*v == 0 || (20..=20000).contains(&h)))
    }
}
pub fn supported(pid: u16) -> bool {
    PRODUCTS.get(&pid).is_some_and(|p| {
        matches!(p.family, "Audio" | "Earbuds" | "Audio earphones")
            && !matches!(p.model, 1389 | 1459 | 1465 | 2644 | 4130)
            && (binding(p, Flow::Capture)
                .is_some_and(|b| b.tab == "Mic" && b.group == "Microphone")
                || crate::catalog::microphone::known(pid))
    })
}
pub fn route(pid: u16, input: &Channel, output: outputs::Key) -> Route {
    Route {
        pid,
        front: None,
        rear: Some(output),
        source: Some(outputs::key(&input.id)),
    }
}
pub(super) fn ready(r: Route, list: &outputs::List) -> bool {
    supported(r.pid)
        && r.front.is_none()
        && r.source.is_some()
        && list
            .available
            .iter()
            .any(|o| o.pid == Some(r.pid) && Some(o.key) == r.rear)
}
#[derive(Debug, PartialEq)]
pub(super) struct Input {
    pub name: String,
    #[cfg(target_os = "linux")]
    pub index: u32,
}
fn choose(r: Route, inputs: Vec<Channel>) -> Result<Channel> {
    let mut selected = inputs
        .into_iter()
        .filter(|c| Some(outputs::key(&c.id)) == r.source);
    let ch = selected.next().context("The microphone disconnected.")?;
    ensure!(selected.next().is_none(), "Choose one microphone.");
    ensure!(ch.muted != Some(true), "Unmute the microphone first.");
    Ok(ch)
}
pub(super) fn resolve(r: Route) -> Result<Input> {
    let ch = choose(r, backend::list(r.pid, Flow::Capture)?)?;
    #[cfg(windows)]
    let name = ch.id.rsplit_once('|').map(|(_, id)| id);
    #[cfg(target_os = "macos")]
    let name = ch.id.split_once(':').map(|(_, uid)| uid);
    #[cfg(target_os = "linux")]
    let (index, name) = {
        let (prefix, order) = ch.id.rsplit_once(':').context("Invalid channel list")?;
        ensure!(!order.is_empty(), "Missing microphone channels");
        let (prefix, id) = prefix.rsplit_once(':').context("Invalid source")?;
        ensure!(
            id.starts_with("alsa_input.") && !id.ends_with(".monitor"),
            "Choose a hardware microphone."
        );
        (
            prefix
                .rsplit_once(':')
                .context("Invalid source index")?
                .1
                .parse::<u32>()?,
            Some(id),
        )
    };
    let name = name
        .filter(|s| !s.is_empty())
        .context("Microphone ID unavailable")?
        .to_owned();
    Ok(Input {
        name,
        #[cfg(target_os = "linux")]
        index,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn microphone_must_be_selected_unique_unmuted_and_still_connected() {
        let ch = Channel {
            id: "chosen".into(),
            label: "Mic".into(),
            levels: vec![0.5],
            muted: Some(false),
        };
        let r = route(1398, &ch, [7; 32]);
        assert!(supported(1398));
        assert!(!supported(1459));
        assert!(choose(r, vec![]).is_err());
        assert!(choose(r, vec![ch.clone(), ch.clone()]).is_err());
        assert!(
            choose(
                r,
                vec![Channel {
                    muted: Some(true),
                    ..ch.clone()
                }]
            )
            .is_err()
        );
        assert!(
            choose(
                r,
                vec![Channel {
                    id: "default".into(),
                    ..ch.clone()
                }]
            )
            .is_err()
        );
        assert_eq!(choose(r, vec![ch.clone()]).unwrap(), ch);
    }
}
