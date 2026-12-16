import type { ReleasePost } from '../types.ts';

export const V0_11: ReleasePost = {
  slug: 'v0.11',
  version: '0.11.0',
  tag: 'v0.11',
  prevTag: 'v0.10',
  date: '2026-12-16',
  dateLabel: 'Dec. 16, 2026',
  title: 'Astro components, TypeScript method targets, and verified OIDC releases',
  summary:
    'SemGuard 0.11.0 adds source-mapped Astro (.astro) component analysis, receiver-typed TypeScript method resolution (ts:method_target via scip-typescript), and automated OIDC trusted publishing with independent verification across crates.io, npm, and GitHub Releases.',
  ogImage: 'https://semguard.leostera.dev/og/v0.11.png',
  intro: [
    'SemGuard 0.11.0 ships two major TypeScript additions — first-class **Astro (`.astro`) component support** and receiver-typed **`ts:method_target` resolution via `scip-typescript`** — alongside automated, tokenless **OIDC trusted publishing** and independent post-release verification across **crates.io**, **npm**, and **GitHub Releases**.',
    'Rules targeting TypeScript codebases can now inspect `.astro` frontmatter and client/inline `<script>` blocks with exact source spans, tell apart `headers.get(...)` from `map.get(...)` using the TypeScript type checker on demand, and upgrade cleanly from any package manager knowing every channel ships the exact same verified build.',
    'If you already have SemGuard installed, you can upgrade to 0.11.0 with:',
  ],
  installCmd: 'curl -fsSL https://semguard.leostera.dev/install.sh | sh',
  sections: [
    {
      id: 'ts-method-target',
      heading: 'What a TypeScript method call calls: ts:method_target',
      blocks: [
        {
          kind: 'p',
          text: 'Syntactic extraction tells you a function called `.get()` or `.execute()`, but not whether the receiver is a `Headers`, a `Map`, or your own `Store`. SemGuard now mirrors Rust’s `rust:method_target` with **`ts:method_target(From, Target, File, Line)`**, backed by `scip-typescript` only when a rule or query names it:',
        },
        {
          kind: 'code',
          lang: 'datalog',
          code: `% Only the store module may call Store.execute().
ts:method_target(From, "src/store.ts#Store.execute", File, Line),
!within(From, "src/store.ts")

% Require explicit parsing helpers instead of calling Response.text() directly.
ts:method_target(From, "Body#text", File, Line),
!within(From, "src/http")`,
        },
        {
          kind: 'bullets',
          items: [
            '**Zero cost when unused**: `scip-typescript` never runs unless a rule or query reads `ts:method_target`.',
            '**Consistent target names**: in-project definitions match their SemGuard symbol ID (`src/store.ts#Store.execute`); standard library and ambient definitions use `Type#member` (`Body#text`, `Headers#get`, `Map#get`); external npm packages use `<pkg>/Type#member` (`hono/Context#json`).',
            '**Exact UTF-16 call-site matching & caching**: call sites record 0-based UTF-16 code-unit columns matching SCIP ranges, cached per tree and invalidated by source edits, `tsconfig*.json` graphs (`extends`/`references`), lockfiles, and indexer version — with `SEMGUARD_SCIP_TYPESCRIPT` forwarded through `semguard server`.',
          ],
        },
      ],
    },
    {
      id: 'astro-components',
      heading: 'Astro (.astro) component support with exact source spans',
      blocks: [
        {
          kind: 'p',
          text: 'SemGuard’s TypeScript frontend now discovers `.astro` files, resolves imports to and from `.astro` components, and extracts both server frontmatter and markup `<script>` blocks into the standard `ts:*` fact set with original file line numbers and byte spans:',
        },
        {
          kind: 'bullets',
          items: [
            '**Frontmatter & client/inline scripts**: parses fenced `---` frontmatter as TypeScript, processed `<script>` tags as TypeScript modules (`"client"`), and `<script is:inline>` / `<script define:vars={...}>` blocks as `"inline"` — skipping HTML comments, `<style>` blocks, and non-JS MIME `<script>` tags like `application/ld+json`.',
            '**Isolated script scopes**: frontmatter declarations remain file-scoped while each client/inline `<script>` block is scoped independently (`<file>#script:N`) so server imports and bindings never bleed into client scripts.',
            '**`astro:script(File, Kind, StartLine, EndLine)`**: a dedicated relation for rules that need to distinguish `"frontmatter"`, `"client"`, and `"inline"` script regions (such as banning inline scripts or restricting server-only APIs).',
          ],
        },
      ],
    },
    {
      id: 'oidc-release-pipeline',
      heading: 'Automated OIDC publishing and independent verification',
      blocks: [
        {
          kind: 'p',
          text: 'Until now, `v0.9` and `v0.10` shipped GitHub archives while npm and crates.io stayed on `0.8.0`. SemGuard now publishes all three channels automatically from a tag-only `release` environment (`v*`) with zero long-lived tokens, followed by a read-only macOS ARM64 verification workflow (`verify-release.yml`):',
        },
        {
          kind: 'bullets',
          items: [
            '**Native five-target matrix**: `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, and `x86_64-pc-windows-msvc` build natively and pass smoke checks before staging.',
            '**Trusted publishing everywhere**: all 14 workspace crates publish to crates.io via `rust-lang/crates-io-auth-action`, all 8 npm packages (`@leostera/semguard-*`, `semguard`, `opencode-semguard`, `pi-semguard`) publish with `--provenance` via npm OIDC, and GitHub Releases publish from a verified complete draft.',
            '**Cross-channel byte parity**: `verify-release.yml` independently downloads every public archive, npm tarball, and `.crate`, checking SHA-256 digests, executable headers, VCS metadata, and live execution.',
          ],
        },
      ],
    },
    {
      id: 'registry-catch-up',
      heading: 'What npm and crates.io users gain from 0.8.0 to 0.11.0',
      blocks: [
        {
          kind: 'p',
          text: 'Upgrading from `0.8.0` to `0.11.0` via `npm install -g semguard` or `cargo install semguard` brings every improvement from `v0.9`, `v0.10`, and `v0.11` in one step:',
        },
        {
          kind: 'bullets',
          items: [
            '**SARIF 2.1.0 output (`--format sarif`)**: native GitHub Code Scanning support with full rule metadata, exact snippets, and line-independent `partialFingerprints`.',
            '**Mega-scale memory and speed**: up to **6.8× lower RSS** and **12.6× faster** cold checks across Linux v6.14, VS Code, CPython, and rust-analyzer.',
            '**Per-platform npm binaries**: `semguard` resolves `@leostera/semguard-<os>-<cpu>` via `optionalDependencies`, downloading only the native binary for your machine.',
            '**Vue SFCs, Astro components, `ts:method_target`, inline ignore policies, and Spock 0.17**: full TypeScript ecosystem coverage with exact spans.',
          ],
        },
      ],
    },
    {
      id: 'upgrading',
      heading: 'Upgrading to 0.11.0',
      blocks: [
        {
          kind: 'p',
          text: 'Install or upgrade with the shell installer, Cargo, or npm:',
        },
        {
          kind: 'code',
          lang: 'terminal',
          code: `# Shell installer
$ curl -fsSL https://semguard.leostera.dev/install.sh | sh

# Cargo
$ cargo install --locked semguard --version 0.11.0

# npm
$ npm install -g semguard@0.11.0`,
        },
        {
          kind: 'links',
          items: [
            { label: 'Try SemGuard in the browser playground', href: '/try' },
            { label: 'Read the install & agent setup guide', href: '/install.md' },
            { label: 'Browse v0.11 on GitHub', href: 'https://github.com/leostera/semguard/releases/tag/v0.11' },
          ],
        },
      ],
    },
  ],
};
