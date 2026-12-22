//! Match editor records by GUID before using the final, conflict-resolved
//! library name. A label in an old folder record must never rewire a macro.
use super::*;
use crate::model::folders::Folder;
use std::collections::BTreeSet;
#[derive(Default)]
struct Entries {
    placed: BTreeMap<String, Option<Folder>>,
    dates: BTreeMap<String, u64>,
    folders: BTreeMap<Folder, u64>,
}

// editorProfiles uses milliseconds since 1970. Never infer a date from
// a GUID, a file name or the modification time of the database.
fn created(node: &Value) -> Option<u64> {
    let d = &node["date"];
    d.as_u64()
        .or_else(|| d.as_str()?.parse().ok())
        .or_else(|| d.as_f64().filter(|n| n.fract() == 0.).map(|n| n as u64))
        .filter(|v| (1..=253_402_300_799_999).contains(v))
}
fn walk(node: &Value, at: &mut Folder, by_guid: &BTreeMap<String, String>, out: &mut Entries) {
    if let Some(entries) = node.as_array().or_else(|| node["profiles"].as_array()) {
        for entry in entries {
            walk(entry, at, by_guid, out);
        }
    } else if node["type"] == "folder" {
        if at.len() >= 16 {
            return;
        }
        if let (Some(name), Some(children)) = (node["name"].as_str(), node["childs"].as_array()) {
            at.push(name.to_owned());
            if let Some(date) = created(node) {
                out.folders.entry(at.clone()).or_insert(date);
            }
            for item in children {
                walk(item, at, by_guid, out);
            }
            at.pop();
        }
    } else if let Some(id) = node["guid"].as_str().or_else(|| node.as_str())
        && let Some(name) = by_guid.get(id)
    {
        if let Some(date) = created(node) {
            out.dates
                .entry(name.clone())
                .and_modify(|old| *old = (*old).min(date))
                .or_insert(date);
        }
        if at.is_empty() {
            return;
        }
        out.placed
            .entry(name.clone())
            .and_modify(|p| {
                if p.as_ref() != Some(at) {
                    *p = None;
                }
            })
            .or_insert_with(|| Some(at.clone()));
    }
}
pub(super) fn collect(rows: &[Value], names: &BTreeMap<String, String>) -> Folders {
    let mut found = Entries::default();
    for row in rows {
        if !row["path"]
            .as_str()
            .is_some_and(|s| s.contains("/macro/editorProfiles"))
        {
            continue;
        }
        let Some(body) = row["common"]["body"]
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
        else {
            continue;
        };
        let payload = &body["payload"];
        let inner = payload
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok());
        walk(
            inner.as_ref().unwrap_or(payload),
            &mut vec![],
            names,
            &mut found,
        );
    }
    let mut folders = Folders {
        created: found.dates,
        ..Default::default()
    };
    for (name, path) in found.placed {
        if let Some(p) = path {
            folders.attach(&name, &p);
        }
    }
    folders.folder_dates = found
        .folders
        .into_iter()
        .filter(|(p, _)| folders.paths.contains(p))
        .collect();
    folders
}
pub(super) fn from_records(rows: &[Value], macros: &[Value]) -> Folders {
    let mut seen = BTreeSet::new();
    let mut unique = BTreeMap::new();
    for m in macros {
        if let (Some(id), Some(name)) = (m["guid"].as_str(), m["name"].as_str())
            && !id.is_empty()
        {
            if seen.insert(id) {
                unique.insert(id.into(), name.into());
            } else {
                unique.remove(id);
            }
        }
    }
    collect(rows, &unique)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn row(child: Value) -> Value {
        let payload = json!({"type":"folder","name":"Games","childs":[{"type":"folder","name":"Keys","childs":[child]}]});
        json!({"path":"/macro/editorProfiles/group","common":{"body":json!({"payload":payload.to_string()}).to_string()}})
    }
    #[test]
    fn import_preserves_creation_order_across_renames_at_root_and_in_folders() {
        let docs = [
            row(json!({"type":"file","guid":"x","date":500})),
            json!({"path":"/macro/editorProfiles/group","common":{"body":json!({"payload":[{"type":"file","guid":"y","date":1234.0}]}).to_string()}}),
        ];
        let entries = [
            json!({"guid":"x","name":"One"}),
            json!({"guid":"y","name":"Two"}),
        ];
        let f = from_records(&docs, &entries);
        assert_eq!(f.created["One"], 500);
        assert_eq!(f.created["Two"], 1234);
        let mut target = Folders::default();
        let new = [Sequence {
            name: "One (2)".into(),
            ..Default::default()
        }];
        target.import(&f, &new, Some(&BTreeMap::from([("One", "One (2)".into())])));
        assert_eq!(
            target.created,
            BTreeMap::from([("One (2)".to_owned(), 500)])
        );
        target.validate(&new).unwrap();
    }
    #[test]
    fn only_a_unique_guid_can_place_the_new_macro() {
        let r = row(json!({"type":"file","guid":"x","name":"wrong"}));
        let docs = [r.clone(), row(json!("missing"))];
        let original = json!({"guid":"x","name":"Jump"});
        let f = from_records(&docs, std::slice::from_ref(&original));
        assert_eq!(f.entries["Jump"], ["Games", "Keys"]);
        assert!(from_records(&[r], &[original.clone(), original]).is_empty());
        let mut target = Folders::default();
        target.import(
            &f,
            &[Sequence {
                name: "Jump (2)".into(),
                ..Default::default()
            }],
            Some(&BTreeMap::from([("Jump", "Jump (2)".into())])),
        );
        assert!(!target.entries.contains_key("Jump"));
        assert_eq!(target.entries["Jump (2)"], ["Games", "Keys"]);
    }
}
