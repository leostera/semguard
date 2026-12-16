//! Which files are TypeScript or JavaScript sources of the project, and which decide
//! where their imports resolve. Read through [`Inputs`], so `semguard server` sees a file
//! added, removed or changed as it sees a Rust one (RFD0002).

use std::path::Path;

use semguard_cache::Inputs;
use semguard_cache::walk::Walked;

/// Directories TypeScript/JavaScript never looks in.
pub const SKIPPED: &[&str] = &["node_modules"];

/// The extensions semguard reads as TypeScript or JavaScript.
const EXTENSIONS: &[&str] = &[
    "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "vue", "astro",
];

/// Whether `path` is a source semguard reads: by its extension, and not under
/// `node_modules`.
pub fn is_source(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.contains(&e))
        && !under_node_modules(path)
}

/// Whether `path` decides where imports resolve: a `package.json`, `tsconfig*.json` or
/// `jsconfig.json`.
pub fn is_config(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let config = name == "package.json"
        || name == "jsconfig.json"
        || (name.starts_with("tsconfig")
            && Path::new(name)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json")));
    config && !under_node_modules(path)
}

fn under_node_modules(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str() == "node_modules")
}

/// A project's sources and configuration files, as paths from the root with `/`, sorted.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Walk {
    pub sources: Vec<String>,
    pub configs: Vec<String>,
}

/// Every source and configuration file under `root` that a `.gitignore` doesn't ignore,
/// nor `excluded` (given paths from the root); hidden entries and `node_modules` aren't
/// looked in.
pub fn walk(root: &Path, excluded: &(dyn Fn(&str) -> bool + Sync), inputs: &Inputs) -> Walk {
    let wanted = semguard_cache::walk::Wanted {
        excluded,
        skipped: &|name| SKIPPED.contains(&name),
        include_hidden: &|_, _| false,
    };
    let walked = semguard_cache::walk::walk(root, inputs, &wanted);
    Walk::from_walked(&walked)
}

impl Walk {
    /// Filters a shared repository walk for TypeScript/JavaScript sources and configs.
    #[must_use]
    pub fn from_walked(walked: &[Walked]) -> Self {
        let mut found = Self::default();
        for file in walked {
            if is_source(&file.path) {
                found.sources.push(file.relative.clone());
            } else if is_config(&file.path) {
                found.configs.push(file.relative.clone());
            }
        }
        found.sources.sort_unstable();
        found.configs.sort_unstable();
        found
    }
}

pub use semguard_cache::walk::relative;
