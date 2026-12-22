//! A reuse decision belongs to one preview. Never persist aliases or
//! infer the user's intent from a name, folder, or numbered suffix.
use super::Library;
use crate::bindings::{Sequence, Step, motion};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Choices(pub BTreeMap<String, String>);

/// Keep the original preview's names even when reusing a child makes its
/// caller identical to a saved macro. A later literal "Name (2)" must not
/// take the caller's choice or metadata. Only track additions while replaying
/// choices. The saved prefix is shared with the working library.
#[derive(Default)]
pub struct Session {
    choices: Choices,
    saved: usize,
    staged: Vec<Staged>,
}

struct Staged {
    original: Sequence,
    destination: usize,
}

/// Find the original name or its first free numbered variant. An ambiguous
/// local name is always occupied and cannot stand in for a unique target.
pub(super) fn resolve_name<'a>(
    macros: impl Iterator<Item = &'a Sequence> + Clone,
    seq: &mut Sequence,
) -> Option<usize> {
    let mut base = seq.name.clone();
    while base.len() > 80 {
        base.pop();
    }
    let mut i = 2;
    loop {
        let mut matches = macros
            .clone()
            .enumerate()
            .filter(|(_, m)| m.name == seq.name);
        let (index, existing) = matches.next()?;
        if matches.next().is_none() && existing.same_import(seq) {
            return Some(index);
        }
        seq.name = format!("{base} ({i})");
        i += 1;
    }
}

fn redirect(source: &Sequence, names: &BTreeMap<&str, String>) -> Sequence {
    let mut seq = source.clone();
    for step in &mut seq.steps {
        if let Step::Macro(name) = step
            && !name.is_empty()
        {
            name.clone_from(&names[name.as_str()]);
        }
    }
    seq
}

pub struct Match {
    pub incoming: String,
    pub candidates: Arc<Vec<String>>,
    pub references: Vec<String>,
}

/// Confirm leaves first. A missing, ambiguous, passive or circular call
/// never reaches the ready list, including through another saved macro.
pub fn linkable(group: &[Sequence]) -> BTreeSet<&str> {
    let mut counts = BTreeMap::new();
    for m in group {
        *counts.entry(m.name.as_str()).or_insert(0usize) += 1;
    }
    let mut parents = BTreeMap::<&str, Vec<&str>>::new();
    let mut pending = BTreeMap::new();
    let mut ready = vec![];
    for m in group {
        let name = m.name.as_str();
        if counts[name] != 1
            || name.trim().is_empty()
            || name.len() > 99
            || name.contains('\0')
            || m.steps.iter().all(|s| matches!(s, Step::Part(_)))
            || m.steps.iter().any(|s| matches!(s, Step::LegacyMacro(_)))
        {
            continue;
        }
        let mut calls = 0;
        for step in &m.steps {
            if let Step::Macro(child) = step {
                parents.entry(child).or_default().push(name);
                calls += 1;
            }
        }
        if calls == 0 {
            ready.push(name);
        } else {
            pending.insert(name, calls);
        }
    }
    let mut verified = BTreeSet::new();
    while let Some(child) = ready.pop() {
        verified.insert(child);
        for &parent in parents.get(child).into_iter().flatten() {
            let calls = pending.get_mut(parent).unwrap();
            *calls -= 1;
            if *calls == 0 {
                ready.push(parent);
            }
        }
    }
    verified
}

/// Use final, collision-safe names from an ordinary import. For a new
/// installation the first incoming copy can be kept as the shared target.
/// A target is never itself a choice, so aliases cannot form chains.
pub fn matches(before: &Library, after: &Library) -> Vec<Match> {
    let first = before.macros.len();
    if first == after.macros.len() {
        return vec![];
    }
    let saved = linkable(&before.macros);
    let staged = linkable(&after.macros);
    let mut groups = BTreeMap::<usize, Vec<(&Sequence, Arc<Vec<String>>)>>::new();
    let mut rows = Vec::new();
    for (i, m) in after.macros.iter().enumerate() {
        let group = if i < first { &saved } else { &staged };
        if !group.contains(m.name.as_str()) {
            continue;
        }
        let bucket = groups.entry(motion::size(&m.steps)).or_default();
        if let Some((_, names)) = bucket.iter_mut().find(|(s, _)| s.same_actions(m)) {
            if i < first {
                Arc::make_mut(names).push(m.name.clone());
            } else {
                rows.push(Match {
                    incoming: m.name.clone(),
                    candidates: names.clone(),
                    references: Vec::new(),
                });
            }
        } else {
            bucket.push((m, Arc::new(vec![m.name.clone()])));
        }
    }
    rows
}

impl Session {
    pub fn new(choices: &Choices, saved: usize) -> Self {
        Self {
            choices: choices.clone(),
            saved,
            staged: Vec::new(),
        }
    }

    pub fn checkpoint(&self) -> usize {
        self.staged.len()
    }

    pub fn rollback(&mut self, checkpoint: usize) {
        self.staged.truncate(checkpoint);
    }

    /// A tolerant profile importer may skip a row after resolving a macro.
    /// Never report a reuse solely because the source name is absent.
    pub fn verify(&self) -> Result<()> {
        let mut pending = self.choices.0.keys().collect::<BTreeSet<_>>();
        for item in &self.staged {
            pending.remove(&item.original.name);
        }
        if let Some(source) = pending.first() {
            anyhow::bail!(
                "Could not apply the reuse choice for “{source}”. Review the imported names again."
            );
        }
        Ok(())
    }

    pub(super) fn merge<'a>(
        &mut self,
        library: &mut Library,
        source: &'a Sequence,
        names: &BTreeMap<&str, String>,
        originals: &mut BTreeMap<&'a str, String>,
    ) -> Result<usize> {
        let mut seq = redirect(source, names);
        if self.choices.0.is_empty() {
            return Ok(library.merge_one(seq));
        }
        let mut original = redirect(source, originals);
        let preview = library.macros[..self.saved]
            .iter()
            .chain(self.staged.iter().map(|m| &m.original));
        let existing = resolve_name(preview, &mut original);
        originals.insert(&source.name, original.name.clone());
        if let Some(index) = existing {
            let destination = if index < self.saved {
                index
            } else {
                self.staged[index - self.saved].destination
            };
            ensure!(
                library.macros[destination].same_actions(&seq),
                "The calls in “{}” no longer match the original import. Review the child macros again.",
                original.name
            );
            return Ok(destination);
        }
        let destination = if let Some(target) = self.choices.0.get(&original.name) {
            Self::target(&library.macros, &seq, target)?
        } else if let Some(index) = resolve_name(library.macros.iter(), &mut seq) {
            // Resolving children can make a repeated import an exact match.
            index
        } else {
            seq.name.clone_from(&original.name);
            library.macros.push(seq);
            library.macros.len() - 1
        };
        self.staged.push(Staged {
            original,
            destination,
        });
        Ok(destination)
    }

    fn target(earlier: &[Sequence], added: &Sequence, name: &str) -> Result<usize> {
        let mut candidates = earlier.iter().enumerate().filter(|(_, m)| m.name == name);
        let (index, target) = candidates.next().context("Missing macro reuse target")?;
        ensure!(
            candidates.next().is_none()
                && target.same_actions(added)
                && (!target
                    .steps
                    .iter()
                    .any(|s| matches!(s, Step::Macro(_) | Step::LegacyMacro(_)))
                    || linkable(earlier).contains(name)),
            "The selected copy of “{name}” is ambiguous or its actions have changed. Review the import again."
        );
        Ok(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::MacroPart;
    use Step::*;

    fn seq(name: &str, steps: Vec<Step>) -> Sequence {
        Sequence {
            name: name.into(),
            steps,
        }
    }

    #[test]
    fn matching_is_action_based_and_preserves_timing_layout_and_deliberate_names() -> Result<()> {
        let points = vec![Cursor(1, 4), Delay(5), Cursor(9, 11), RandomDelay(8, 20)];
        let before = Library {
            macros: vec![
                seq("Draw", points.clone()),
                seq("Also draw", points.clone()),
            ],
            ..Default::default()
        };
        let mut grouped = points.clone();
        motion::collect(&mut grouped, 0, false);
        let mut slower = points.clone();
        slower[1] = Delay(6);
        let mut wider = points.clone();
        wider[3] = RandomDelay(8, 21);
        let mut sequence = points.clone();
        sequence.insert(0, Part(MacroPart::Sequence));
        let incoming = vec![
            seq("Draw (2)", grouped),
            seq("Separate", points),
            seq("Draw (3)", slower),
            seq("Wider", wider),
            seq("Sequence", sequence),
        ];
        let mut kept = before.clone();
        kept.merge_group(&incoming, &Choices::default())?;
        assert_eq!(&kept.macros[2..], incoming);
        let rows = matches(&before, &kept);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].incoming, "Draw (2)");
        assert_eq!(rows[1].incoming, "Separate");
        assert_eq!(rows[0].candidates.as_slice(), ["Draw", "Also draw"]);
        let choices = Choices([("Draw (2)".into(), "Also draw".into())].into());
        let mut selected = before.clone();
        let names = selected.merge_group(&incoming, &choices)?;
        assert_eq!(names["Draw (2)"], "Also draw");
        assert_eq!(&selected.macros[..2], &before.macros);
        assert_eq!(&selected.macros[2..], &incoming[1..]);
        let initial = selected.clone();
        selected.merge_group(&incoming, &choices)?;
        assert_eq!(selected, initial);
        Ok(())
    }

    #[test]
    fn ambiguous_missing_passive_and_circular_names_never_become_reuse_targets() {
        let one = seq("One", vec![Delay(10)]);
        let old = seq("Old", vec![LegacyMacro("One".into())]);
        let mut lib = Library {
            macros: vec![
                one.clone(),
                one.clone(),
                old.clone(),
                seq("Broken", vec![Macro("One".into())]),
                seq("Cycle1", vec![Macro("Cycle2".into())]),
                seq("Cycle2", vec![Macro("Cycle1".into())]),
                seq("Stale", vec![Macro("Missing".into())]),
                seq("Nested", vec![Macro("Old".into())]),
                seq("Unset", vec![Macro(String::new())]),
            ],
            ..Default::default()
        };
        assert!(linkable(&lib.macros).is_empty());
        let before = lib.clone();
        let incoming = [seq("Keep", vec![Delay(2)]), seq("Copy", one.steps.clone())];
        for target in ["One", "Old", "Cycle1", "Missing", "Keep"] {
            let choices = Choices([("Copy".into(), target.into())].into());
            assert!(lib.merge_group(&incoming, &choices).is_err());
            assert_eq!(lib, before);
        }
        assert_eq!(lib.merge_one(one), before.macros.len());
        assert_eq!(lib.macros.last().unwrap().name, "One (2)");
        assert!(matches(&before, &lib).is_empty());
    }

    #[test]
    fn an_absent_or_rolled_back_source_cannot_count_as_reused() -> Result<()> {
        let mut lib = Library {
            macros: vec![seq("Saved", vec![Delay(7)])],
            ..Default::default()
        };
        let before = lib.clone();
        let choices = Choices([("Child".into(), "Saved".into())].into());
        assert!(
            lib.merge_group(&[seq("Unrelated", vec![Delay(9)])], &choices)
                .is_err()
        );
        assert_eq!(lib, before);
        let mut session = Session::new(&choices, lib.macros.len());
        let first = session.checkpoint();
        let child = [seq("Child", vec![Delay(7)])];
        assert_eq!(lib.merge_session(&child, &mut session)?["Child"], "Saved");
        session.verify()?;
        session.rollback(first);
        assert!(session.verify().is_err());
        assert_eq!(lib.merge_session(&child, &mut session)?["Child"], "Saved");
        session.verify()?;
        assert_eq!(lib, before);
        Ok(())
    }

    #[test]
    fn first_import_keeps_the_earliest_concrete_entry_and_redirects_only_verified_calls()
    -> Result<()> {
        let incoming = [
            seq("First", vec![HorizontalWheel(false)]),
            seq("Second", vec![HorizontalWheel(false)]),
            seq("Third", vec![HorizontalWheel(false)]),
            seq("Active", vec![Macro("Second".into())]),
            seq("Old", vec![LegacyMacro("Second".into())]),
        ];
        let mut kept = Library::default();
        kept.merge_group(&incoming, &Choices::default())?;
        let rows = matches(&Library::default(), &kept);
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|row| row.candidates.as_slice() == ["First"])
        );
        let mut selected = Library::default();
        let choices = Choices([("Second".into(), "First".into())].into());
        selected.merge_group(&incoming, &choices)?;
        assert_eq!(selected.macros[1], incoming[2]);
        assert_eq!(selected.macros[2].steps, [Macro("First".into())]);
        assert_eq!(selected.macros[3], incoming[4]);
        assert_eq!(selected.macros.len(), 4);
        Ok(())
    }
}
