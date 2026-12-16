//! TypeScript and JavaScript for semguard (RFD0004): each file's facts from its text alone,
//! with oxc, so a changed file's facts are replaced without reading any other file.

mod ast;
mod astro;
mod bindings;
mod comments;
mod cx;
mod derive;
mod extract;
pub mod id;
mod identifiers;
mod ids;
mod out;
mod repeated;
mod resolve;
mod statements;
mod syntax;
mod types;
mod values;
mod vue;
mod vue_template;
mod walk;

use semguard_graph::Relation;

pub use derive::{Dep, cycles, directories};
pub use extract::{extract, extract_file_with, extract_with};
pub use resolve::{Imports, Target};
pub use walk::{SKIPPED, Walk, is_config, is_source, relative, walk};

/// One TypeScript method call site, with its 1-based line and 0-based UTF-16 column where
/// the method name starts (for matching against `scip-typescript` occurrences).
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct MethodCallSite {
    pub from: String,
    pub name: String,
    pub file: String,
    pub line: u32,
    pub column: u32,
}

/// Facts and method call sites extracted from one TypeScript/JavaScript/Vue/Astro file.
#[derive(Debug)]
pub struct ExtractedFile {
    pub facts: semguard_graph::FactSet,
    pub method_calls: Vec<MethodCallSite>,
}

/// The syntax facts (`syntax`): a file's expressions, bindings, functions, types and
/// statements. They're many, and mean nothing outside their file, so they're extracted
/// only for a rule that reads one, which checks one file at a time, and never kept
/// (RFD0005).
pub const SYNTAX: &[&str] = &[
    "ts:node",
    "ts:parent",
    "ts:node_span",
    "ts:source_span",
    "ts:node_comment",
    "ts:expr_node",
    "ts:statement_node",
    "ts:expr",
    "ts:template_part",
    "ts:operand",
    "ts:argument",
    "ts:names",
    "ts:property",
    "ts:spread",
    "ts:expr_type",
    "ts:comment",
    "ts:comment_word",
    "ts:comment_code_word",
    "ts:comment_beside",
    "ts:comment_run",
    "ts:assigned",
    "ts:return",
    "ts:switch",
    "ts:binding",
    "ts:binding_type",
    "ts:binding_init",
    "ts:destructures",
    "ts:function",
    "ts:param",
    "ts:rest_param",
    "ts:this_param",
    "ts:returns",
    "ts:type",
    "ts:type_part",
    "ts:type_member",
    "ts:type_index",
    "ts:type_names",
    "ts:alias",
    "ts:type_param",
    "ts:type_bound",
    "ts:type_default",
    "ts:type_extends",
    "ts:expands",
    "ts:expanded",
    "ts:statement",
    "ts:next_statement",
    "ts:exported",
    "ts:multiline",
    "ts:identifier",
    "ts:repeated",
    "vue:node",
    "vue:parent",
    "vue:node_span",
    "vue:text",
];

/// Relations whose first column names the written subject and whose last two
/// columns give its file and line. The same ID can name a binding and its value;
/// their ranges belong to different relations.
#[must_use]
pub fn has_source_span(relation: &str) -> bool {
    matches!(
        relation,
        "ts:expr" | "ts:statement" | "ts:binding" | "ts:function" | "ts:type" | "ts:comment"
    )
}

/// Whether `relation` is one of the syntax facts.
#[must_use]
pub fn is_syntax(relation: &str) -> bool {
    SYNTAX.contains(&relation)
}

/// The core relations each file's extraction has of it: its declarations, references and
/// the edges they lift to. With every `ts:` relation, what a rule checked one file at a
/// time may read (RFD0005); the rest (cycles, fan-in, directories) are the project's.
const OF_A_FILE: &[&str] = &[
    "symbol",
    "parent",
    "within",
    "module_of",
    "defined_at",
    "ref",
    "dep",
];

/// Whether extracting a file finds `relation` of it: a rule that reads one file at a time
/// may read it.
#[must_use]
pub fn of_a_file(relation: &str) -> bool {
    if relation == "ts:method_target" {
        return false;
    }
    relation.starts_with("ts:")
        || relation.starts_with("vue:")
        || relation.starts_with("astro:")
        || OF_A_FILE.contains(&relation)
}

/// Which subsets of a file's syntax facts to extract.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools)]
pub struct SyntaxGroups {
    pub ast: bool,
    pub comments: bool,
    pub identifiers: bool,
    pub statements: bool,
    pub bindings: bool,
    pub values: bool,
    pub types: bool,
    pub type_expansions: bool,
    pub repeated: bool,
    pub source_spans: bool,
    pub vue_template: bool,
}

impl SyntaxGroups {
    /// Every syntax group enabled.
    #[must_use]
    pub const fn all() -> Self {
        Self {
            ast: true,
            comments: true,
            identifiers: true,
            statements: true,
            bindings: true,
            values: true,
            types: true,
            type_expansions: true,
            repeated: true,
            source_spans: true,
            vue_template: true,
        }
    }

    /// Whether any JS/TS script syntax group is enabled.
    #[must_use]
    pub const fn any_script(self) -> bool {
        self.ast
            || self.comments
            || self.identifiers
            || self.statements
            || self.bindings
            || self.values
            || self.types
            || self.type_expansions
            || self.repeated
    }

    /// Whether any syntax group is enabled.
    #[must_use]
    pub const fn any(self) -> bool {
        self.any_script() || self.vue_template
    }

    /// Whether `Ids` and `Known` are needed for the enabled syntax groups.
    #[must_use]
    pub const fn needs_ids(self) -> bool {
        self.statements || self.bindings || self.values || self.types
    }

    /// Whether `Known.imported` is needed for the enabled syntax groups.
    #[must_use]
    pub const fn needs_imports(self) -> bool {
        self.values || self.types
    }

    /// The minimal syntax groups needed for rules reading `relations`.
    #[must_use]
    pub fn for_relations<'a>(
        relations: impl IntoIterator<Item = &'a str>,
        source_spans: bool,
    ) -> Self {
        let mut g = Self {
            source_spans,
            ..Self::default()
        };
        for rel in relations {
            match rel {
                "ts:node" | "ts:parent" | "ts:node_span" | "ts:node_comment" => g.ast = true,
                "ts:comment"
                | "ts:comment_word"
                | "ts:comment_beside"
                | "ts:comment_run"
                | "ts:comment_code_word" => g.comments = true,
                "ts:identifier" => g.identifiers = true,
                "ts:statement" | "ts:next_statement" | "ts:exported" | "ts:multiline"
                | "ts:statement_node" => g.statements = true,
                "ts:binding" | "ts:binding_type" | "ts:binding_init" | "ts:destructures"
                | "ts:function" | "ts:param" | "ts:rest_param" | "ts:this_param" | "ts:returns"
                | "ts:return" | "ts:switch" => g.bindings = true,
                "ts:expr" | "ts:expr_node" | "ts:template_part" | "ts:operand" | "ts:argument"
                | "ts:names" | "ts:property" | "ts:spread" | "ts:expr_type" | "ts:assigned" => {
                    g.values = true;
                }
                "ts:type" | "ts:type_part" | "ts:type_member" | "ts:type_index"
                | "ts:type_names" | "ts:alias" | "ts:type_param" | "ts:type_bound"
                | "ts:type_default" | "ts:type_extends" => g.types = true,
                "ts:expands" | "ts:expanded" => {
                    g.types = true;
                    g.type_expansions = true;
                }
                "ts:repeated" => {
                    g.values = true;
                    g.types = true;
                    g.repeated = true;
                }
                "ts:source_span" => g.source_spans = true,
                "vue:node" | "vue:parent" | "vue:node_span" | "vue:text" => g.vue_template = true,
                _ => {}
            }
        }
        g
    }
}

/// Which non-syntax extraction phases a check needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools)]
pub struct CoreGroups {
    pub declarations: bool,
    pub imports: bool,
    pub exports: bool,
    pub references: bool,
    pub method_calls: bool,
    pub vue_tags: bool,
    pub astro_scripts: bool,
}

impl CoreGroups {
    /// Every non-syntax phase enabled (needed for caching and `semguard facts`).
    #[must_use]
    pub const fn all() -> Self {
        Self {
            declarations: true,
            imports: true,
            exports: true,
            references: true,
            method_calls: true,
            vue_tags: true,
            astro_scripts: true,
        }
    }

    /// The minimal non-syntax phases needed when rules read `relations` and `syntax`.
    #[must_use]
    pub fn for_relations<'a>(
        relations: impl IntoIterator<Item = &'a str>,
        syntax: SyntaxGroups,
    ) -> Self {
        let mut g = Self {
            declarations: syntax.needs_ids(),
            imports: syntax.needs_imports(),
            exports: false,
            references: false,
            method_calls: false,
            vue_tags: false,
            astro_scripts: false,
        };
        for rel in relations {
            match rel {
                "ref" | "dep" | "scc" | "scc_member" => {
                    g.references = true;
                    g.exports = true;
                    g.imports = true;
                    g.declarations = true;
                }
                "ts:method_call" | "ts:method_target" => {
                    g.method_calls = true;
                    g.declarations = true;
                }
                "ts:export" | "ts:reexport" | "symbol" | "parent" | "within" | "module_of"
                | "defined_at" => {
                    g.exports = true;
                    g.declarations = true;
                }
                "ts:import" => g.imports = true,
                "ts:import_kind" | "ts:resolved" | "ts:unresolved" => {
                    g.imports = true;
                    g.exports = true;
                }
                "vue:tag" => g.vue_tags = true,
                "astro:script" => g.astro_scripts = true,
                _ => {}
            }
        }
        g
    }
}

/// Whether a file's syntax facts are extracted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Syntax {
    #[default]
    Unwanted,
    Wanted,
    Only(SyntaxGroups),
}

impl Syntax {
    /// The enabled syntax groups for this setting.
    #[must_use]
    pub const fn groups(self) -> SyntaxGroups {
        match self {
            Self::Unwanted => SyntaxGroups {
                ast: false,
                comments: false,
                identifiers: false,
                statements: false,
                bindings: false,
                values: false,
                types: false,
                type_expansions: false,
                repeated: false,
                source_spans: false,
                vue_template: false,
            },
            Self::Wanted => SyntaxGroups::all(),
            Self::Only(groups) => groups,
        }
    }
}

/// What's extracted of a file beyond its declarations, references, imports and exports.
#[derive(Clone, Copy, Default)]
pub struct Extraction {
    pub syntax: Syntax,
}

/// What a database's files were extracted with, as text, so a change to it extracts them
/// again. Syntax facts aren't kept, so whether they're extracted isn't part of it.
#[must_use]
pub fn extractor_key() -> String {
    let (extractor, version) = EXTRACTOR;
    format!("{extractor}/{version}")
}

/// The extractor's name and version: facts extracted by another version are extracted
/// again.
pub const EXTRACTOR: (&str, u32) = ("typescript", 13);

/// The TypeScript relations. A file's syntax ([`SYNTAX`]) is extracted only for a rule
/// that reads it.
pub const RELATIONS: &[Relation] = &[
    Relation::new(
        "ts:import",
        &["File", "Local", "Target", "Name", "Line"],
        "`File` imports `Name` (`default`, `*` for a namespace, or the name) from `Target` (a file, or a package as written) as `Local`.",
    ),
    Relation::new(
        "ts:import_kind",
        &["File", "Specifier", "Target", "Kind"],
        "`File` imports or re-exports from `Specifier` (resolved to `Target`) with `Kind` `value` (runtime) or `type` (compile-time only).",
    ),
    Relation::new(
        "ts:export",
        &["File", "Name", "S"],
        "`File` exports `S` as `Name`.",
    ),
    Relation::new(
        "ts:reexport",
        &["File", "Name", "Target", "Imported"],
        "`export { Imported as Name } from \"Target\"`; `*` for `export * from`.",
    ),
    Relation::new(
        "ts:resolved",
        &["File", "Specifier", "Target"],
        "An import specifier of `File` and what it resolves to: a file of the project, or a package.",
    ),
    Relation::new(
        "ts:unresolved",
        &["File", "Specifier"],
        "An import specifier of `File` that resolves to nothing.",
    ),
    Relation::new(
        "ts:method_call",
        &["From", "Name", "File", "Line"],
        "`From` calls a method `.Name(...)`, whatever it's called on.",
    ),
    Relation::new(
        "ts:parse_error",
        &["File", "Line", "Message"],
        "`File` doesn't parse at `Line`; its other facts are what could be read.",
    ),
    Relation::new(
        "ts:expr",
        &["E", "Within", "Kind", "Text", "File", "Line"],
        "Expression `E`, in the innermost function or the file `Within`. Kinds: `call` and `new` (Text: the callee as written), `member` (the property), `name`, `string` (its value), `template`, `number`, `boolean`, `null`, `regexp`, `bigint`, `this`, `super`, `meta`, `array`, `object`, `function`, `class`, `unary`, `update`, `binary`, `logical` and `assign` (the operator), `conditional`, `sequence`, `await`, `yield`, `tagged_template`, `import`, `as`, `satisfies`, `instantiation`, `jsx`, `spread`. Parentheses, `!` and `?.` are left out.",
    ),
    Relation::new(
        "ts:template_part",
        &["E", "I", "Text", "Raw"],
        "Static literal segment `I` (0-based, including empty leading, trailing and intermediate segments) of a `template` or `tagged_template` expression `E`: `Text` is the cooked string (falling back to `Raw` for invalid escapes in tagged templates) and `Raw` is as written.",
    ),
    Relation::new(
        "ts:operand",
        &["E", "I", "Operand"],
        "`E`'s operand `I` (0-based): a call's or `new`'s callee, a member's object, an operator's operands, an assertion's expression.",
    ),
    Relation::new(
        "ts:argument",
        &["Call", "I", "Argument"],
        "A call's or `new`'s argument `I` (0-based); `...xs` is a `spread` expression.",
    ),
    Relation::new(
        "ts:names",
        &["E", "B"],
        "What the name `E` refers to: a binding, an import, or a global.",
    ),
    Relation::new(
        "ts:property",
        &["Object", "Key", "Value"],
        "An object literal's property `Key` and its value.",
    ),
    Relation::new(
        "ts:spread",
        &["E", "Of"],
        "`...Of` in the array or object literal `E`.",
    ),
    Relation::new(
        "ts:file",
        &["File"],
        "The path of the TypeScript or JavaScript file being checked.",
    ),
    Relation::new(
        "ts:node",
        &["Id", "Kind", "Line", "EndLine", "Children"],
        "Each node in a TypeScript/JavaScript file's oxc AST, numbered within the file, with its kind, start and end lines, and child count.",
    ),
    Relation::new(
        "ts:parent",
        &["Id", "Parent"],
        "AST node `Id`'s parent node `Parent`.",
    ),
    Relation::new(
        "ts:node_span",
        &["Id", "Start", "End"],
        "The byte span (`Start`..`End`) of AST node `Id` in the file.",
    ),
    Relation::new(
        "ts:source_span",
        &["Relation", "Subject", "Start", "End"],
        "The half-open byte range of a written expression, statement, binding, function, type or comment, by the relation and subject that name it.",
    ),
    Relation::new(
        "ts:node_comment",
        &["Id", "C"],
        "Leading comment `C` is attached to the start of AST node `Id`.",
    ),
    Relation::new(
        "ts:expr_node",
        &["E", "Id"],
        "Links expression `E` to its AST node id `Id`.",
    ),
    Relation::new(
        "ts:statement_node",
        &["S", "Id"],
        "Links statement `S` to its AST node id `Id`.",
    ),
    Relation::new(
        "ts:expr_type",
        &["E", "T"],
        "The type an `as`, `<T>x` or `satisfies` expression `E` asserts.",
    ),
    Relation::new(
        "ts:comment",
        &["C", "Kind", "Text", "File", "Line"],
        "Each comment, by its kind: `line` (`//`), `block` (`/* */`) or `doc` (`/** */`). Its text is without its delimiters, nor a block's leading `*`s, trimmed.",
    ),
    Relation::new(
        "ts:comment_word",
        &["C", "Word"],
        "The words of comment `C`'s text, lowercased, split where an identifier's case changes.",
    ),
    Relation::new(
        "ts:comment_code_word",
        &["C", "Word"],
        "The words of the first line of the code right after comment `C`, outside strings, if nothing but whitespace comes between and the code starts on a later line.",
    ),
    Relation::new(
        "ts:comment_beside",
        &["C", "Side"],
        "Something is written beside comment `C`: `before` it on its first line, or `after` it on its last. Code, or another comment.",
    ),
    Relation::new(
        "ts:comment_run",
        &["C", "Next"],
        "Comment `Next` follows comment `C` with nothing but whitespace between: a paragraph of `//` lines is a run of comments.",
    ),
    Relation::new(
        "ts:assigned",
        &["B", "E"],
        "`x = E` gives the binding `B` the value `E`.",
    ),
    Relation::new(
        "ts:return",
        &["F", "E"],
        "The function (or file) `F` returns `E`.",
    ),
    Relation::new("ts:switch", &["E"], "`E` is what a `switch` switches on."),
    Relation::new(
        "ts:binding",
        &["B", "In", "Kind", "Name", "File", "Line"],
        "Every declared name but imports, in function or file `In`. Kinds: `const`, `let`, `var`, `using`, `param`, `catch`, `function`, `class`, `type`, `interface`, `enum`, `enum_member`, `namespace`, `field`, `accessor`, `this`.",
    ),
    Relation::new(
        "ts:binding_type",
        &["B", "T"],
        "Binding `B`'s declared type.",
    ),
    Relation::new("ts:binding_init", &["B", "E"], "Binding `B`'s initializer."),
    Relation::new(
        "ts:destructures",
        &["B", "E"],
        "`B` is bound by a declarator's pattern out of the whole value `E`.",
    ),
    Relation::new(
        "ts:function",
        &["F", "In", "Kind", "File", "Line"],
        "Every function, method, signature and function type, in `In`. Kinds: `function`, `arrow`, `method`, `constructor`, `getter`, `setter`, `signature`.",
    ),
    Relation::new(
        "ts:param",
        &["F", "I", "B"],
        "`F`'s parameter `I` (0-based) is the binding `B`.",
    ),
    Relation::new(
        "ts:rest_param",
        &["F", "B"],
        "`F`'s `...xs` parameter, also its last `ts:param`.",
    ),
    Relation::new(
        "ts:this_param",
        &["F", "B"],
        "`F`'s `this: T` parameter, a binding of kind `this`.",
    ),
    Relation::new("ts:returns", &["F", "T"], "`F`'s declared return type."),
    Relation::new(
        "ts:type",
        &["T", "Kind", "Name", "File", "Line"],
        "Every type written, but parentheses: a keyword (`unknown`, `string`, `any`, ...), a `reference` (Name: as written), a `union`, an `intersection`, a `type_literal` (`{ ... }`), a `mapped` type, a `function` type, an `array`, a `tuple`, a `literal`, `conditional`, `indexed`, `operator` (`keyof`), `predicate` (`x is T`), `query` (`typeof x`), `template`, `import`, `infer`, `this`.",
    ),
    Relation::new(
        "ts:type_part",
        &["T", "I", "U"],
        "Part `I` of type `T`: a union's or intersection's members, a reference's type arguments, an array's element, in order.",
    ),
    Relation::new(
        "ts:type_member",
        &["T", "Name", "U", "Optional"],
        "A member of a type literal or interface `T`: its name, its type, and whether it's optional.",
    ),
    Relation::new(
        "ts:type_index",
        &["T", "Key", "Value"],
        "An index signature of `T`; a mapped type's keys and values.",
    ),
    Relation::new(
        "ts:type_names",
        &["T", "B"],
        "What the type reference `T` names: a binding, an import, or a global.",
    ),
    Relation::new("ts:alias", &["A", "T"], "Type alias `A` is the type `T`."),
    Relation::new(
        "ts:type_param",
        &["Owner", "I", "P"],
        "`Owner`'s type parameter `I` (0-based).",
    ),
    Relation::new(
        "ts:type_bound",
        &["P", "T"],
        "Type parameter `P` extends `T`.",
    ),
    Relation::new(
        "ts:type_default",
        &["P", "T"],
        "Type parameter `P` defaults to `T`.",
    ),
    Relation::new(
        "ts:type_extends",
        &["I", "Name"],
        "Interface `I` extends `Name`.",
    ),
    Relation::new(
        "ts:expands",
        &["T", "U"],
        "A reference `T` to a type alias of the file stands for `U`: the alias's type, or a copy with its parameters replaced by the reference's arguments.",
    ),
    Relation::new(
        "ts:expanded",
        &["T"],
        "`T` is part of such a copy, written where the reference is.",
    ),
    Relation::new(
        "ts:statement",
        &["S", "List", "Kind", "File", "Line"],
        "A statement of a list (the file's, a block's, a function body's, a `case`'s; a `switch`'s cases). Kinds: its keyword (`const`, `return`, `if`, ...), `expression`, `block`, `function`, `declare_function`, `class`, `type`, `interface`, `import`, `export`, `case`.",
    ),
    Relation::new(
        "ts:next_statement",
        &["A", "B", "Gap"],
        "`B` follows `A` in their list, with a `blank` line between them (outside comments) or `none`.",
    ),
    Relation::new(
        "ts:exported",
        &["S"],
        "Statement `S` is an exported declaration.",
    ),
    Relation::new(
        "ts:multiline",
        &["S"],
        "Statement `S` spans more than one line.",
    ),
    Relation::new(
        "ts:identifier",
        &["Name", "Role", "File", "Line"],
        "Each identifier, by its role: `binding`, `reference`, `member` (`b` in `a.b`), `name` (a key, a specifier's name), `label`, `private` (a class's own `#b`, without its `#`) or `jsx`.",
    ),
    Relation::new(
        "ts:repeated",
        &["X", "Key"],
        "Expression or type `X` is written, character for character, as another of its file; every one of them has the same `Key`. Names, literals, `this` and keyword types are left out.",
    ),
    Relation::new(
        "vue:tag",
        &["File", "Tag", "Line"],
        "`File`'s Vue `<template>` renders a tag named `Tag` as written at `Line`.",
    ),
    Relation::new(
        "vue:node",
        &["Id", "Kind", "Line", "EndLine", "Children"],
        "Each syntax tree node in a Vue `<template>`, numbered within the file, with its tree-sitter kind, 1-based start and end lines, and named child count.",
    ),
    Relation::new(
        "vue:parent",
        &["Id", "Parent"],
        "Vue template CST node `Id`'s parent node `Parent`.",
    ),
    Relation::new(
        "vue:node_span",
        &["Id", "Start", "End"],
        "The byte span (`Start`..`End`) of Vue template CST node `Id` in the file.",
    ),
    Relation::new(
        "vue:text",
        &["Id", "Text"],
        "The source text of leaf node `Id` (or an `ERROR` node) in a Vue `<template>`, trimmed of trailing whitespace, when it is on one line (up to 200 bytes).",
    ),
    Relation::new(
        "astro:script",
        &["File", "Kind", "StartLine", "EndLine"],
        "Script region in an Astro component `File`: `Kind` is `frontmatter`, `client` (processed `<script>`), or `inline` (`<script is:inline>` or `define:vars`), spanning 1-based lines `StartLine`..=`EndLine`.",
    ),
];
