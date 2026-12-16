import type { ReleasePost } from '../types.ts';

export const V0_10: ReleasePost = {
  slug: 'v0.10',
  version: '0.10.0',
  tag: 'v0.10',
  prevTag: 'v0.9',
  date: '2026-12-13',
  dateLabel: 'Dec. 13, 2026',
  title: 'SARIF 2.1.0 output for GitHub Code Scanning and CI, plus Spock 0.17',
  summary:
    'SemGuard 0.10.0 adds native SARIF 2.1.0 output (--format sarif), first-class SARIF generation in the leostera/semguard GitHub Action for GitHub Code Scanning, and upgrades the Spock frontend to spock_syntax 0.17.0.',
  ogImage: 'https://semguard.leostera.dev/og/v0.10.png',
  intro: [
    'SemGuard 0.10.0 adds **`--format sarif`** — spec-compliant **SARIF 2.1.0** output ready for GitHub Code Scanning, GitLab SAST, and IDE SARIF viewers — alongside built-in `sarif:` support in the `leostera/semguard` GitHub Action and an upgrade of the Spock frontend to **Spock 0.17**.',
    'Every new finding now carries rule metadata (`tool.driver.rules`), exact line/column regions and snippets, and deterministic line-independent `partialFingerprints` so alerts stay deduplicated across commits even as lines shift.',
    'Upgrade to 0.10.0 with:',
  ],
  installCmd: 'npm install -g semguard',
  sections: [
    {
      id: 'sarif-output',
      heading: 'SARIF 2.1.0 output (`--format sarif`)',
      blocks: [
        {
          kind: 'p',
          text: '`semguard check --format sarif` writes a complete SARIF 2.1.0 JSON log to stdout while preserving standard exit codes (`1` on any new `deny` violation, `0` otherwise):',
        },
        {
          kind: 'code',
          lang: 'terminal',
          caption: 'Generate a SARIF 2.1.0 report in any CI or local shell',
          code: '$ semguard check --format sarif > semguard.sarif',
        },
        {
          kind: 'bullets',
          items: [
            '**Full rule catalog**: every active rule is emitted into `runs[0].tool.driver.rules` with `id`, `shortDescription`, `fullDescription`, `help`, and `defaultConfiguration.level`.',
            '**Exact regions & snippets**: violations with a `SourceSpan` emit 1-based `startLine`, `startColumn`, `endLine`, `endColumn`, and `snippet.text`; line-only findings emit `startLine`, and paths are normalized to relative POSIX URIs.',
            '**Stable `partialFingerprints`**: each result includes a deterministic `semguard/v1` BLAKE3 fingerprint keyed on rule, file, and snippet/symbol bindings (independent of line number), so GitHub Code Scanning tracks alerts cleanly across refactors.',
            '**Respects baselines & inline ignores**: only active (`new`) violations are emitted into `results`, matching `--format human` and `--format github` so existing baselines never flood your Security tab.',
          ],
        },
      ],
    },
    {
      id: 'github-actions',
      heading: 'Installing SemGuard in GitHub Actions',
      blocks: [
        {
          kind: 'p',
          text: 'The fastest way to run SemGuard on pull requests and pushes is the official composite action **`leostera/semguard@v0.10`**. It downloads the release binary, restores and saves `SEMGUARD_HOME` via `actions/cache` so incremental runs only re-analyze changed files, and posts inline annotations directly on your PR diff:',
        },
        {
          kind: 'code',
          lang: 'yaml',
          caption: '.github/workflows/semguard.yml — pull-request annotations with automatic caching',
          code: `name: semguard
on:
  push:
    branches: [main]
  pull_request:

jobs:
  semguard:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v5
      - uses: leostera/semguard@v0.10`,
        },
        {
          kind: 'p',
          text: 'To also publish findings to GitHub **Security → Code scanning**, grant `security-events: write`, pass `sarif: semguard.sarif` to `leostera/semguard@v0.10`, and upload the generated file with `github/codeql-action/upload-sarif@v3` (`if: always()` ensures alerts are still uploaded when a `deny` rule fails the check):',
        },
        {
          kind: 'code',
          lang: 'yaml',
          caption: '.github/workflows/semguard.yml — PR annotations + GitHub Code Scanning via SARIF',
          code: `name: semguard
on:
  push:
    branches: [main]
  pull_request:

jobs:
  semguard:
    runs-on: ubuntu-latest
    permissions:
      contents: read
      security-events: write
    steps:
      - uses: actions/checkout@v5
      - uses: leostera/semguard@v0.10
        with:
          sarif: semguard.sarif
      - if: always()
        uses: github/codeql-action/upload-sarif@v3
        with:
          sarif_file: semguard.sarif`,
        },
        {
          kind: 'callout',
          title: 'Running in a subdirectory or installing dependencies first',
          text: 'SemGuard analyzes your project as checked out, so run `npm ci` / `bun install` / `cargo fetch` before the SemGuard step if your rules resolve third-party types. Pass `working-directory: packages/app` or `args: --root crates/app` to scope a monorepo job, or set `check: false` to install `semguard` onto `PATH` and run custom `semguard check` / `semguard query` steps yourself.',
        },
      ],
    },
    {
      id: 'spock-0-17',
      heading: 'Spock 0.17 frontend upgrade',
      blocks: [
        {
          kind: 'p',
          text: 'Both the native CLI and the browser playground (`core.wasm.gz`) now parse `.spock` specifications with **`spock_syntax 0.17.0`** (`Spock::VERSION` bumped to `3` so cached facts refresh automatically).',
        },
        {
          kind: 'bullets',
          items: [
            '**Traits and trait impls**: `trait` declarations emit `trait_item` AST nodes and interface/method summary declarations; `impl Trait for Type` records trait type references and `trait` parent edges.',
            '**Model type bindings**: `model { type Net<Int> = Bag; }` emits `model_type` nodes and records type references for both the trait and target type.',
            '**Spock 0.17 syntax**: supports `::` module paths, selective `use base::net::{Rpc, GoodRpc as G};` import lists, `match` arm guards, `?` (`try_expr`), turbofish `generic_path`, and `float`, `char`, and `string` literals.',
          ],
        },
      ],
    },
  ],
};
