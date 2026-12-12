//! Which files of a project are a language's, and what compiles each: its unit (a Swift
//! module, a C# project, a Python source root), which [`Frontend::unit`] says.

use std::path::{Path, PathBuf};

use rustc_hash::FxHashMap;
use semguard_cache::Inputs;
use semguard_cache::walk::{self, Walked, Wanted};

use crate::frontend::Frontend;
use crate::unit::{Place, Unit};

/// A file a frontend reads.
#[derive(Debug, Clone)]
pub struct SourceFile {
    /// Its path from the root, with `/`.
    pub name: String,
    pub path: PathBuf,
    /// Its unit's index in [`Layout::units`].
    pub unit: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Layout {
    pub units: Vec<Unit>,
    /// Sorted by name.
    pub files: Vec<SourceFile>,
}

/// `F`'s files under `root` that a `.gitignore` doesn't ignore, nor `excluded`, and
/// what compiles each.
pub fn layout<F: Frontend>(
    root: &Path,
    excluded: &(dyn Fn(&str) -> bool + Sync),
    inputs: &Inputs,
) -> Layout {
    let skipped = |name: &str| F::SKIPPED.contains(&name);
    let wanted = Wanted {
        excluded,
        skipped: &skipped,
        include_hidden: &|_, _| false,
    };
    let walked = walk::walk(root, inputs, &wanted);
    from_walked::<F>(root, &walked, inputs)
}

/// Filters a shared repository walk for `F`'s files and markers, respecting `F::SKIPPED`
/// directory names, and computes what compiles each file. Extensionless files are matched
/// via their `#!` shebang line when `F::SHEBANGS` is non-empty.
#[must_use]
pub fn from_walked<F: Frontend>(root: &Path, walked: &[Walked], inputs: &Inputs) -> Layout {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    let mut markers: Vec<String> = Vec::new();
    for file in walked {
        if under_skipped(&file.relative, F::SKIPPED) {
            continue;
        }
        let base = file.path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if F::is_marker(base) {
            markers.push(file.relative.clone());
        }
        let matched = F::reads(&file.relative)
            || (!F::SHEBANGS.is_empty()
                && file.path.extension().is_none()
                && inputs
                    .shebang_interpreter(&file.path)
                    .is_some_and(|interp| F::SHEBANGS.contains(&interp.as_str())));
        if matched {
            found.push((file.relative.clone(), file.path.clone()));
        }
    }
    found.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    markers.sort_unstable();

    let root_name = root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("root")
        .to_owned();
    let mut units = Units::default();
    let files = found
        .into_iter()
        .map(|(name, path)| {
            let unit = units.of(F::PREFIX, F::unit(&name, &markers, &root_name));
            SourceFile { name, path, unit }
        })
        .collect();
    Layout {
        units: units.all,
        files,
    }
}

fn under_skipped(relative: &str, skipped: &[&str]) -> bool {
    relative
        .rsplit_once('/')
        .is_some_and(|(dir, _)| dir.split('/').any(|part| skipped.contains(&part)))
}

#[cfg(test)]
mod tests {
    use super::under_skipped;

    #[test]
    fn skipped_matches_directory_components_not_filenames() {
        let skipped = &["vendor", "testdata"];
        assert!(under_skipped("vendor/a.go", skipped));
        assert!(under_skipped("pkg/testdata/b.go", skipped));
        assert!(!under_skipped("vendor.go", skipped));
        assert!(!under_skipped("pkg/vendor.go", skipped));
        assert!(!under_skipped("pkg/vendor_ext/a.go", skipped));
    }
}

#[derive(Default)]
struct Units {
    all: Vec<Unit>,
    by_id: FxHashMap<String, usize>,
}

impl Units {
    /// The index of the unit at `place`, added if it's new.
    fn of(&mut self, prefix: &str, place: Place) -> usize {
        let id = format!("{prefix}:{}", place.dir);
        if let Some(&ix) = self.by_id.get(&id) {
            return ix;
        }
        self.all.push(Unit {
            id: id.clone(),
            name: place.name,
            dir: place.dir,
        });
        self.by_id.insert(id, self.all.len() - 1);
        self.all.len() - 1
    }
}
