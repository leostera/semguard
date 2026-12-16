import type { ReleasePost } from '../types.ts';

export const V0_9: ReleasePost = {
  slug: 'v0.9',
  version: '0.9.0',
  tag: 'v0.9',
  prevTag: 'v0.8',
  date: '2026-12-13',
  dateLabel: 'Dec. 13, 2026',
  title: 'Mega-scale memory and speed, Vue SFCs, inline ignore policies, and platform npm packages',
  summary:
    'SemGuard 0.9.0 cuts peak RSS by up to 6.8× and runs up to 12.6× faster on mega-scale repositories like Linux v6.14, VS Code, and CPython, adds Vue single-file component support, project-wide inline ignore policies, exact per-query TypeScript spans, Claude Code subagent hooks, and native per-platform npm packages.',
  ogImage: 'https://semguard.leostera.dev/og/v0.9.png',
  intro: [
    'SemGuard 0.9.0 is out. This release focuses on two things: making SemGuard hold bounded memory and stay fast on the largest real-world repositories (Linux kernel v6.14, VS Code, CPython, rust-analyzer), and closing every open gap reported by teams running it across TypeScript, Vue, Rust, and multi-agent workflows.',
    'All performance work preserves **exact finding parity to the single violation** — zero heuristics, zero approximations. Across the 60,372 C files in Linux v6.14, cold analysis drops from timing out past 5 minutes and 6.9+ GiB RSS down to **116.9 s at 2.29 GiB**, with cached checks in **2.50 s** and single-file edits in **2.17 s**. On VS Code (5,740 TypeScript files), cold checks drop **3.1×** to **6.96 s**, cached checks drop under a second (**999 ms**), and daemon cached checks answer in **66 ms**.',
    'Upgrade to 0.9.0 with:',
  ],
  installCmd: 'npm install -g semguard',
  sections: [
    {
      id: 'mega-scale',
      heading: 'Mega-scale memory and speed',
      blocks: [
        {
          kind: 'p',
          text: 'Running SemGuard against the full Linux kernel (`v6.14`, 60,372 C/H files), VS Code (`1.99.0`, 5,740 TypeScript files), CPython (`v3.13.3`, 3,030 Python + C files), and rust-analyzer surfaced several quadratic traps and memory cliffs that only appear past thousands of files. Every single one is now fixed and guarded by a new mega-scale benchmark harness (`bench/scale.ts --enforce`).',
        },
        {
          kind: 'table',
          caption: 'Full shipped packs before (v0.8) vs. after (v0.9) on Apple M4 Pro with exact violation parity',
          headers: ['Repository', 'Files', 'Findings', 'Cold (v0.8 → v0.9)', 'Peak RSS', 'Cached', 'Server cached'],
          numericCols: [1, 2, 3, 4, 5, 6],
          rows: [
            ['Linux kernel v6.14 (`c`)', '60,372', '727,614', '>300 s → **116.9 s**', '6.9+ → **2.29 GiB**', '2.50 s', '1.04 s'],
            ['VS Code 1.99.0 (`ts`, `structure`)', '5,740', '28,774', '21.3 s → **6.96 s**', '1,012 → **991 MiB**', '**999 ms**', '**66 ms**'],
            ['CPython v3.13.3 (`py`, `c`, `structure`)', '3,030', '37,184', '70.4 s → **5.60 s**', '10.4 → **1.56 GiB**', '830 ms', '**49 ms**'],
            ['rust-analyzer (`rust`, `structure`)', '956', '7,768', '2.47 s → **1.82 s**', '**670 MiB**', '441 ms', '**20 ms**'],
          ],
        },
        {
          kind: 'bullets',
          items: [
            '**Bounded 256-file chunk streaming**: summarized languages parse, evaluate per-file rules, and drop ephemeral tree-sitter ASTs per chunk instead of holding 60k ASTs in RAM simultaneously. Generated files at or above 4 MiB (such as Linux `asic_reg` headers) serialize AST evaluation so parallel workers never hold multiple multi-megabyte stores at once.',
            '**Lazy CST interning and sound static rule pre-filtering**: tree-sitter node kinds and field names are now interned lazily per file, and a greatest-fixed-point prerequisite analysis checks required base predicates, string constants, and ground-fact tables before invoking Datalog — skipping irrelevant rules (and unneeded library predicates) in O(1) with zero false negatives.',
            '**Eliminated quadratic rule blowups**: rewrote unseeded whole-AST parent closures and cubic `if / else if` chain joins across `universal-{identical-operands,self-assignment,duplicate-condition,identical-branches,unreachable-code}`, C pack rules (`unchecked-alloc`, `no-memset-sizeof-pointer`, `no-signed-char-ctype`, `no-vla`, `switch-missing-break`), C++ `use-after-move`, and TypeScript `no-async-{foreach,promise-executor}`.',
            '**Granular TypeScript extraction and parallel cache assembly**: TypeScript now extracts only the syntax and core fact groups active rules actually read, stores compact rule-key tables once per `TsState` (dropping ~189k duplicate `String` allocations on VS Code), and decodes cached files in parallel chunks.',
            '**Parallel cached inline suppressions**: suppression directive scans run in parallel across files and cache parsed directives by content digest.',
          ],
        },
      ],
    },
    {
      id: 'vue-and-ts',
      heading: 'Vue single-file components, template parts, and exact TypeScript spans',
      blocks: [
        {
          kind: 'p',
          text: 'The TypeScript frontend now discovers and checks **`.vue` single-file components** out of the box. `<script>` and `<script setup>` blocks feed every `ts:*` relation with real file-relative line numbers and source spans, while `<template>` blocks emit `vue:*` syntax facts for elements, attributes, directives, and interpolations.',
        },
        {
          kind: 'p',
          text: 'Template literals also gain **`ts:template_part(E, I, Text, Raw)`**, exposing ordered cooked and raw segments so rules can inspect SQL or HTML template strings without losing interpolation boundaries. And per-query focus resolution (`Focus::for_queries`) plus subject-bound queries across 33 TypeScript pack rules ensure every finding points at its exact `line:col-line:col` span and never collapses duplicate matches on the same line.',
        },
      ],
    },
    {
      id: 'ignore-policies',
      heading: 'Project-wide inline ignore policies',
      blocks: [
        {
          kind: 'p',
          text: 'Teams can now set a repository-wide floor for `semguard-ignore` comments in `semguard.toml`, alongside per-rule overrides and rule-author `# semguard: ignore = never` headers:',
        },
        {
          kind: 'code',
          lang: 'toml',
          caption: 'semguard.toml — require written reasons everywhere and forbid ignoring security rules',
          code: `[rules]
packs = ["typescript", "structure"]
inline_ignore = "reason"

[rules.ignore]
"typescript/no-eval" = "never"
"typescript/no-explicit-any" = "allow"`,
        },
        {
          kind: 'p',
          text: 'Supported policies are `allow` (default), `reason` (requires a justification after the rule name), and `never` (or `forbid`, rejecting inline suppressions with a diagnostic note explaining why the comment was not applied).',
        },
      ],
    },
    {
      id: 'rust-and-discovery',
      heading: 'Richer Rust facts, dotfiles, shebang scripts, and nested init',
      blocks: [
        {
          kind: 'bullets',
          items: [
            '**Rust struct/enum field facts**: added `rust:field_attribute` and `rust:field_visibility`, plus previously omitted `syn` AST facts.',
            '**Hidden files, shebang scripts, and `build.rs`**: `[files] include` globs now discover hidden directories and dotfiles (while never descending into `.git`), extensionless scripts with `#!` shebangs are routed to Bash, Zsh, Python, Ruby, Perl, or Lua, and Cargo `build.rs` build scripts are included as targets.',
            '**Nested manifest detection in `semguard init`**: `semguard init` searches up to 3 levels deep when the repo root has no manifest, warns clearly when no languages are detected, and `semguard check` warns when 0 files were matched.',
            '**Spock 0.15 grammar**: upgraded the built-in Spock frontend to `spock_syntax` 0.15.',
          ],
        },
      ],
    },
    {
      id: 'agent-hooks',
      heading: 'Claude Code subagent hooks and duplicate-baseline fixes',
      blocks: [
        {
          kind: 'p',
          text: 'Claude Code hooks now register `SubagentStart` and `SubagentStop` handlers scoped per `<session_id>:agent:<agent_id>`, so isolated worktree subagents report their own violations without clobbering the parent session’s baseline. Background task notifications (`<task-notification>`) preserve the main session’s turn baseline while tasks are still running, and turn comparisons keep duplicate baselined findings intact instead of hiding a newly introduced second violation on the same rule.',
        },
      ],
    },
    {
      id: 'npm-packages',
      heading: 'Native per-platform npm packages',
      blocks: [
        {
          kind: 'p',
          text: 'The `semguard` npm package now ships platform binaries as scoped `optionalDependencies` (`@leostera/semguard-darwin-arm64`, `darwin-x64`, `linux-x64`, `linux-arm64`, `win32-x64`), matching how modern native JS CLIs distribute binaries. Installs no longer depend on network postinstall scripts, work cleanly with `npx` and offline caches, and still honor `SEMGUARD_BIN` overrides.',
        },
        {
          kind: 'links',
          items: [
            { label: 'Try semguard in your browser →', href: '/try' },
            { label: 'Installation and agent setup →', href: '/install.md' },
          ],
        },
      ],
    },
  ],
};
