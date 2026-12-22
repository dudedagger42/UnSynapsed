//! Portable Synapse 4 profile documents. These are local JSON files.
//! Decode only the explicit profile and macro records. The vendor's
//! per-record checksum detects corruption, it does not authenticate a file.
use super::*;
use crate::{
    catalog::PRODUCTS,
    profile_file::{Choice, Options},
};
use base64::prelude::*;
use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Deserialize)]
struct Document {
    #[serde(rename = "productId")]
    product_id: u16,
    profiles: Vec<Envelope>,
    #[serde(default)]
    macros: Vec<Envelope>,
}
#[derive(Deserialize)]
struct Envelope {
    name: String,
    payload: String,
    hash: String,
}
impl Envelope {
    fn unpack(self) -> Result<Value> {
        ensure!(
            !self.name.trim().is_empty() && self.name.len() <= 512 && !self.name.contains('\0'),
            "Invalid name"
        );
        let encoded = self
            .payload
            .trim_end_matches('=')
            .replace('-', "+")
            .replace('_', "/");
        let bytes = BASE64_STANDARD_NO_PAD.decode(encoded)?;
        let mut obj: serde_json::Map<String, Value> = serde_json::from_slice(&bytes)?;
        obj.remove("hash");
        obj.remove("gamemode");
        let canonical = serde_json_canonicalizer::to_vec(&obj)?;
        ensure!(
            format!("{:x}", md5::compute(canonical)) == self.hash,
            "Checksum mismatch for “{}”",
            self.name
        );
        obj.remove("appEngine");
        obj.insert("name".to_string(), Value::String(self.name));
        let data = Value::Object(obj);
        ensure!(
            data["guid"]
                .as_str()
                .is_some_and(|s| !s.is_empty() && s.len() <= 256 && !s.contains('\0')),
            "Missing binding identifier"
        );
        Ok(data)
    }
}

#[derive(Clone)]
pub struct Package {
    profiles: Vec<Value>,
    macros: Vec<Value>,
}
fn groups(data: &mut Value, mut visit: impl FnMut(&mut Vec<Value>)) {
    if let Some(rows) = data.get_mut("mappings").and_then(Value::as_array_mut) {
        visit(rows);
    }
    if let Some(panels) = data
        .get_mut("sidePanelMappings")
        .and_then(Value::as_object_mut)
    {
        for rows in panels.values_mut().filter_map(Value::as_array_mut) {
            visit(rows);
        }
    }
    if let Some(maps) = data.get_mut("keymaps").and_then(Value::as_array_mut) {
        for m in maps {
            if let Some(rows) = m.get_mut("mappings").and_then(Value::as_array_mut) {
                visit(rows);
            }
        }
    }
}
fn reference(row: &Value) -> Option<&str> {
    row["macroGroup"]["guid"].as_str().filter(|s| !s.is_empty())
}

impl Package {
    pub fn open(data: &[u8], options: &mut Options) -> Result<Self> {
        let doc: Document = serde_json::from_slice(data)?;
        let product = PRODUCTS
            .get(&doc.product_id)
            .context("This file targets an unknown device")?;
        let pid = product.model;
        ensure!(
            matches!(pid, WIRED | DOCK) || PRODUCTS.get(&pid).is_some_and(can_import),
            "This model has no readable profile fields"
        );
        options.model = pid;
        ensure!(
            !doc.profiles.is_empty() && doc.profiles.len() <= 512 && doc.macros.len() <= 4096,
            "Invalid number of profiles or macros"
        );
        let mut profiles = Vec::new();
        let mut macros = Vec::new();
        let mut names = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for (i, entry) in doc.macros.into_iter().enumerate() {
            let mut m = match entry.unpack() {
                Ok(m) => m,
                Err(e) => {
                    options
                        .warnings
                        .push(format!("Skipped macro {} · {e:#}", i + 1));
                    continue;
                }
            };
            let id = m["guid"].as_str().unwrap().to_owned();
            ensure!(
                names
                    .insert(id, m["name"].as_str().unwrap().to_owned())
                    .is_none(),
                "Ambiguous macro identifier"
            );
            for k in [
                "sourceScreen",
                "sourceScale",
                "playbackTiming",
                "legacyWheel",
            ] {
                m.as_object_mut().unwrap().remove(k);
            }
            let rows = m["macroEvents"].as_array().context("Missing macro rows")?;
            ensure!(rows.len() <= 100_000, "Too many editor rows");
            for row in rows {
                if row["Type"] == 3 {
                    let mode = &m["macroEvents"][0]["recordProfile"]["mmtSetting"];
                    options.movement = true;
                    options.assume_screen |= mode.is_null();
                }
                if row["Type"] == 2
                    && matches!(row["MouseEvent"]["MouseButton"].as_i64(), Some(6 | 7))
                    && row["MouseEvent"]["State"].is_null()
                {
                    options.wheel = true;
                }
            }
            macros.push(m);
        }
        for (i, entry) in doc.profiles.into_iter().enumerate() {
            let mut data = match entry.unpack().and_then(records::validated) {
                Ok(d) => d,
                Err(e) => {
                    options
                        .warnings
                        .push(format!("Skipped profile {} · {e:#}", i + 1));
                    continue;
                }
            };
            ensure!(
                seen.insert(data["guid"].as_str().unwrap().to_owned()),
                "Duplicate profile identifier"
            );
            let mut choice = Choice::new(data["name"].as_str().unwrap());
            let mut refs = BTreeSet::new();
            groups(&mut data, |rows| {
                for r in rows {
                    if let Some(id) = reference(r) {
                        refs.insert(id.to_string());
                    }
                }
            });
            for key in refs {
                if let Some(name) = names.get(&key) {
                    choice.add(&key, name);
                } else {
                    options.warnings.push(format!(
                        "{} · missing macro. Its assignment will be omitted.",
                        choice.name
                    ));
                    choice.missing.insert(key);
                }
            }
            options.rows.push(choice);
            profiles.push(data);
        }
        ensure!(
            !profiles.is_empty(),
            "No readable profiles. {}",
            options.warnings.join("\n")
        );
        if options.movement {
            let view = super::super::xml::movement::Canvas::local();
            options.screen = view.screen.unwrap_or_default();
            options.scale = view.scale;
        }
        options.timing = true;
        Ok(Self { profiles, macros })
    }
    pub fn merge(
        mut self,
        options: &Options,
        lib: &Library,
        choices: &reuse::Choices,
    ) -> Result<(Library, String)> {
        let mut records = Vec::new();
        for (mut data, choice) in self.profiles.into_iter().zip(&options.rows) {
            if !choice.enabled {
                continue;
            }
            let skip = choice.omissions();
            groups(&mut data, |rows| {
                rows.retain(|row| reference(row).is_none_or(|id| !skip.contains(id)))
            });
            records.push(records::Record {
                data,
                active: false,
            });
        }
        ensure!(!records.is_empty(), "Select at least one profile");
        for m in &mut self.macros {
            if options.movement {
                ensure!(
                    options.screen.iter().all(|n| (1..=131072).contains(n))
                        && (0.25..=8.).contains(&options.scale),
                    "Check the source screen size and scaling"
                );
                m["sourceScreen"] = serde_json::to_value(options.screen)?;
                m["sourceScale"] = Value::from(options.scale);
            }
            m["legacyWheel"] = Value::Bool(options.legacy);
            m["playbackTiming"] = Value::Bool(options.timing);
        }
        let mut batch = Batch::new(lib, choices);
        let pid = options.model;
        if matches!(pid, WIRED | DOCK) {
            let target = if pid == WIRED {
                Target::Mouse
            } else {
                Target::Dock
            };
            merge_target(pid, target, &records, &self.macros, &mut batch);
        } else {
            let p = PRODUCTS.get(&pid).context("Unknown product")?;
            merge_catalog(p, &records, &self.macros, &mut batch)?;
        }
        batch.session.verify()?;
        ensure!(
            batch.accepted > 0,
            "No supported profiles. {}",
            batch.warnings.join("\n")
        );
        for m in &self.macros {
            if let Some(name) = batch.names.get(m["guid"].as_str().unwrap())
                && m["name"] != *name
            {
                batch
                    .renamed
                    .push(format!("Macro · {} → {name}", m["name"].as_str().unwrap()));
            }
        }
        batch.renamed.extend(batch.warnings);
        Ok((batch.out, batch.renamed.join("\n")))
    }
}
