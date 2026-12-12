//! Python for semguard, read with Ruff's parser (RFD0014).
//!
//! Each file is summarized from its text alone ([`summarize`]); its unit is its source
//! root, the nearest directory above it without an `__init__.py` ([`source_root`]), and
//! its module is its path from there (`pkg/models.py` is `pkg.models`). Its names are
//! looked up as Python does ([`scopes`]): a name is its module's, or what an import
//! binds it to, or one a `*` import brings; `self.x` and `cls.x` are the class's member
//! `x`. A name in a class body doesn't name the class's members, as it would in Swift.

use semguard_graph::Relation;
use semguard_lang::{FileSummary, Frontend, NumberedFile, Place, Summarized, ast_relations};

pub mod ast;
pub mod scopes;
pub mod summarize;

/// Python, as semguard reads it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Python;

/// Python's syntax relations: a rule that reads one is checked one file at a time.
pub const SYNTAX: &[Relation] = ast_relations!("py");

/// What marks a directory as a package.
const PACKAGE: &str = "__init__.py";

impl Frontend for Python {
    const NAME: &'static str = "python";
    const PREFIX: &'static str = "py";
    const EXTENSIONS: &'static [&'static str] = &["py"];
    const SHEBANGS: &'static [&'static str] = &["python", "python3"];
    const SKIPPED: &'static [&'static str] = &[
        "node_modules",
        "__pycache__",
        ".venv",
        "venv",
        "site-packages",
        ".tox",
        ".nox",
    ];
    const SYNTAX: &'static [Relation] = SYNTAX;
    const VERSION: u32 = 10;
    const USES_AST: bool = true;

    type Scopes = scopes::PythonScopes;
    /// Python keeps Ruff's AST from Step 1 to Step 3, avoiding a second parse.
    type Parsed = ast::ParsedPython;

    fn summarize(text: &str) -> FileSummary {
        summarize::summarize(text)
    }

    fn summarize_with_parsed(text: &str) -> Summarized<Self::Parsed> {
        let parsed = ast::ParsedPython::parse(text);
        let summary = summarize::summarize_parsed(text, parsed.parsed());
        Summarized {
            summary,
            parsed: Some(parsed),
        }
    }

    fn is_reusable(_parsed: &Self::Parsed) -> bool {
        // Ruff parses from scratch on edits, so we don't keep trees across turns.
        false
    }

    fn parse_file(text: &str) -> Option<Self::Parsed> {
        Some(ast::ParsedPython::parse(text))
    }

    fn numbered_facts(
        path: &str,
        summary: &FileSummary,
        parsed: &Self::Parsed,
    ) -> Option<NumberedFile> {
        Some(ast::numbered(path, summary, parsed))
    }

    fn is_marker(name: &str) -> bool {
        name == PACKAGE
    }

    fn unit(path: &str, markers: &[String], root_name: &str) -> Place {
        source_root(path, markers, root_name)
    }
}

/// The source root of the file `path`: the nearest directory above it that isn't a
/// package (has no `__init__.py`, of `packages`: sorted paths from the root), from
/// which its module is imported; the root's if there's none below it.
#[must_use]
pub fn source_root(path: &str, packages: &[String], root_name: &str) -> Place {
    let is_package = |dir: &str| packages.binary_search(&format!("{dir}/{PACKAGE}")).is_ok();
    let mut dir = parent(path);
    while let Some(d) = dir
        && is_package(d)
    {
        dir = parent(d);
    }
    match dir {
        Some(dir) => Place::new(dir, dir.rsplit('/').next().unwrap_or(dir)),
        None => Place::new(".", root_name),
    }
}

/// The directory `path` is in; `None` for the root.
fn parent(path: &str) -> Option<&str> {
    path.rfind('/').map(|slash| &path[..slash])
}

/// The module of the file `path` in the unit at `dir`: `pkg/models.py` is
/// `pkg.models`, `pkg/__init__.py` is `pkg`.
#[must_use]
pub fn module_name(dir: &str, path: &str) -> String {
    let relative = if dir == "." {
        path
    } else {
        path.strip_prefix(dir)
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(path)
    };
    let stem = relative.strip_suffix(".py").unwrap_or(relative);
    let stem = match stem.strip_suffix("__init__") {
        Some("") => "",
        Some(package) => package.strip_suffix('/').unwrap_or(stem),
        None => stem,
    };
    stem.replace('/', ".")
}

#[cfg(test)]
mod tests {
    use semguard_lang::Place;

    use super::{module_name, source_root};

    #[test]
    fn a_python_file_is_its_source_roots() {
        let packages = vec![
            "src/app/__init__.py".to_owned(),
            "src/app/models/__init__.py".to_owned(),
            "tool/__init__.py".to_owned(),
        ];
        let root = |path| source_root(path, &packages, "repo");
        assert_eq!(root("src/app/models/user.py"), Place::new("src", "src"));
        assert_eq!(root("src/app/__init__.py"), Place::new("src", "src"));
        assert_eq!(root("tests/test_user.py"), Place::new("tests", "tests"));
        assert_eq!(root("tool/run.py"), Place::new(".", "repo"));
        assert_eq!(root("setup.py"), Place::new(".", "repo"));
    }

    #[test]
    fn a_python_files_module_is_its_path_from_its_source_root() {
        assert_eq!(
            module_name("src", "src/app/models/user.py"),
            "app.models.user"
        );
        assert_eq!(module_name("src", "src/app/__init__.py"), "app");
        assert_eq!(module_name(".", "tool/run.py"), "tool.run");
        assert_eq!(module_name(".", "setup.py"), "setup");
        assert_eq!(module_name(".", "__init__.py"), "");
        assert_eq!(module_name(".", "pkg/my__init__.py"), "pkg.my__init__");
    }
}
