import type { ReleasePost } from '../types.ts';

export const V0_11: ReleasePost = {
  slug: 'v0.11',
  version: '0.11.0',
  tag: 'v0.11',
  prevTag: 'v0.10',
  date: '2026-12-16',
  dateLabel: 'Dec. 16, 2026',
  title: 'Verified OIDC releases across crates.io, npm, and GitHub',
  summary:
    'SemGuard 0.11.0 adopts automated OIDC trusted publishing with independent post-release verification, bringing crates.io, npm (including platform binary packages and agent plugins), and GitHub Releases back into lockstep.',
  ogImage: 'https://semguard.leostera.dev/og/v0.11.png',
  intro: [
    'Installing SemGuard from **npm**, **crates.io**, or **GitHub Releases** should always land on the exact same verified build. Until now, `v0.9` and `v0.10` shipped GitHub archives while npm and crates.io stayed on `0.8.0` because registry credentials were not wired into CI. This release moves SemGuard to automated, tokenless OIDC trusted publishing and independent post-release verification.',
    'Every `vX.Y` tag now builds all five native platform targets, stages and tests all eight npm packages (`@leostera/semguard-*`, `semguard`, `opencode-semguard`, and `pi-semguard`) alongside all fourteen workspace crates, publishes them in lockstep with provenance, and triggers an isolated macOS ARM64 verifier that checks public registry bytes end to end.',
    'If you already have SemGuard installed, you can upgrade to 0.11.0 with:',
  ],
  installCmd: 'curl -fsSL https://semguard.leostera.dev/install.sh | sh',
  sections: [
    {
      id: 'oidc-release-pipeline',
      heading: 'Automated OIDC publishing with zero long-lived tokens',
      blocks: [
        {
          kind: 'p',
          text: 'The release workflow now follows a four-stage pipeline (`source` → `build` → `stage` → `apply`) locked to a tag-only `release` GitHub environment (`v*`), with zero long-lived registry tokens stored in repository secrets:',
        },
        {
          kind: 'bullets',
          items: [
            '**Native five-target matrix**: `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, and `x86_64-pc-windows-msvc` all build on matching native runners and pass version and `semguard check` smoke tests before staging.',
            '**Manifest-pinned staging**: all 14 `.crate` archives, 8 `.tgz` npm packages, 5 platform release archives, `.sha256` sidecars, and `SHA256SUMS.txt` are cross-checked byte-for-byte into an immutable manifest before any OIDC credential is minted.',
            '**Trusted publishing on crates.io and npm**: Cargo publishes in dependency order using short-lived OIDC tokens from `rust-lang/crates-io-auth-action`, and npm publishes all 8 packages with `--provenance` via direct GitHub OIDC (`npm@11.21.0`).',
            '**Complete-draft GitHub Releases**: release assets are uploaded to a draft first, verified against server-side SHA-256 digests, and only then flipped out of draft.',
          ],
        },
      ],
    },
    {
      id: 'independent-verification',
      heading: 'Independent post-release verification',
      blocks: [
        {
          kind: 'p',
          text: 'Once the release workflow finishes, a separate read-only workflow (`verify-release.yml`) runs on a native macOS ARM64 runner with zero publishing credentials. It authenticates the producer run and its original `npm-tested-tarballs` artifact digest, then verifies every public artifact independently:',
        },
        {
          kind: 'bullets',
          items: [
            '**npm registry**: confirms all 8 packages are live at `0.11.0` and `latest`, with public tarball bytes matching CI.',
            '**GitHub Releases**: confirms all 5 archives, `.sha256` sidecars, and `SHA256SUMS.txt` match their published digests and executable headers (Mach-O, ELF, PE).',
            '**Cross-channel binary parity**: confirms every `@leostera/semguard-*` npm package ships the exact same binary bytes as its GitHub Release archive, then executes the macOS ARM64 binary against a live check.',
            '**crates.io**: confirms all 14 workspace crates are published, non-yanked, and carry `.cargo_vcs_info.json` pointing cleanly at the tagged commit.',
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
          text: 'If you install SemGuard via `npm install -g semguard` or `cargo install semguard`, upgrading from `0.8.0` to `0.11.0` brings every improvement from `v0.9` and `v0.10` in one step:',
        },
        {
          kind: 'bullets',
          items: [
            '**SARIF 2.1.0 output (`--format sarif`)**: native GitHub Code Scanning support with full rule metadata, exact line/column snippets, and stable line-independent `partialFingerprints`.',
            '**Mega-scale memory and speed**: up to **6.8× lower RSS** and **12.6× faster** cold checks across Linux v6.14, VS Code, CPython, and rust-analyzer with exact finding parity.',
            '**Per-platform npm binaries**: `semguard` now resolves `@leostera/semguard-<os>-<cpu>` via `optionalDependencies`, downloading only the native binary for your machine.',
            '**Vue SFCs, inline ignore policies, and Spock 0.17**: `.vue` `<script>` extraction, project-wide `rules.inline_ignore` and per-rule overrides, exact TypeScript spans, and updated Spock 0.17 parsing.',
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
