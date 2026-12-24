//! Razer services keep writing colors after Synapse closes. Look for them by
//! process name and tell the user. Never stop, change or open a process.
//! UnSynapsed hosts its own Chroma REST service for games on port 54235. An
//! open port or a REST answer therefore says nothing about Razer's software,
//! so neither is used here.
use std::{
    collections::BTreeSet,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

const CHROMA: &str = "Razer Chroma";
const SYNAPSE: &str = "Razer Synapse";
const PROGRAMS: [(&str, &str); 6] = [
    ("RzSDKServer.exe", CHROMA),
    ("RzChromaStreamServer.exe", CHROMA),
    ("RazerAppEngine.exe", SYNAPSE),
    ("Razer Synapse 3.exe", SYNAPSE),
    ("Razer Synapse Service.exe", SYNAPSE),
    ("Razer Synapse Service Process.exe", SYNAPSE),
];
type Found = BTreeSet<&'static str>;

fn matches(name: &str) -> Option<&'static str> {
    PROGRAMS
        .iter()
        .find(|(program, _)| program.eq_ignore_ascii_case(name))
        .map(|p| p.1)
}
fn describe(found: &Found) -> Option<String> {
    (!found.is_empty()).then(|| {
        let mut text = format!(
            "{} {} running and can replace these colors. Close Razer software if effects do not stay.",
            found.iter().copied().collect::<Vec<_>>().join(" and "),
            if found.len() == 1 { "is" } else { "are" }
        );
        if found.contains(CHROMA) {
            text.push_str(" Razer Chroma can also occupy port 54235, which UnSynapsed needs for game lighting.");
        }
        text
    })
}
fn scan() -> Found {
    let mut found = Found::new();
    // Tests must not depend on what this computer runs.
    if !crate::TEST_SUPPORT {
        let _ = crate::games::list(|name, _, _| found.extend(matches(name)));
    }
    found
}
/// Other lighting programs worth naming in a device report. The Chroma SDK
/// service only starts the SDK server when a game asks. It runs all the time
/// once installed and sets no colors itself, so it is no reason to warn.
const OTHERS: [(&str, &str); 5] = [
    ("RzSDKService.exe", "Razer Chroma SDK Service"),
    ("OpenRGB.exe", "OpenRGB"),
    ("SignalRgb.exe", "SignalRGB"),
    ("iCUE.exe", "iCUE"),
    ("LightingService.exe", "ASUS Lighting Service"),
];
/// Known lighting programs that run now. Never names any other program.
pub fn running() -> Found {
    let mut found = Found::new();
    if !crate::TEST_SUPPORT {
        let _ = crate::games::list(|name, _, _| found.extend(known(name)));
    }
    found
}
fn known(name: &str) -> Option<&'static str> {
    matches(name).or_else(|| {
        OTHERS
            .iter()
            .find(|(program, _)| program.eq_ignore_ascii_case(name))
            .map(|p| p.1)
    })
}
/// Look once and wait for the answer.
pub(super) fn check() -> Option<String> {
    describe(&scan())
}

struct Last {
    asked: Option<Instant>,
    found: Found,
}
static LAST: Mutex<Last> = Mutex::new(Last {
    asked: None,
    found: Found::new(),
});
/// The latest answer, refreshed in the background while a screen shows it.
pub fn warning() -> Option<String> {
    let mut last = LAST.lock().ok()?;
    if last
        .asked
        .is_none_or(|t| t.elapsed() >= Duration::from_secs(5))
    {
        last.asked = Some(Instant::now());
        thread::spawn(|| {
            let found = scan();
            if let Ok(mut last) = LAST.lock() {
                last.found = found;
            }
        });
    }
    describe(&last.found)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_known_lighting_software_is_named() {
        assert_eq!(matches("rzsdkserver.EXE"), Some(CHROMA));
        assert_eq!(matches("RazerAppEngine.exe"), Some(SYNAPSE));
        for other in ["GameManagerService3.exe", "RzSDK.exe", ""] {
            assert_eq!(matches(other), None);
        }
        // Our own Chroma service runs inside this program.
        for own in ["UnSynapsed.exe", "unsynapsed.exe", "UnSynapsed"] {
            assert_eq!(matches(own), None);
        }
        // Installed with Chroma and always running, even without Synapse.
        assert_eq!(matches("RzSDKService.exe"), None);
        assert_eq!(known("rzsdkservice.exe"), Some("Razer Chroma SDK Service"));
        assert_eq!(known("openrgb.exe"), Some("OpenRGB"));
        assert_eq!(known("SecretGame.exe"), None);
        assert_eq!(describe(&Found::new()), None);
        let text = describe(&[SYNAPSE, CHROMA].into()).unwrap();
        assert!(text.starts_with("Razer Chroma and Razer Synapse are running"));
        assert!(text.contains("54235"));
        assert!(!describe(&[SYNAPSE].into()).unwrap().contains("54235"));
        // Tests never look at the processes of this computer.
        assert_eq!(check(), None);
        assert_eq!(warning(), None);
    }
}
