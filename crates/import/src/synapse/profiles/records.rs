//! Enumerate live records within the same device and account as their index.
//! Reject malformed profiles individually, never select an entry by name alone.
use super::*;

pub(super) struct Record {
    pub data: Value,
    pub active: bool,
}

pub(super) fn summary(warnings: &[String]) -> String {
    match warnings.len() {
        0 => String::new(),
        1 => format!("\n1 import warning\n{}", warnings[0]),
        n => format!("\n{n} import warnings\n{}", warnings.join("\n")),
    }
}

fn decode(docs: &[Value], root: &str, id: &str) -> Result<Value> {
    let path = format!("{root}{id}");
    let mut rows = docs.iter().filter(|d| d["path"] == path);
    let data = body(rows.next().context("Incomplete profile index")?)?;
    ensure!(rows.next().is_none(), "Ambiguous profile ID");
    ensure!(data["guid"] == id, "Inconsistent profile ID");
    validated(data)
}
pub(super) fn validated(data: Value) -> Result<Value> {
    ensure!(
        data["name"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && s.len() <= 512 && !s.contains('\0')),
        "Invalid profile name"
    );
    ensure!(
        data["mappings"].is_null() || data["mappings"].is_array(),
        "Invalid button list"
    );
    ensure!(
        data["sidePanelMappings"].is_null()
            || data["sidePanelMappings"]
                .as_object()
                .is_some_and(|panels| panels.values().all(Value::is_array)),
        "Invalid button panels"
    );
    Ok(data)
}

pub(super) fn read(docs: &[Value], pid: u16, warnings: &mut Vec<String>) -> Vec<Record> {
    let mut records = Vec::new();
    let suffix = format!("/devices/{pid}/profiles/");
    for folder in docs
        .iter()
        .filter(|d| d["path"].as_str().is_some_and(|s| s.ends_with(&suffix)))
    {
        let root = folder["path"].as_str().unwrap();
        let device = root.strip_suffix("profiles/").unwrap();
        let meta = format!("{device}deviceMetadatas/");
        let active = docs
            .iter()
            .filter(|d| d["path"].as_str().is_some_and(|s| s.starts_with(&meta)))
            .filter_map(|d| body(d).ok())
            .find_map(|d| d["activeProfileGuid"].as_str().map(str::to_owned));
        let Some(ids) = folder["common"]["itemsMap"].as_object() else {
            warnings.push(format!("Skipped {pid:04X} · missing profile index"));
            continue;
        };
        // Device-wide calibration, power and sound settings live in main.json
        // beside profiles/. Per-profile values always take precedence.
        let path = format!("{device}main.json");
        let shared = docs
            .iter()
            .find(|d| d["path"] == path)
            .and_then(|node| body(node).ok())
            .filter(|d| d["productId"].is_null() || d["productId"] == pid);
        for (id, live) in ids {
            if live != true {
                continue;
            }
            match decode(docs, root, id) {
                Ok(mut data) => {
                    if pid == 708
                        && let Some(shared) = &shared
                    {
                        // Pro Type Ergo keeps shared settings above the app profiles.
                        for k in [
                            "brightness",
                            "switchOffLighting",
                            "quickEffects",
                            "gamingMode",
                            "pollingRate",
                            "pollingRateWireless",
                            "functionKeyPrimary",
                        ] {
                            if data.get(k).is_none()
                                && let Some(value) = shared.get(k)
                            {
                                data[k] = value.clone();
                            }
                        }
                    }
                    if let Some(shared) = &shared {
                        for k in [
                            "calibration",
                            "powerSaving",
                            "powerSavingValue",
                            "lowPowerMode",
                            "lowBatteryEffects",
                            "dimLighting",
                            "configurableVoicePrompt",
                            "audioVoicePromptControl",
                            "micSideTone",
                            "micVolume",
                            "volume",
                            "notDisturb",
                        ] {
                            if data.get(k).is_none()
                                && let Some(v) = shared.get(k)
                            {
                                data[k] = v.clone();
                            }
                        }
                    }
                    records.push(Record {
                        data,
                        active: active.as_ref() == Some(id),
                    });
                }
                Err(e) => warnings.push(format!("Skipped {pid:04X} profile · {e:#}")),
            }
        }
    }
    records
}
