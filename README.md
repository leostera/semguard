# semguard

**Steer coding agents with your team’s guardrails.**

When an agent’s edit breaks a project rule, semguard can send it the
offending line, the reason, and what to do instead. You can run the same
checks yourself or in CI.

For example, an agent adds a cancellation endpoint that marks an order
cancelled even after it ships. A project rule flags the direct status write
and points the agent to `orders::cancel`, which checks that the order is
still open. [Try the fix in your browser](https://semguard.leostera.dev/try?lang=rust&example=order-cancellation).

| What you want to protect | A rule your agent can check |
| --- | --- |
| Code quality | Flag an empty `catch` block that swallows an error. |
| Safety | Only the credentials adapter may call the secret store. |
| Product guidelines | Checkout must use the shared price formatter rather than hard-code a currency symbol. |
| Domain rules | Only the orders module may call the function that writes order status. |
| Team conventions | Use the project logger, not `console.log`. |

Use a built-in rule where it fits, or write one against your project's code.
Tests still cover runtime behavior; people still decide whether the product
feels right.

## Get started

Paste this into your coding agent from the project root:

> Follow https://semguard.leostera.dev/install.md to set up semguard. Then ask whether I want to migrate this repo’s agent rules. Keep the original guides unchanged.

If your guardrails already live in `AGENTS.md`, skill files, or a style guide,
you can migrate all the repo's guides, start with one, or just install.
Migration adds checks, not edits to your instructions. The agent reuses rules
you already have, tests new ones against both a violation and an allowed case,
and tells you which instructions still need human judgment.

### Manual setup

Install the [latest release](https://github.com/leostera/semguard/releases/latest).
Pick one install method:

```sh
npm install -g semguard
# or: cargo install semguard
# or, on macOS and Linux: curl -fsSL https://semguard.leostera.dev/install.sh | sh
```

Run `semguard check` for an explicit check, even without config. To adopt
semguard in a project:

```sh
semguard init     # writes semguard.toml with packs for the languages it finds
semguard check    # reports errors and warnings; new errors exit 1
```

Run from the project root, or pass `semguard check --root .` to limit the check
to the current directory. Use `--no-server` for a foreground check. To adopt
a rule with existing violations, review them before running `semguard baseline`.
Commit the resulting baseline if the team agrees; new errors still fail CI.

**Since v0.7:** `semguard check` prints new errors as they
arrive, then lists every new warning by file and rule. The advice appears
once; every match has its own row, even when two edits are on the same line:

```text
src/cards.ts
  warning[typescript/sort-has-comparator] ×2
  Pass a comparator to .sort(); by default it compares values as strings.

    8:3-8:15  cards.sort()
    8:17-8:30  promos.sort()
```

When a TypeScript or JavaScript rule identifies the matched syntax, the CLI
and agents show the range and a short excerpt. Lines and UTF-16 columns
start at 1; the end is exclusive. A line-only finding has no columns.
`semguard check --format full` streams findings individually and includes
available project bindings. Use it on **v0.6** to see every location.
JSON keeps raw bindings and the optional `span`; GitHub emits an annotation
per new finding.

Checks also respect nested `.gitignore` rules and
exceptions during Rust workspace discovery too. Loose directories outside Git
or a configured project run in-process by default. Interactive `semguard init`
offers Git hooks (none by default). If `semguard init --help` lists `--git-hooks`,
you can run `semguard init --git-hooks pre-push`, for example. These hooks check
the working tree, including unstaged changes; pre-push checks only pushes of
the checked-out commit. They don't replace existing hooks. Use CI to check
the exact commit.

### In your agent

Plugins run only in projects with `semguard.toml` or `.semguard/rules/`.
They compare findings at the start and end of a turn. A new error can request
**one correction per user prompt**; unchanged findings, warnings alone,
timeouts, and checker failures do not request another reply. Use
`semguard check --format json` for the full report.

- **Claude Code:** `/plugin marketplace add leostera/semguard`, then
  `/plugin install semguard@semguard`.
- **Codex:** `codex plugin marketplace add leostera/semguard`, then
  `codex plugin add semguard@semguard`.
- **opencode** (2.3 or later): add `"plugins": ["opencode-semguard"]` to
  `opencode.json`.
- **pi:** `pi install npm:pi-semguard`.

For on-demand rule queries and checks, use MCP instead. The Claude plugin
already includes it; register it manually only if it isn't configured:

```sh
claude mcp add semguard -- semguard mcp
codex mcp add semguard -- semguard mcp
pi mcp add semguard -- semguard mcp
```

### In CI

One step after the checkout. Each new violation shows up on its line of
the pull request's diff, and violations in the project's baseline don't
fail it:

```yaml
- uses: actions/checkout@v5
- uses: leostera/semguard@v0.11
```

To publish findings to the GitHub **Security → Code scanning** tab as
SARIF 2.1.0, pass `sarif:` and upload the file (or run
`semguard check --format sarif > semguard.sarif` in any CI):

```yaml
permissions:
  contents: read
  security-events: write

steps:
  - uses: actions/checkout@v5
  - uses: leostera/semguard@v0.11
    with:
      sarif: semguard.sarif
  - if: always()
    uses: github/codeql-action/upload-sarif@v3
    with:
      sarif_file: semguard.sarif
```

semguard reads the project as it is, so install its dependencies in a step
before, as its build does.

## Write a project guardrail

In [this Rust example](https://semguard.leostera.dev/try?lang=rust&example=style-guide),
only the config module may read environment variables with `std::env::var`.
The crate is named `shop`. Put this query in
`.semguard/rules/env-chokepoint.dl`:

```prolog
% Only config calls std::env::var.
%
% AGENTS.md, Configuration: use the accessor in config instead.
ref(From, "std::env::var", _, File, Line), !within(From, "shop::config")
```

Both modules call the same function. The last condition excludes calls inside
`shop::config`, so `semguard check` reports `env-chokepoint` at
`src/checkout.rs:2` and leaves `src/config.rs` alone. Change checkout to
`crate::config::port()` and the finding disappears.

Use `semguard query` to try a rule before saving it. Rules can check individual
files or relationships across the program, such as which module calls another.
Keep using linters, types, and tests for things they already check well.

## Rule packs

There are **1,421 built-in rules in 54 packs across 50 languages**. Reuse a
matching rule before writing your own: `semguard rules --packs` lists the packs,
and `semguard rules` shows the project's rules and what each checks. For example:

```toml
[rules]
packs = ["rust", "structure"]
deny = ["rust/no-unwrap"]
off = ["structure/long-files"]
```

<!-- defects:start -->
## How fast, after every edit

The time from an edit to the report, with the whole project checked by each tool's rules for the defects planted below, its import-cycle rule too if it has one.

| project | LOC | semguard | its language's linters |
| --- | --: | --: | --- |
| ripgrep (Rust) | 58,485 | 56 ms | clippy 639 ms |
| zod (TypeScript) | 104,251 | 77 ms | ESLint 595 ms, oxlint 631 ms, Biome 1.45 s |
| Alamofire (Swift) | 43,746 | 28 ms | SwiftLint 106 ms |
| swift-nio (Swift) | 211,110 | 53 ms | SwiftLint 189 ms |
| httpx (Python) | 17,753 | 16 ms | Ruff 16 ms |
| django (Python) | 532,273 | 182 ms | Ruff 154 ms |
| uv (Rust) | 600,502 | 250 ms | clippy 4.39 s |

Medians of 7 runs on an Apple M1 Ultra, 2026-12-02.

## Built to complement your linters

| check | example | semguard | clippy | ESLint | oxlint | Biome | SwiftLint | Ruff |
| --- | --- | :-: | :-: | :-: | :-: | :-: | :-: | :-: |
| **What a rule can see** | |  |  |  |  |  |  |  |
| Types | what `x.save()` calls; an unawaited promise | ◐, as written; Rust's inferred, by rust-analyzer | ✓, rustc's | ✓, typescript-eslint | ✓, --type-aware | ◐, its own inference | ◐, analyze, from a build | ◐, local inference |
| Control flow | unreachable code; a path that doesn't return | —, nesting and order only | ✓, MIR | ✓, code paths | ✓ | ✓ | —, style only | ◐, RET503 |
| Imports and exports, resolved | what `import { x } from './a'` names | ✓, to files and symbols | ✓, rustc's | ✓, import-x | ✓, import plugin | ✓, module graph | ◐, analyze | ◐, a file at a time |
| Rules over many files | unused exports; a layer; a cycle | ✓, any, whole program | ◐, a crate at a time | ◐, import-x's rules | ◐, import plugin's | ◐, module graph's | ◐, analyze's | — |
| The call graph, transitively | nothing a handler calls reads the clock | ✓ | — | — | — | — | — | — |
| One rule for every language | no module cycles, in every language | ✓, all it reads | —, one | —, one | —, one | —, one | —, one | —, one |
| Only what a change introduced | no new callers of `legacy` | ◐, baseline file | — | ◐, suppressions file | — | ◐, changed files | ◐, baseline file | ◐, noqa comments |
| A rule of your own | in your repo, checked with the rest | ✓, Datalog, whole program | — | ◐, JS plugin, per file | ◐, JS plugin, per file | ◐, GritQL, per file | ◐, regex, per file | — |
| Fixes what it finds | `--fix` | — | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| **Defects planted in real projects** | |  |  |  |  |  |  |  |
| A pattern in one file | `dbg!(n)`, `console.log(n)`, `x!`, `except:` | ✓ | ✓ | ✓ | ✓ | ✓ | ◐ | ✓ |
| Commented-out code | `// buffer.resize(capacity, 0);` | ✓ | — | — | — | — | — | ✓ |
| A comment that narrates a change | `// Changed this to use the new buffer instead of the old one.` | ✓ | — | — | — | — | — | — |
| A stubbed function (Python) | `def charge(order): pass` | ✓ |  |  |  |  |  | — |
| Modules that import each other | `a` imports `b`, `b` imports `a` | ✓ | — | ✓ | ✓ | ✓ |  | — |
| A layer that depends on the one above it | `core` calls into `http` | ✓, a project rule | — | ✓, by path | ✓, by path | ✓, by path | ✓, a regex | ✓, by path |
| What a function reaches through others | a handler → `core.settings()` → `os.environ` | ✓ | — | — | — | — | — | — |

- The linters keep a layer by path: a file glob and the text of an import, or a regex. semguard's rule is about what the names resolve to.
<!-- defects:end -->
