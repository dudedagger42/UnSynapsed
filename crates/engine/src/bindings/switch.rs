//! Desktop macro actions. An index in another app's profile or scene
//! list is not an identity in this library. Retain the source fields for
//! review until the user picks a specific local target.
use crate::{
    model::Slot,
    studio::{Output, Program},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scene {
    pub target: Output,
    pub name: String,
    pub revision: [u8; 32],
}
impl Scene {
    pub fn action(&self) -> Action {
        Action::Lighting {
            target: self.target,
            name: self.name.clone(),
            revision: self.revision,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Choose {
        lighting: bool,
        source: serde_json::Value,
    },
    Profile {
        model: u16,
        name: String,
        slot: Slot,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scene: Option<Scene>,
    },
    Navigate {
        model: u16,
        backward: bool,
        wrap: bool,
    },
    Lighting {
        target: Output,
        name: String,
        revision: [u8; 32],
    },
}
pub fn scene_revision(p: &Program) -> Result<[u8; 32]> {
    use ring::digest::{SHA256, digest};
    let mut encoding = Vec::new();
    match p {
        Program::Catalog(_) | Program::Zones(_) => anyhow::bail!("Choose a saved Studio scene"),
        Program::Preset(v) => serde_json::to_writer(&mut encoding, v)?,
        Program::Layers(t) => serde_json::to_writer(&mut encoding, t)?,
    }
    Ok(digest(&SHA256, &encoding).as_ref().try_into()?)
}
impl Action {
    pub fn lighting(&self) -> bool {
        matches!(
            self,
            Self::Choose { lighting: true, .. } | Self::Lighting { .. }
        )
    }
    pub fn label(&self) -> String {
        match self {
            Self::Choose { lighting: true, .. } => "Select a lighting scene".into(),
            Self::Choose {
                lighting: false, ..
            } => "Select a device profile".into(),
            Self::Profile {
                name,
                scene: Some(s),
                ..
            } => format!("Switch profile · {name} + {}", s.name),
            Self::Profile { name, .. } => format!("Switch profile · {name}"),
            Self::Lighting { name, .. } => format!("Switch lighting · {name}"),
            Self::Navigate { backward, wrap, .. } => match (backward, wrap) {
                (true, true) => "Cycle down profile",
                (false, true) => "Cycle up profile",
                (true, false) => "Previous profile",
                (false, false) => "Next profile",
            }
            .into(),
        }
    }
    pub fn validate(&self) -> Result<()> {
        let name_ok =
            |s: &str| !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control);
        ensure!(
            match self {
                Self::Choose { source, .. } =>
                    source.is_null()
                        || (source.is_object() && serde_json::to_vec(source)?.len() <= 4096),
                Self::Profile {
                    model,
                    slot,
                    name,
                    scene,
                } =>
                    *model != 0
                        && slot.id != 0
                        && slot.label.len() <= 512
                        && name_ok(name)
                        && scene.as_ref().is_none_or(|s| s.action().validate().is_ok()),
                Self::Navigate { model, .. } => *model != 0,
                Self::Lighting {
                    target,
                    name,
                    revision,
                } => !matches!(target, Output::Product(0)) && name_ok(name) && *revision != [0; 32],
            },
            "Invalid device or lighting switch."
        );
        Ok(())
    }
}
