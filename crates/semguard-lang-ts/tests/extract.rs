//! Each file's facts, from fixtures written to a temporary project.

use std::path::Path;

use semguard_graph::{FactSet, FactValue};
use semguard_lang_ts::{Imports, extract};

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = tmp.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    tmp
}

fn facts_of(root: &Path, path: &str) -> FactSet {
    let text = std::fs::read_to_string(root.join(path)).unwrap();
    extract(
        &Imports::new(root),
        semguard_lang_ts::Extraction::default(),
        path,
        &text,
    )
}

fn rows(facts: &FactSet, relation: &str) -> Vec<String> {
    let mut rows: Vec<String> = facts
        .get(relation)
        .iter()
        .map(|row| {
            row.iter()
                .map(|value| match value {
                    FactValue::Str(text) => text.to_string(),
                    FactValue::Int(number) => number.to_string(),
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    rows.sort();
    rows
}

#[test]
fn declarations_are_symbols_of_their_file() {
    let tmp = project(&[(
        "src/ui/button.tsx",
        "export interface Props { label: string }\n\
         export type Size = 's' | 'm';\n\
         export enum Tone { Loud, Quiet }\n\
         const DEFAULT = 's';\n\
         export const render = (p: Props) => p.label;\n\
         export class Button {\n  size = DEFAULT;\n  click() { return render({ label: '' }); }\n  #secret() {}\n}\n\
         export default function () {}\n",
    )]);
    let facts = facts_of(tmp.path(), "src/ui/button.tsx");
    assert_eq!(
        rows(&facts, "symbol"),
        [
            "src/ui/button.tsx module button.tsx",
            "src/ui/button.tsx#Button class Button",
            "src/ui/button.tsx#Button.#secret method #secret",
            "src/ui/button.tsx#Button.click method click",
            "src/ui/button.tsx#Button.size field size",
            "src/ui/button.tsx#DEFAULT variable DEFAULT",
            "src/ui/button.tsx#Props interface Props",
            "src/ui/button.tsx#Size type Size",
            "src/ui/button.tsx#Tone enum Tone",
            "src/ui/button.tsx#default function default",
            "src/ui/button.tsx#render function render",
        ]
    );
    let within = rows(&facts, "within");
    for expected in [
        "src/ui/button.tsx#Button.click src/ui/button.tsx#Button",
        "src/ui/button.tsx#Button.click src/ui/button.tsx",
        "src/ui/button.tsx#Button.click src/ui",
        "src/ui/button.tsx#Button.click .",
        "src/ui/button.tsx src",
    ] {
        assert!(within.contains(&expected.to_owned()), "{expected}");
    }
    assert!(rows(&facts, "parent").contains(&"src/ui/button.tsx src/ui".to_owned()));
    assert!(
        rows(&facts, "defined_at")
            .contains(&"src/ui/button.tsx#Button.click src/ui/button.tsx 8".to_owned())
    );
}

#[test]
fn references_in_a_file_are_from_their_declaration() {
    let tmp = project(&[(
        "a.ts",
        "function helper(n: number) { return n; }\n\
         export function main() {\n  const x = helper(1);\n  console.log(x);\n  return new Map();\n}\n",
    )]);
    let refs = rows(&facts_of(tmp.path(), "a.ts"), "ref");
    assert_eq!(
        refs,
        [
            "a.ts#main Map call a.ts 5",
            "a.ts#main a.ts#helper call a.ts 3",
            "a.ts#main console value a.ts 4",
        ],
        "parameters and locals aren't references"
    );
}

#[test]
fn imports_name_what_another_file_declares_without_reading_it() {
    let tmp = project(&[
        (
            "tsconfig.json",
            r#"{ "compilerOptions": { "baseUrl": ".", "paths": { "@/*": ["src/*"] } } }"#,
        ),
        (
            "src/lib/math.ts",
            "export const add = (a: number, b: number) => a + b;\n",
        ),
        (
            "src/lib/index.ts",
            "export { add as plus } from './math';\nexport * from './math';\n",
        ),
        (
            "src/app.ts",
            "import { add } from './lib/math';\n\
             import * as lib from '@/lib/index';\n\
             import type { Thing } from './missing';\n\
             import React from 'react';\n\
             import './side';\n\
             export function run(t: Thing) { return add(1, lib.plus(2, 3)) && React; }\n\
             export async function lazy() { return import('./lib/math'); }\n",
        ),
        ("src/side.ts", "\n"),
    ]);
    let facts = facts_of(tmp.path(), "src/app.ts");
    assert_eq!(
        rows(&facts, "ts:import"),
        [
            "src/app.ts  src/lib/math.ts * 7",
            "src/app.ts  src/side.ts * 5",
            "src/app.ts React react default 4",
            "src/app.ts Thing ./missing Thing 3",
            "src/app.ts add src/lib/math.ts add 1",
            "src/app.ts lib src/lib/index.ts * 2",
        ]
    );
    let refs = rows(&facts, "ref");
    for expected in [
        "src/app.ts src/lib/math.ts#add use src/app.ts 1",
        "src/app.ts#run src/lib/math.ts#add call src/app.ts 6",
        // A namespace's member is the file's export of that name.
        "src/app.ts#run src/lib/index.ts#plus value src/app.ts 6",
        "src/app.ts#run react#default value src/app.ts 6",
        "src/app.ts#run ./missing#Thing type src/app.ts 6",
        "src/app.ts src/side.ts use src/app.ts 5",
        "src/app.ts src/lib/math.ts use src/app.ts 7",
    ] {
        assert!(
            refs.contains(&expected.to_owned()),
            "{expected} in {refs:#?}"
        );
    }
    assert_eq!(rows(&facts, "ts:unresolved"), ["src/app.ts ./missing"]);
    // References into the project lift to `src`'s children, once each; an unresolved
    // import isn't the project's, so lifts to nothing.
    assert_eq!(
        rows(&facts, "dep"),
        ["src src/app.ts src/lib", "src src/app.ts src/side.ts"]
    );
}

#[test]
fn a_js_specifier_names_a_declaration_file() {
    let tmp = project(&[
        ("src/api.d.ts", "export declare function f(): void;\n"),
        ("test/a.ts", "import { f } from '../src/api.js';\nf();\n"),
    ]);
    let facts = facts_of(tmp.path(), "test/a.ts");
    assert_eq!(
        rows(&facts, "ts:resolved"),
        ["test/a.ts ../src/api.js src/api.d.ts"]
    );
}

#[test]
fn an_export_under_another_name_is_a_symbol_referring_to_what_it_exports() {
    let tmp = project(&[
        ("src/lib/math.ts", "export const add = 1;\n"),
        (
            "src/lib/index.ts",
            "const local = 2;\nexport { local as two };\nexport { add as plus } from './math';\nexport * from './math';\n",
        ),
    ]);
    let facts = facts_of(tmp.path(), "src/lib/index.ts");
    assert_eq!(
        rows(&facts, "ts:export"),
        ["src/lib/index.ts two src/lib/index.ts#local"]
    );
    assert_eq!(
        rows(&facts, "ts:reexport"),
        [
            "src/lib/index.ts * src/lib/math.ts *",
            "src/lib/index.ts plus src/lib/math.ts add",
        ]
    );
    let refs = rows(&facts, "ref");
    assert!(refs.contains(
        &"src/lib/index.ts#two src/lib/index.ts#local use src/lib/index.ts 2".to_owned()
    ));
    assert!(
        refs.contains(
            &"src/lib/index.ts#plus src/lib/math.ts#add use src/lib/index.ts 3".to_owned()
        )
    );
    assert!(refs.contains(&"src/lib/index.ts src/lib/math.ts use src/lib/index.ts 4".to_owned()));
    let symbols = rows(&facts, "symbol");
    assert!(symbols.contains(&"src/lib/index.ts#plus export plus".to_owned()));
}

#[test]
fn a_file_that_doesn_t_parse_keeps_its_errors() {
    let tmp = project(&[("bad.ts", "export function (\n")]);
    let facts = facts_of(tmp.path(), "bad.ts");
    assert_eq!(
        rows(&facts, "ts:parse_error"),
        [
            "bad.ts 1 Expected function name",
            "bad.ts 2 Expected `)` but found `EOF`"
        ]
    );
    assert_eq!(
        rows(&facts, "symbol"),
        ["bad.ts module bad.ts"],
        "nothing but the file"
    );
}

#[test]
fn an_overloaded_member_is_one_symbol() {
    let tmp = project(&[(
        "a.d.ts",
        "export declare class C {\n  run(a: string): void;\n  run(a: number): void;\n}\n",
    )]);
    let facts = facts_of(tmp.path(), "a.d.ts");
    assert_eq!(
        rows(&facts, "symbol"),
        [
            "a.d.ts module a.d.ts",
            "a.d.ts#C class C",
            "a.d.ts#C.run method run"
        ]
    );
    let within = rows(&facts, "within");
    let mut unique = within.clone();
    unique.dedup();
    assert_eq!(within, unique, "each fact once");
}

#[test]
fn method_calls_are_by_name() {
    let tmp = project(&[(
        "a.ts",
        "export function f(xs: number[]) {\n  return xs.map(String).join(',');\n}\n",
    )]);
    assert_eq!(
        rows(&facts_of(tmp.path(), "a.ts"), "ts:method_call"),
        ["a.ts#f join a.ts 2", "a.ts#f map a.ts 2"]
    );
}

/// The syntax facts of a file: what's extracted when a rule reads them.
fn syntax_of(root: &Path, path: &str) -> FactSet {
    let text = std::fs::read_to_string(root.join(path)).unwrap();
    let extraction = semguard_lang_ts::Extraction {
        syntax: semguard_lang_ts::Syntax::Wanted,
    };
    extract(&Imports::new(root), extraction, path, &text)
}

#[test]
fn each_overload_is_a_function_of_its_own() {
    let tmp = project(&[(
        "src/a.ts",
        "export function read(x: string): string;\n\
         export function read(x: unknown): unknown;\n\
         export function read(x: unknown): unknown {\n  return x;\n}\n\
         export class C {\n  m(a: number): number;\n  m(a: unknown): unknown {\n    return a;\n  }\n}\n\
         export function outer() {\n  function inner(a: 1): 1;\n  function inner(a: unknown) {\n    return a;\n  }\n  return inner;\n}\n",
    )]);
    let facts = syntax_of(tmp.path(), "src/a.ts");
    let functions = rows(&facts, "ts:function");
    assert_eq!(
        functions,
        [
            "src/a.ts#C.m src/a.ts method src/a.ts 7",
            "src/a.ts#C.m'2 src/a.ts method src/a.ts 8",
            "src/a.ts#outer src/a.ts function src/a.ts 12",
            "src/a.ts#outer~inner src/a.ts#outer function src/a.ts 13",
            "src/a.ts#outer~inner'2 src/a.ts#outer function src/a.ts 14",
            "src/a.ts#read src/a.ts function src/a.ts 1",
            "src/a.ts#read'2 src/a.ts function src/a.ts 2",
            "src/a.ts#read'3 src/a.ts function src/a.ts 3",
        ],
        "{functions:#?}"
    );
    // Each of them returns a type of its own, where it's written.
    let returns = rows(&facts, "ts:returns");
    let lines: Vec<String> = returns
        .iter()
        .map(|row| {
            let ty = row.split(' ').nth(1).unwrap();
            let line = rows(&facts, "ts:type")
                .into_iter()
                .find(|t| t.starts_with(&format!("{ty} ")))
                .unwrap();
            format!(
                "{} {}",
                row.split(' ').next().unwrap(),
                line.rsplit(' ').next().unwrap()
            )
        })
        .collect();
    assert_eq!(
        lines,
        [
            "src/a.ts#C.m 7",
            "src/a.ts#C.m'2 8",
            "src/a.ts#outer~inner 13",
            "src/a.ts#read 1",
            "src/a.ts#read'2 2",
            "src/a.ts#read'3 3",
        ]
    );
}

#[test]
fn every_relation_only_syntax_has_is_one_of_the_syntax_facts() {
    let tmp = project(&[
        (
            "src/a.ts",
            "import { z } from 'zod';\n\
         /** The input. */\n\
         export type In = { a?: string; [k: string]: unknown } & Readonly<string[]>;\n\
         type Box<T> = { v: T };\n\
         export interface I<T = number> extends Base { m(this: Window, x: T): x is T }\n\
         export function f<T extends object>(this: unknown, { a }: In, ...r: [number]) {\n\
         \x20 const o = { ...r, a, b: a ? 1 : 2 } as const satisfies object;\n\
         \x20 let n: number = 1; // one\n\
         \x20 n = n.valueOf() + n.valueOf();\n\
         \x20 // It was given a number,\n\
         \x20 // SAFETY: it's a number.\n\
         \x20 const b: Box<string> = { v: n as unknown as string };\n\
         \x20 const { v } = b;\n\
         \x20 try { v!.trim(); } catch {}\n\
         \x20 switch (typeof o) {\n\
         \x20   case 'x': {\n\
         \x20     return z.string().parse(`${n}`);\n\
         \x20   }\n\
         \x20 }\n\
         \x20 return (() => <T,>(t: T) => t)();\n\
         }\n",
        ),
        (
            "src/b.vue",
            "<template><div class=\"hi\">{{ msg }}</div></template>\n",
        ),
    ]);
    let imports = Imports::new(tmp.path());
    let mut without = extract(
        &imports,
        semguard_lang_ts::Extraction::default(),
        "src/a.ts",
        &std::fs::read_to_string(tmp.path().join("src/a.ts")).unwrap(),
    );
    without.extend(extract(
        &imports,
        semguard_lang_ts::Extraction::default(),
        "src/b.vue",
        &std::fs::read_to_string(tmp.path().join("src/b.vue")).unwrap(),
    ));
    let mut with = syntax_of(tmp.path(), "src/a.ts");
    with.extend(syntax_of(tmp.path(), "src/b.vue"));
    let only: Vec<&str> = with
        .relations()
        .filter(|(relation, tuples)| !tuples.is_empty() && without.get(relation).is_empty())
        .map(|(relation, _)| relation)
        .collect();
    let unlisted: Vec<&&str> = only
        .iter()
        .filter(|r| !semguard_lang_ts::is_syntax(r))
        .collect();
    assert!(unlisted.is_empty(), "not in SYNTAX: {unlisted:?}");
    let missing: Vec<&&str> = semguard_lang_ts::SYNTAX
        .iter()
        .filter(|r| !only.contains(r))
        .collect();
    assert!(missing.is_empty(), "none in the fixture: {missing:?}");
    let known: Vec<&str> = semguard_lang_ts::RELATIONS.iter().map(|r| r.name).collect();
    let unknown: Vec<&&str> = semguard_lang_ts::SYNTAX
        .iter()
        .filter(|r| !known.contains(r))
        .collect();
    assert!(unknown.is_empty(), "not in RELATIONS: {unknown:?}");
}

#[test]
fn a_declaration_and_the_function_it_holds_name_their_types_apart() {
    let tmp = project(&[(
        "src/a.ts",
        "export const f: Handler<{ a: 1 }> = (x: { b: 2 }): { c: 3 } => x as never;\n",
    )]);
    let facts = syntax_of(tmp.path(), "src/a.ts");
    let types = rows(&facts, "ts:type");
    let mut ids: Vec<&str> = types.iter().map(|t| t.split(' ').next().unwrap()).collect();
    let all = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), all, "each type its own name: {types:#?}");
}

#[test]
fn comments_are_facts_with_their_words_where_they_are_and_the_code_after_them() {
    let tmp = project(&[(
        "src/a.ts",
        "// Get the user\nconst user = getUser(1);\n\
         /**\n * Loads it, then caches it.\n */\nexport function load() {}\n\
         const x = 1; // trailing\n\
         /* eslint-disable-next-line no-console */\n\
         // A paragraph\n// of two lines\nconst y = 2;\n",
    )]);
    let facts = syntax_of(tmp.path(), "src/a.ts");
    assert_eq!(
        rows(&facts, "ts:comment"),
        [
            "src/a.ts~c0 line Get the user src/a.ts 1",
            "src/a.ts~c1 doc Loads it, then caches it. src/a.ts 3",
            "src/a.ts~c2 line trailing src/a.ts 7",
            "src/a.ts~c3 block eslint-disable-next-line no-console src/a.ts 8",
            "src/a.ts~c4 line A paragraph src/a.ts 9",
            "src/a.ts~c5 line of two lines src/a.ts 10",
        ]
    );
    let words = rows(&facts, "ts:comment_word");
    assert!(words.contains(&"src/a.ts~c0 get".to_owned()), "{words:?}");
    assert!(
        words.contains(&"src/a.ts~c1 caches".to_owned()),
        "{words:?}"
    );
    // The code right after a comment, whatever else is around it: the trailing comment
    // and the paragraph run on into each other, and only the paragraph's last line has
    // code right after it. Which of them speaks of that code is the rules' call.
    let code: Vec<String> = rows(&facts, "ts:comment_code_word");
    assert_eq!(
        code,
        [
            "src/a.ts~c0 1",
            "src/a.ts~c0 const",
            "src/a.ts~c0 get",
            "src/a.ts~c0 user",
            "src/a.ts~c1 export",
            "src/a.ts~c1 function",
            "src/a.ts~c1 load",
            "src/a.ts~c5 2",
            "src/a.ts~c5 const",
            "src/a.ts~c5 y",
        ]
    );
    assert_eq!(rows(&facts, "ts:comment_beside"), ["src/a.ts~c2 before"]);
    assert_eq!(
        rows(&facts, "ts:comment_run"),
        [
            "src/a.ts~c2 src/a.ts~c3",
            "src/a.ts~c3 src/a.ts~c4",
            "src/a.ts~c4 src/a.ts~c5",
        ]
    );
}

#[test]
fn files_and_type_vs_value_import_kinds_are_project_facts() {
    let tmp = project(&[
        (
            "src/types.ts",
            "export type T = number;\nexport const v = 1;\n",
        ),
        ("src/poly.ts", "export {};\n"),
        (
            "src/a.ts",
            "import type { T } from './types';\n\
             import { v } from './types';\n\
             import './poly';\n\
             export type { T as Out } from './types';\n\
             export { v as out } from './types';\n\
             export type X = T;\n\
             export const y = v;\n",
        ),
    ]);
    let facts = extract(
        &Imports::new(tmp.path()),
        semguard_lang_ts::Extraction::default(),
        "src/a.ts",
        &std::fs::read_to_string(tmp.path().join("src/a.ts")).unwrap(),
    );
    assert_eq!(rows(&facts, "ts:file"), ["src/a.ts"]);
    assert_eq!(
        rows(&facts, "ts:import_kind"),
        [
            "src/a.ts ./poly src/poly.ts value",
            "src/a.ts ./types src/types.ts type",
            "src/a.ts ./types src/types.ts value",
        ]
    );
}

#[test]
fn template_parts_preserve_ordered_segments_and_raw_vs_cooked() {
    let tmp = project(&[(
        "routes.ts",
        "export const orders = (id: string) => `/orders/${id}/run`;\n\
         export const adjacent = (a: string, b: string) => `${a}${b}`;\n\
         export const escaped = (x: string) => `a\\n${x}\\tb`;\n\
         export const tagged = (sql: any, id: string) => sql`SELECT * FROM orders WHERE id = ${id}`;\n",
    )]);
    let text = std::fs::read_to_string(tmp.path().join("routes.ts")).unwrap();
    let facts = extract(
        &Imports::new(tmp.path()),
        semguard_lang_ts::Extraction {
            syntax: semguard_lang_ts::Syntax::Wanted,
        },
        "routes.ts",
        &text,
    );
    let parts = facts.get("ts:template_part");
    let has = |idx: i64, cooked: &str, raw: &str| {
        parts.iter().any(|row| {
            matches!(
                row.as_slice(),
                [
                    FactValue::Str(_),
                    FactValue::Int(i),
                    FactValue::Str(c),
                    FactValue::Str(r),
                ] if *i == idx && c.as_ref() == cooked && r.as_ref() == raw
            )
        })
    };
    assert!(has(0, "/orders/", "/orders/"), "{parts:?}");
    assert!(has(1, "/run", "/run"), "{parts:?}");
    // Adjacent substitutions preserve empty leading (0), intermediate (1) and trailing (2) segments.
    let adjacent_expr = facts
        .get("ts:expr")
        .iter()
        .find_map(|row| match row.as_slice() {
            [
                FactValue::Str(id),
                FactValue::Str(within),
                FactValue::Str(kind),
                ..,
            ] if within.as_ref() == "routes.ts#adjacent" && kind.as_ref() == "template" => {
                Some(id.clone())
            }
            _ => None,
        })
        .unwrap();
    let adj_parts: Vec<(i64, &str, &str)> = parts
        .iter()
        .filter_map(|row| match row.as_slice() {
            [
                FactValue::Str(id),
                FactValue::Int(i),
                FactValue::Str(c),
                FactValue::Str(r),
            ] if *id == adjacent_expr => Some((*i, c.as_ref(), r.as_ref())),
            _ => None,
        })
        .collect();
    assert_eq!(adj_parts, [(0, "", ""), (1, "", ""), (2, "", "")]);
    assert!(has(0, "a\n", "a\\n"), "{parts:?}");
    assert!(has(1, "\tb", "\\tb"), "{parts:?}");
    assert!(
        has(
            0,
            "SELECT * FROM orders WHERE id = ",
            "SELECT * FROM orders WHERE id = "
        ),
        "{parts:?}"
    );
}

#[test]
fn granular_extraction_skips_unneeded_syntax_and_core_groups() {
    let tmp = project(&[(
        "app.ts",
        "// leading comment\n\
         import { readFile } from 'node:fs';\n\
         type Box<T> = { value: T };\n\
         export function run(x: Box<number>) { return readFile('a'); }\n",
    )]);
    let text = std::fs::read_to_string(tmp.path().join("app.ts")).unwrap();
    let syntax = semguard_lang_ts::SyntaxGroups::for_relations(["ts:expr", "ts:argument"], false);
    let core = semguard_lang_ts::CoreGroups::for_relations(["ts:import"], syntax);
    let facts = semguard_lang_ts::extract_with(
        &Imports::new(tmp.path()),
        semguard_lang_ts::Extraction {
            syntax: semguard_lang_ts::Syntax::Only(syntax),
        },
        core,
        "app.ts",
        &text,
    );
    assert!(!facts.get("ts:expr").is_empty());
    assert!(!facts.get("ts:argument").is_empty());
    assert!(!facts.get("ts:import").is_empty());
    // Unrequested syntax and core groups are skipped.
    assert!(facts.get("ts:node").is_empty());
    assert!(facts.get("ts:comment").is_empty());
    assert!(facts.get("ts:type").is_empty());
    assert!(facts.get("ts:statement").is_empty());
    assert!(facts.get("ts:identifier").is_empty());
    assert!(facts.get("ts:source_span").is_empty());
    assert!(facts.get("ref").is_empty());
    assert!(facts.get("ts:method_call").is_empty());
}

#[test]
fn vue_sfc_extracts_scripts_and_template_with_real_lines_and_spans() {
    let tmp = project(&[
        (
            "src/helper.ts",
            "export function greet() { return 'hi'; }\n",
        ),
        (
            "src/Card.vue",
            "<template>\n\
             \x20 <section class=\"card\">\n\
             \x20   <Badge @click=\"onClick\">{{ label }}</Badge>\n\
             \x20 </section>\n\
             </template>\n\
             \n\
             <script lang=\"ts\">\n\
             export interface Props { label: string }\n\
             </script>\n\
             \n\
             <script setup lang=\"ts\">\n\
             import { greet } from './helper';\n\
             const msg = greet();\n\
             </script>\n",
        ),
        (
            "src/Empty.vue",
            "<template><div /></template>\n<style>.x {}</style>\n",
        ),
    ]);
    let imports = Imports::new(tmp.path());
    let card_text = std::fs::read_to_string(tmp.path().join("src/Card.vue")).unwrap();
    let facts = extract(
        &imports,
        semguard_lang_ts::Extraction {
            syntax: semguard_lang_ts::Syntax::Wanted,
        },
        "src/Card.vue",
        &card_text,
    );
    assert!(
        facts.get("ts:parse_error").is_empty(),
        "{:?}",
        facts.get("ts:parse_error")
    );
    assert!(
        facts.get("ts:import").iter().any(|row| matches!(
            row.as_slice(),
            [
                FactValue::Str(file),
                FactValue::Str(local),
                FactValue::Str(target),
                FactValue::Str(name),
                FactValue::Int(12),
            ] if file.as_ref() == "src/Card.vue"
                && local.as_ref() == "greet"
                && target.as_ref() == "src/helper.ts"
                && name.as_ref() == "greet"
        )),
        "{:?}",
        facts.get("ts:import")
    );
    assert!(
        facts.get("vue:tag").iter().any(|row| matches!(
            row.as_slice(),
            [FactValue::Str(file), FactValue::Str(tag), FactValue::Int(3)]
                if file.as_ref() == "src/Card.vue" && tag.as_ref() == "Badge"
        )),
        "{:?}",
        facts.get("vue:tag")
    );
    // Spans in ts:source_span map to real byte offsets in the .vue file.
    let greet_span = facts
        .get("ts:expr")
        .iter()
        .find_map(|row| match row.as_slice() {
            [
                FactValue::Str(id),
                _,
                FactValue::Str(kind),
                FactValue::Str(name),
                _,
                FactValue::Int(13),
            ] if kind.as_ref() == "call" && name.as_ref() == "greet" => facts
                .get("ts:source_span")
                .iter()
                .find_map(|s| match s.as_slice() {
                    [
                        FactValue::Str(k),
                        FactValue::Str(sid),
                        FactValue::Int(start),
                        FactValue::Int(end),
                    ] if k.as_ref() == "ts:expr" && sid == id => {
                        Some((*start as usize)..(*end as usize))
                    }
                    _ => None,
                }),
            _ => None,
        })
        .unwrap();
    assert_eq!(&card_text[greet_span], "greet()");

    // Template-only Vue files produce no parse errors.
    let empty_text = std::fs::read_to_string(tmp.path().join("src/Empty.vue")).unwrap();
    let empty_facts = extract(
        &imports,
        semguard_lang_ts::Extraction {
            syntax: semguard_lang_ts::Syntax::Wanted,
        },
        "src/Empty.vue",
        &empty_text,
    );
    assert!(empty_facts.get("ts:parse_error").is_empty());
    assert!(
        empty_facts.get("vue:tag").iter().any(|row| matches!(
            row.as_slice(),
            [FactValue::Str(file), FactValue::Str(tag), FactValue::Int(1)]
                if file.as_ref() == "src/Empty.vue" && tag.as_ref() == "div"
        )),
        "{:?}",
        empty_facts.get("vue:tag")
    );
}
