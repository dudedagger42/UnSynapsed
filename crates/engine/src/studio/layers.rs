//! A folder is a contiguous run of layers. Keep membership with the layer so
//! undo, clipboard operations and filtering a scene to one output stay lossless.
use super::*;
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub name: String,
    pub visible: bool,
}

pub(super) fn check(layers: &[Layer]) -> Result<()> {
    let mut seen = BTreeSet::new();
    let mut last = None;
    for l in layers {
        if l.folder.as_ref() != last
            && let Some(f) = &l.folder
        {
            ensure!(
                !f.name.trim().is_empty()
                    && f.name.len() <= 256
                    && !f.name.chars().any(char::is_control)
                    && seen.insert(f.name.to_lowercase()),
                "Give each layer folder a unique name and keep its layers together."
            );
        }
        last = l.folder.as_ref();
    }
    Ok(())
}

impl Timeline {
    pub fn folder_range(&self, index: usize) -> Range<usize> {
        let Some(group) = self.layers.get(index).and_then(|l| l.folder.as_ref()) else {
            return index..index + 1;
        };
        let matches = |l: &&Layer| l.folder.as_ref() == Some(group);
        let start = index
            - self.layers[..index]
                .iter()
                .rev()
                .take_while(matches)
                .count();
        start..index + self.layers[index..].iter().take_while(matches).count()
    }

    pub fn free_name(&self, name: &str) -> String {
        let mut i = 1;
        let mut copy = name.to_string();
        while self
            .layers
            .iter()
            .filter_map(|l| l.folder.as_ref())
            .any(|f| f.name.to_lowercase() == copy.to_lowercase())
        {
            i += 1;
            copy = format!("{name} {i}");
        }
        copy
    }

    pub fn group(&mut self, range: Range<usize>, folder: Option<Folder>) {
        for l in &mut self.layers[range] {
            l.folder.clone_from(&folder);
        }
    }

    /// Destination is a gap in the original list. A top-level drop inside a
    /// folder snaps outside that folder. A folder cannot contain other folders.
    pub fn move_layers(
        &mut self,
        range: Range<usize>,
        gap: usize,
        inside: Option<Folder>,
    ) -> usize {
        let old = range.start;
        if range.end > self.layers.len()
            || range.is_empty()
            || gap > self.layers.len()
            || (gap > old && gap < range.end)
        {
            return old;
        }
        let mut gap = gap;
        if gap > 0
            && gap < self.layers.len()
            && self.layers[gap].folder.is_some()
            && self.layers[gap - 1].folder == self.layers[gap].folder
            && self.layers[gap].folder != inside
        {
            let other = self.folder_range(gap);
            gap = if gap <= old { other.start } else { other.end };
        }
        let count = range.len();
        let index = if gap >= range.end { gap - count } else { gap };
        let mut moved = self.layers.drain(range).collect::<Vec<_>>();
        if count == 1 {
            moved[0].folder = inside;
        }
        self.layers.splice(index..index, moved);
        index
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn grouped() -> Timeline {
        let mut t = Timeline::default();
        t.layers = [Kind::Audio, Kind::Gradient, Kind::Wave, Kind::Static]
            .into_iter()
            .map(|kind| Layer::new(kind, t.length))
            .collect();
        t.group(
            0..2,
            Some(Folder {
                name: "First".into(),
                visible: false,
            }),
        );
        t.group(
            2..4,
            Some(Folder {
                name: "Second".into(),
                visible: true,
            }),
        );
        t
    }
    #[test]
    fn folder_visibility_survives_reordering_roundtrip_and_output_filtering() {
        let mut t = grouped();
        t.layers[0].target = Some(Output::Dock);
        assert!(!Program::Layers(t.clone()).audio());
        let ix = t.move_layers(0..2, 3, None);
        assert_eq!(ix, 2);
        assert_eq!(t.folder_range(0), 0..2);
        t.validate().unwrap();
        let r: Timeline = serde_json::from_slice(&serde_json::to_vec(&t).unwrap()).unwrap();
        let single = r.selected(Output::Mouse);
        assert_eq!(single.folder_range(2), 2..3);
        assert!(!single.layers[2].enabled());
        assert!(single.layers[2].visible);
        assert_eq!(t.free_name("second"), "second 2");
    }
    #[test]
    fn a_layer_can_enter_and_leave_a_folder_without_splitting_its_neighbors() {
        let mut t = grouped();
        let folder = t.layers[0].folder.clone();
        let ix = t.move_layers(3..4, 1, folder);
        assert_eq!(t.folder_range(ix), 0..3);
        assert!(!t.layers[ix].enabled());
        let ix = t.move_layers(ix..ix + 1, 3, None);
        assert_eq!(ix, 2);
        assert!(t.layers[ix].enabled());
        t.validate().unwrap();
        t.layers[3].folder = t.layers[0].folder.clone();
        assert!(t.validate().is_err());
    }
}
