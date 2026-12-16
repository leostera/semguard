//! One file's facts, from its text alone (and where its imports resolve): its
//! declarations, what they refer to, what it imports and exports.

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::{ExportDefaultDeclarationKind, Expression, JSXElementName, PropertyKey};
use oxc_parser::{ParseOptions, Parser};
use oxc_semantic::{AstNodes, Scoping, SemanticBuilder};
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::module_record::{
    ExportEntry, ExportExportName, ExportImportName, ExportLocalName, ImportImportName,
    ModuleRecord,
};
use oxc_syntax::node::NodeId;
use oxc_syntax::symbol::{SymbolFlags, SymbolId};
use rustc_hash::{FxHashMap, FxHashSet};
use semguard_graph::{FactSet, FactValue};

use crate::id;
use crate::out::{Out, To};
use crate::resolve::{Imports, Target};
use crate::{CoreGroups, Extraction};

/// One declaration of the file.
struct Declaration {
    id: String,
    /// The declaration it's written in, if not the file.
    parent: Option<usize>,
}

/// What a local name was imported as.
struct Imported {
    target: Target,
    name: ImportName,
}

#[derive(Clone)]
enum ImportName {
    Named(String),
    Default,
    Namespace,
}

impl ImportName {
    fn as_str(&self) -> &str {
        match self {
            Self::Named(name) => name,
            Self::Default => "default",
            Self::Namespace => "*",
        }
    }
}

/// The facts of the project file at `path` (from the root, with `/`), whose text is
/// `text`.
///
/// With its syntax wanted, its syntax facts too.
pub fn extract(imports: &Imports, extraction: Extraction, path: &str, text: &str) -> FactSet {
    extract_file_with(imports, extraction, CoreGroups::all(), path, text).facts
}

/// Like [`extract`], extracting only the non-syntax phases named in `core` and the
/// syntax groups enabled in `extraction.syntax`.
pub fn extract_with(
    imports: &Imports,
    extraction: Extraction,
    core: CoreGroups,
    path: &str,
    text: &str,
) -> FactSet {
    extract_file_with(imports, extraction, core, path, text).facts
}

/// Like [`extract_with`], also returning each method call's file, line and UTF-16 column
/// for SCIP type matching.
pub fn extract_file_with(
    imports: &Imports,
    extraction: Extraction,
    core: CoreGroups,
    path: &str,
    text: &str,
) -> crate::ExtractedFile {
    let mut out = Out::new(path, text);
    if core.declarations {
        out.file();
    }
    let file_path = out.path();
    out.row("ts:file", vec![file_path]);
    let syntax = extraction.syntax.groups();
    let needs_script = core.declarations
        || core.imports
        || core.exports
        || core.references
        || core.method_calls
        || syntax.any_script();
    let mut syntax_state = crate::syntax::State::default();
    if crate::astro::is_astro(path) {
        let parsed = crate::astro::parse(text);
        for error in parsed.errors {
            out.set_offset(0);
            let line = out.line_of(error.offset);
            out.row(
                "ts:parse_error",
                vec![out.path(), line.into(), FactValue::from(error.message)],
            );
        }
        let mut script_index = 0usize;
        for script in parsed.scripts {
            let scope = if script.kind == crate::astro::ScriptKind::Frontmatter {
                None
            } else {
                let id = format!("{path}#script:{script_index}");
                script_index += 1;
                Some(id)
            };
            if core.astro_scripts {
                out.set_offset(0);
                let start_line = out.line_of(script.offset);
                let trimmed = script.text.trim_end_matches(['\r', '\n']);
                let end_len = u32::try_from(trimmed.len().saturating_sub(1)).unwrap_or(0);
                let end_line = out.line_of(script.offset.saturating_add(end_len));
                let kind = out.str(script.kind.as_str());
                out.row(
                    "astro:script",
                    vec![out.path(), kind, start_line.into(), end_line.into()],
                );
            }
            if needs_script {
                out.set_offset(script.offset);
                extract_source(
                    imports,
                    extraction,
                    core,
                    text,
                    script.text,
                    script.source_type,
                    scope.as_deref(),
                    &mut out,
                    &mut syntax_state,
                );
            }
        }
        return out.finish();
    }
    if crate::vue::is_vue(path) {
        crate::vue_template::extract(text, core.vue_tags, syntax.vue_template, &mut out);
        if needs_script {
            for script in crate::vue::scripts(text) {
                out.set_offset(script.offset);
                extract_source(
                    imports,
                    extraction,
                    core,
                    text,
                    script.text,
                    script.source_type,
                    None,
                    &mut out,
                    &mut syntax_state,
                );
            }
        }
        return out.finish();
    }
    if !needs_script {
        return out.finish();
    }
    let source_type = SourceType::from_path(path).unwrap_or_default();
    extract_source(
        imports,
        extraction,
        core,
        text,
        text,
        source_type,
        None,
        &mut out,
        &mut syntax_state,
    );
    out.finish()
}

#[expect(clippy::too_many_arguments)]
fn extract_source(
    imports: &Imports,
    extraction: Extraction,
    core: CoreGroups,
    full_text: &str,
    text: &str,
    source_type: SourceType,
    scope: Option<&str>,
    out: &mut Out,
    syntax_state: &mut crate::syntax::State,
) {
    let syntax = extraction.syntax.groups();
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, text, source_type)
        .with_options(parse_options())
        .parse();
    for error in parsed.diagnostics.errors() {
        let at = error
            .labels
            .as_ref()
            .first()
            .map_or(0, oxc_span::LabeledSpan::offset);
        let line = out.line_of(at);
        out.row(
            "ts:parse_error",
            vec![
                out.path(),
                line.into(),
                FactValue::from(error.message.as_ref()),
            ],
        );
    }
    if parsed.fatal_error {
        return;
    }
    let semantic = SemanticBuilder::new()
        .with_build_nodes(true)
        .build(&parsed.program)
        .semantic;
    let mut file = File {
        out,
        full_text,
        imports,
        scoping: semantic.scoping(),
        nodes: semantic.nodes(),
        scope,
        declarations: Vec::new(),
        by_id: FxHashMap::default(),
        by_node: FxHashMap::default(),
        by_symbol: FxHashMap::default(),
        imported: FxHashMap::default(),
        resolved: FxHashMap::default(),
    };
    if core.declarations {
        file.declarations();
        file.members();
    }
    if core.imports {
        file.imports(&parsed.module_record, core.references);
    }
    if core.exports {
        file.exports(&parsed.module_record);
    }
    if core.references || core.method_calls {
        let enclosing = file.precompute_enclosing();
        if core.references {
            file.references(&enclosing);
        }
        if core.method_calls {
            file.method_calls(&enclosing);
        }
    }
    let known = if syntax.any_script() {
        if syntax.needs_ids() {
            Some(file.known())
        } else {
            Some(crate::ids::Known::default())
        }
    } else {
        None
    };
    let File { out, .. } = file;
    if let Some(known) = known {
        let program = &parsed.program;
        crate::syntax::extract(
            out,
            known,
            semantic.scoping(),
            semantic.nodes(),
            program,
            syntax,
            syntax_state,
        );
    }
}

/// How files are parsed: their regular expressions too, and a `return` outside a function
/// (as `CommonJS` modules have) isn't an error.
fn parse_options() -> ParseOptions {
    ParseOptions {
        parse_regular_expression: true,
        allow_return_outside_function: true,
        ..ParseOptions::default()
    }
}

/// A file being read: its semantic model and what was found so far.
struct File<'s, 'a> {
    out: &'s mut Out,
    full_text: &'s str,
    imports: &'s Imports,
    scoping: &'s Scoping,
    nodes: &'s AstNodes<'a>,
    /// Optional per-block scope prefix (e.g. `src/Card.astro#script:0`) so client
    /// `<script>` bindings stay separate from frontmatter bindings.
    scope: Option<&'s str>,
    declarations: Vec<Declaration>,
    /// Declarations by name: an overload declares again what's declared.
    by_id: FxHashMap<String, usize>,
    /// Declarations by the node that declares them.
    by_node: FxHashMap<NodeId, usize>,
    by_symbol: FxHashMap<SymbolId, usize>,
    /// Imports by local name.
    imported: FxHashMap<String, Imported>,
    /// Each specifier's target, resolved once.
    resolved: FxHashMap<String, Target>,
}

impl File<'_, '_> {
    fn path(&self) -> String {
        self.out.path.to_string()
    }

    fn line(&self, span: Span) -> u32 {
        self.out.line_of(span.start)
    }

    fn declare(
        &mut self,
        name: &str,
        kind: &str,
        node: NodeId,
        parent: Option<usize>,
        span: Span,
    ) -> usize {
        let id = match (parent, self.scope) {
            (Some(parent), _) => format!("{}.{name}", self.declarations[parent].id),
            (None, Some(scope)) => format!("{scope}.{name}"),
            (None, None) => id::declaration(&self.path(), name),
        };
        if let Some(&declared) = self.by_id.get(&id) {
            self.by_node.entry(node).or_insert(declared);
            return declared;
        }
        let container = parent.map_or_else(|| self.path(), |p| self.declarations[p].id.clone());
        let line = self.line(span);
        self.out.symbol(&id, kind, name, &container, line);
        let index = self.declarations.len();
        self.by_id.insert(id.clone(), index);
        self.declarations.push(Declaration { id, parent });
        self.by_node.entry(node).or_insert(index);
        index
    }

    /// The file's top-level declarations, and an anonymous default export.
    fn declarations(&mut self) {
        let root = self.scoping.root_scope_id();
        let mut symbols: Vec<SymbolId> = self
            .scoping
            .symbol_ids()
            .filter(|&symbol| self.scoping.symbol_scope_id(symbol) == root)
            .collect();
        symbols.sort_by_key(|&symbol| self.scoping.symbol_span(symbol).start);
        for symbol in symbols {
            let node = self.scoping.symbol_declaration(symbol);
            let Some(kind) = kind_of(self.scoping.symbol_flags(symbol), self.nodes.kind(node))
            else {
                continue;
            };
            let name = self.scoping.symbol_name(symbol).to_owned();
            let span = self.scoping.symbol_span(symbol);
            let index = self.declare(&name, kind, node, None, span);
            self.by_symbol.insert(symbol, index);
        }
        for node in self.nodes.iter() {
            let AstKind::ExportDefaultDeclaration(export) = node.kind() else {
                continue;
            };
            let (kind, inner) = match &export.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(f) if f.id.is_none() => {
                    ("function", f.node_id())
                }
                ExportDefaultDeclarationKind::ClassDeclaration(c) if c.id.is_none() => {
                    ("class", c.node_id())
                }
                _ => continue,
            };
            let index = self.declare("default", kind, inner, None, export.span);
            self.by_node.insert(node.id(), index);
        }
    }

    /// The members of the file's classes.
    fn members(&mut self) {
        let mut found = Vec::new();
        for node in self.nodes.iter() {
            let (key, kind, span) = match node.kind() {
                AstKind::MethodDefinition(method) => (&method.key, "method", method.span),
                AstKind::PropertyDefinition(property) => {
                    let kind = match &property.value {
                        Some(
                            Expression::ArrowFunctionExpression(_)
                            | Expression::FunctionExpression(_),
                        ) => "method",
                        _ => "field",
                    };
                    (&property.key, kind, property.span)
                }
                AstKind::AccessorProperty(property) => (&property.key, "field", property.span),
                _ => continue,
            };
            let Some(name) = member_name(key) else {
                continue;
            };
            // A member's parent is its class's body, whose parent is the class.
            let class = self.nodes.parent_id(self.nodes.parent_id(node.id()));
            if let Some(&class) = self.by_node.get(&class) {
                found.push((name, kind, node.id(), class, span));
            }
        }
        for (name, kind, node, class, span) in found {
            self.declare(&name, kind, node, Some(class), span);
        }
    }

    fn resolve(&mut self, specifier: &str) -> Target {
        if let Some(target) = self.resolved.get(specifier) {
            return target.clone();
        }
        let target = self.imports.resolve(&self.path(), specifier);
        let (file, spec, to) = (
            self.out.path(),
            self.out.str(specifier),
            self.out.str(target.id()),
        );
        self.out
            .row("ts:resolved", vec![file.clone(), spec.clone(), to]);
        if let Target::Unresolved(_) = target {
            self.out.row("ts:unresolved", vec![file, spec]);
        }
        self.resolved.insert(specifier.to_owned(), target.clone());
        target
    }

    /// The file's imports, each a reference from the file to what it imports.
    fn imports(&mut self, record: &ModuleRecord<'_>, emit_refs: bool) {
        let path = self.path();
        for entry in &record.import_entries {
            let specifier = entry.module_request.name.as_str();
            let target = self.resolve(specifier);
            let name = match &entry.import_name {
                ImportImportName::Name(name) => ImportName::Named(name.name.to_string()),
                ImportImportName::Default(_) => ImportName::Default,
                ImportImportName::NamespaceObject => ImportName::Namespace,
            };
            let local = entry.local_name.name.to_string();
            let row = vec![
                self.out.path(),
                self.out.str(&local),
                self.out.str(target.id()),
                self.out.str(name.as_str()),
                FactValue::from(self.line(entry.local_name.span)),
            ];
            self.out.row("ts:import", row);
            let import_kind = if entry.is_type { "type" } else { "value" };
            let kind_row = vec![
                self.out.path(),
                self.out.str(specifier),
                self.out.str(target.id()),
                self.out.str(import_kind),
            ];
            self.out.row("ts:import_kind", kind_row);
            if emit_refs {
                let to = imported(&target, &name);
                let kind = if entry.is_type { "type" } else { "use" };
                let line = self.line(entry.statement_span);
                self.out.reference(&path, &to, kind, line);
            }
            self.imported.insert(local, Imported { target, name });
        }
        // `import "./polyfill"`, and `import("./page")` with a string.
        let named_specifiers: FxHashSet<&str> = record
            .import_entries
            .iter()
            .map(|e| e.module_request.name.as_str())
            .collect();
        let mut bare: Vec<(String, Span)> = record
            .requested_modules
            .iter()
            .filter(|(specifier, requests)| {
                requests.iter().any(|r| r.is_import)
                    && !named_specifiers.contains(specifier.as_str())
            })
            .filter_map(|(specifier, requests)| {
                let request = requests.iter().find(|r| r.is_import)?;
                Some((specifier.to_string(), request.statement_span))
            })
            .collect();
        let text = self.nodes.program().source_text;
        for import in &record.dynamic_imports {
            let written = import.module_request.source_text(text);
            if let Some(specifier) = string_literal(written) {
                bare.push((specifier.to_owned(), import.span));
            }
        }
        bare.sort_by_key(|(_, span)| span.start);
        for (specifier, span) in bare {
            let target = self.resolve(&specifier);
            let line = self.line(span);
            let row = vec![
                self.out.path(),
                self.out.str(""),
                self.out.str(target.id()),
                self.out.str("*"),
                FactValue::from(line),
            ];
            self.out.row("ts:import", row);
            let kind_row = vec![
                self.out.path(),
                self.out.str(&specifier),
                self.out.str(target.id()),
                self.out.str("value"),
            ];
            self.out.row("ts:import_kind", kind_row);
            if emit_refs {
                self.out.reference(
                    &path,
                    &imported(&target, &ImportName::Namespace),
                    "use",
                    line,
                );
            }
        }
    }

    /// The file's exports and re-exports. An export under another name than its
    /// declaration's is a symbol of its own, referring to what it exports, so another
    /// file importing it names something that exists.
    fn exports(&mut self, record: &ModuleRecord<'_>) {
        for entry in &record.local_export_entries {
            self.local_export(entry);
        }
        for entry in &record.indirect_export_entries {
            self.reexport(entry);
        }
        for entry in &record.star_export_entries {
            self.star_export(entry);
        }
    }

    /// `export function f`, `export { a as b }`, `export default <expression>`.
    fn local_export(&mut self, entry: &ExportEntry<'_>) {
        let path = self.path();
        let Some(name) = export_name(&entry.export_name) else {
            return;
        };
        let local = match &entry.local_name {
            ExportLocalName::Name(local) | ExportLocalName::Default(local) => {
                local.name.to_string()
            }
            ExportLocalName::Null => name.clone(),
        };
        let declared = |wanted: &str| {
            let id = id::declaration(&path, wanted);
            self.by_id
                .get(&id)
                .and_then(|&ix| self.declarations[ix].parent.is_none().then_some(id))
        };
        let exported = declared(&local).or_else(|| declared(&name));
        let alias = id::declaration(&path, &name);
        let line = self.line(entry.span);
        let target = if let Some(declared) = exported {
            declared
        } else {
            // `export default <expression>`: the expression is the export.
            self.out.symbol(&alias, "value", &name, &path, line);
            alias.clone()
        };
        let row = vec![self.out.path(), self.out.str(&name), self.out.str(&target)];
        self.out.row("ts:export", row);
        if target != alias {
            self.out.symbol(&alias, "export", &name, &path, line);
            self.out
                .reference(&alias, &To::Project(target), "use", line);
        }
    }

    /// `export { a as b } from "./m"`, `export * as ns from "./m"`.
    fn reexport(&mut self, entry: &ExportEntry<'_>) {
        let path = self.path();
        let (Some(request), Some(name)) = (&entry.module_request, export_name(&entry.export_name))
        else {
            return;
        };
        let imported_name = match &entry.import_name {
            ExportImportName::Name(imported) => ImportName::Named(imported.name.to_string()),
            ExportImportName::All | ExportImportName::AllButDefault => ImportName::Namespace,
            ExportImportName::Null => return,
        };
        let specifier = request.name.as_str();
        let target = self.resolve(specifier);
        let row = vec![
            self.out.path(),
            self.out.str(&name),
            self.out.str(target.id()),
            self.out.str(imported_name.as_str()),
        ];
        self.out.row("ts:reexport", row);
        let import_kind = if entry.is_type { "type" } else { "value" };
        let kind_row = vec![
            self.out.path(),
            self.out.str(specifier),
            self.out.str(target.id()),
            self.out.str(import_kind),
        ];
        self.out.row("ts:import_kind", kind_row);
        let alias = id::declaration(&path, &name);
        let line = self.line(entry.span);
        self.out.symbol(&alias, "export", &name, &path, line);
        let ref_kind = if entry.is_type { "type" } else { "use" };
        self.out
            .reference(&alias, &imported(&target, &imported_name), ref_kind, line);
    }

    /// `export * from "./m"`.
    fn star_export(&mut self, entry: &ExportEntry<'_>) {
        let path = self.path();
        let Some(request) = &entry.module_request else {
            return;
        };
        let specifier = request.name.as_str();
        let target = self.resolve(specifier);
        let row = vec![
            self.out.path(),
            self.out.str("*"),
            self.out.str(target.id()),
            self.out.str("*"),
        ];
        self.out.row("ts:reexport", row);
        let import_kind = if entry.is_type { "type" } else { "value" };
        let kind_row = vec![
            self.out.path(),
            self.out.str(specifier),
            self.out.str(target.id()),
            self.out.str(import_kind),
        ];
        self.out.row("ts:import_kind", kind_row);
        let line = self.line(entry.span);
        let ref_kind = if entry.is_type { "type" } else { "use" };
        self.out.reference(
            &path,
            &imported(&target, &ImportName::Namespace),
            ref_kind,
            line,
        );
    }

    /// What the syntax facts need of what's been named: declarations, by node and by
    /// symbol, and imports, by local name.
    fn known(&self) -> crate::ids::Known {
        let id = |index: &usize| self.declarations[*index].id.clone();
        let imported = self
            .imported
            .iter()
            .map(|(local, import)| {
                let (To::Project(to) | To::Outside(to)) = imported(&import.target, &import.name);
                (local.clone(), to)
            })
            .collect();
        crate::ids::Known {
            declared: self
                .by_node
                .iter()
                .map(|(node, i)| (*node, id(i)))
                .collect(),
            symbols: self
                .by_symbol
                .iter()
                .map(|(symbol, i)| (*symbol, id(i)))
                .collect(),
            imported,
        }
    }

    /// Precomputes the innermost enclosing declaration for every node in one linear pass.
    fn precompute_enclosing(&self) -> Vec<Option<usize>> {
        let mut enclosing = vec![None; self.nodes.len()];
        for (id, _) in self.nodes.iter_enumerated() {
            let idx = id.index();
            let parent = self.nodes.parent_id(id).index();
            enclosing[idx] = self
                .by_node
                .get(&id)
                .copied()
                .or_else(|| (idx > 0).then(|| enclosing[parent]).flatten());
        }
        enclosing
    }

    /// The symbol a node is written in: the innermost declaration around it, or the file.
    fn enclosing_of(&self, enclosing: &[Option<usize>], node: NodeId) -> String {
        let parent = self.nodes.parent_id(node).index();
        enclosing
            .get(parent)
            .copied()
            .flatten()
            .map_or_else(|| self.path(), |index| self.declarations[index].id.clone())
    }

    /// Every name used in the file that resolves to a declaration of it, an import, or a
    /// global.
    fn references(&mut self, enclosing: &[Option<usize>]) {
        let mut found = Vec::new();
        for node in self.nodes.iter() {
            let AstKind::IdentifierReference(identifier) = node.kind() else {
                continue;
            };
            let Some(reference) = identifier.reference_id.get() else {
                continue;
            };
            let reference = self.scoping.get_reference(reference);
            let name = identifier.name.as_str();
            let to = match reference.symbol_id() {
                Some(symbol) => {
                    if let Some(&index) = self.by_symbol.get(&symbol) {
                        To::Project(self.declarations[index].id.clone())
                    } else if let Some(import) = self.imported.get(name) {
                        match (&import.name, self.member_of(node.id(), identifier.span)) {
                            (ImportName::Namespace, Some(member)) => {
                                imported(&import.target, &ImportName::Named(member))
                            }
                            (name, _) => imported(&import.target, name),
                        }
                    } else {
                        // A parameter or a local variable.
                        continue;
                    }
                }
                None => To::Outside(name.to_owned()),
            };
            let kind = if reference.is_type() {
                "type"
            } else {
                self.use_of(node.id(), identifier.span)
            };
            found.push((
                self.enclosing_of(enclosing, node.id()),
                to,
                kind,
                self.line(identifier.span),
            ));
        }
        for (from, to, kind, line) in found {
            self.out.reference(&from, &to, kind, line);
        }
    }

    /// `x` in `x.member`: the member's name.
    fn member_of(&self, node: NodeId, span: Span) -> Option<String> {
        match self.nodes.parent_kind(node) {
            AstKind::StaticMemberExpression(member) if member.object.span() == span => {
                Some(member.property.name.to_string())
            }
            _ => None,
        }
    }

    /// How a value is used: called (or constructed, or rendered), or otherwise.
    fn use_of(&self, node: NodeId, span: Span) -> &'static str {
        match self.nodes.parent_kind(node) {
            AstKind::CallExpression(call) if call.callee.span() == span => "call",
            AstKind::NewExpression(new) if new.callee.span() == span => "call",
            AstKind::JSXOpeningElement(element)
                if matches!(&element.name, JSXElementName::IdentifierReference(_)) =>
            {
                "call"
            }
            _ => "value",
        }
    }

    /// Every `x.name(...)` call, by the method's name, recording its UTF-16 column for SCIP.
    fn method_calls(&mut self, enclosing: &[Option<usize>]) {
        let mut found = Vec::new();
        for node in self.nodes.iter() {
            let AstKind::CallExpression(call) = node.kind() else {
                continue;
            };
            let Expression::StaticMemberExpression(member) = &call.callee else {
                continue;
            };
            found.push((
                self.enclosing_of(enclosing, node.id()),
                member.property.name.to_string(),
                self.line(member.property.span),
                self.out
                    .utf16_column_of(self.full_text, member.property.span.start),
            ));
        }
        let file = self.path();
        for (from, name, line, column) in found {
            let row = vec![
                self.out.str(&from),
                self.out.str(&name),
                self.out.path(),
                line.into(),
            ];
            self.out.row("ts:method_call", row);
            self.out.method_call(crate::MethodCallSite {
                from,
                name,
                file: file.clone(),
                line,
                column,
            });
        }
    }
}

/// The name an entry exports under, if any.
fn export_name(name: &ExportExportName<'_>) -> Option<String> {
    match name {
        ExportExportName::Name(name) => Some(name.name.to_string()),
        ExportExportName::Default(_) => Some("default".to_owned()),
        ExportExportName::Null => None,
    }
}

/// What an import of `name` from `target` refers to.
fn imported(target: &Target, name: &ImportName) -> To {
    let module = target.id();
    let id = match name {
        ImportName::Namespace => module.to_owned(),
        ImportName::Default => id::declaration(module, "default"),
        ImportName::Named(name) => id::declaration(module, name),
    };
    match target {
        Target::Project(_) => To::Project(id),
        Target::External(_) | Target::Unresolved(_) => To::Outside(id),
    }
}

/// A declaration's kind, if it's one semguard names.
fn kind_of(flags: SymbolFlags, node: AstKind<'_>) -> Option<&'static str> {
    if flags.intersects(SymbolFlags::Import | SymbolFlags::TypeImport) {
        return None;
    }
    if flags.contains(SymbolFlags::Class) {
        Some("class")
    } else if flags.contains(SymbolFlags::Function) {
        Some("function")
    } else if flags.contains(SymbolFlags::Interface) {
        Some("interface")
    } else if flags.contains(SymbolFlags::TypeAlias) {
        Some("type")
    } else if flags.intersects(SymbolFlags::Enum) {
        Some("enum")
    } else if flags.intersects(SymbolFlags::Namespace) {
        Some("namespace")
    } else if flags.intersects(SymbolFlags::Variable) {
        match node {
            AstKind::VariableDeclarator(declarator) => match &declarator.init {
                Some(
                    Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_),
                ) => Some("function"),
                _ => Some("variable"),
            },
            _ => Some("variable"),
        }
    } else {
        None
    }
}

fn member_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::PrivateIdentifier(private) => Some(format!("#{}", private.name)),
        key => key.static_name().map(|name| name.display().to_string()),
    }
}

/// The text of a string literal as written, without its quotes.
fn string_literal(written: &str) -> Option<&str> {
    let quote = written.chars().next()?;
    if !matches!(quote, '"' | '\'' | '`') || written.len() < 2 || !written.ends_with(quote) {
        return None;
    }
    let inner = &written[1..written.len() - 1];
    (!inner.contains("${")).then_some(inner)
}
