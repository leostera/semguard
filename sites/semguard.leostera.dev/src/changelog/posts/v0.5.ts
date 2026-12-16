import type { ReleasePost } from '../types.ts';

export const V0_5: ReleasePost = {
  slug: 'v0.5',
  version: '0.5.0',
  tag: 'v0.5',
  prevTag: 'v0.4.0',
  date: '2026-12-04',
  dateLabel: 'Dec. 4, 2026',
  title: 'Streaming diagnostics and project-scoped plugin checks',
  summary:
    'SemGuard 0.5.0 streams human diagnostics as files finish checking, restricts agent plugins to opted-in repositories, and adopts major.minor release tags.',
  ogImage: 'https://semguard.leostera.dev/og/v0.5.png',
  intro: [
    'SemGuard 0.5.0 begins streaming human-readable diagnostics as soon as the first file produces a finding rather than waiting for the whole project report, scopes agent plugins strictly to projects that have opted in via `semguard.toml` or `.semguard/rules/`, and switches GitHub release tags to concise `vX.Y` major.minor tags.',
  ],
  installCmd: 'curl -fsSL https://semguard.leostera.dev/install.sh | sh',
  sections: [
    {
      id: 'streaming-and-opt-in',
      heading: 'Immediate error streaming and explicit project opt-in',
      blocks: [
        {
          kind: 'bullets',
          items: [
            '**Streaming diagnostics**: errors are written as soon as each file finishes evaluating, cutting time-to-first-diagnostic on large repositories.',
            '**Project-scoped plugin activation**: agent hooks stay silent in repositories without `semguard.toml` or `.semguard/rules/`, so installing a global plugin never slows down unrelated worktrees.',
            '**Major.minor release tags**: GitHub releases and the GitHub Action (`leostera/semguard@v0.5`) now use `vX.Y` tags backed by `X.Y.0` Cargo and npm versions.',
          ],
        },
      ],
    },
  ],
};
