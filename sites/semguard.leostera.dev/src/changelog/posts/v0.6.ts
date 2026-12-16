import type { ReleasePost } from '../types.ts';

export const V0_6: ReleasePost = {
  slug: 'v0.6',
  version: '0.6.0',
  tag: 'v0.6',
  prevTag: 'v0.5',
  date: '2026-12-05',
  dateLabel: 'Dec. 5, 2026',
  title: 'Exact source spans, streaming errors, and verified agent turns',
  summary:
    'SemGuard 0.6.0 points diagnostics directly at matched source spans, honors .gitignore across nested subroots, publishes /install.md, and hardens Claude Code, Codex, OpenCode, and pi plugins so turns always settle cleanly.',
  ogImage: 'https://semguard.leostera.dev/og/v0.6.png',
  intro: [
    'SemGuard 0.6.0 upgrades diagnostics from bare line numbers to exact source spans with underlined snippets, fixes `.gitignore` handling across nested directories and Rust targets, and introduces the two-Mac live-agent turn gate verifying that Claude Code, Codex, OpenCode, and pi all finish turns cleanly under cold, warm, busy, and cancelled checks.',
  ],
  installCmd: 'curl -fsSL https://semguard.leostera.dev/install.sh | sh',
  sections: [
    {
      id: 'spans',
      heading: 'Diagnostics pointing at matched source spans',
      blocks: [
        {
          kind: 'p',
          text: 'Human reports now render compiler-style source snippets with exact `line:col-line:col` underlines pointing at the matched expression or declaration, while streaming blocking errors to stderr before the full check finishes.',
        },
      ],
    },
    {
      id: 'agent-turns',
      heading: 'Reliable agent turns across Claude Code, Codex, OpenCode, and pi',
      blocks: [
        {
          kind: 'bullets',
          items: [
            '**One correction per user prompt**: plugins compare turn-start and turn-end baselines and request at most one correction per prompt — unchanged findings, warnings alone, timeouts, and checker failures never trap an agent in a loop.',
            '**Hardened deadlines and cancellation**: OpenCode and pi hooks release at their deadline, discard late checker reports, and reap pipe holders cleanly on cancellation.',
            '**Agent onboarding guide at `/install.md`**: published a machine-readable onboarding guide covering CLI install, plugin setup, and opt-in migration of `AGENTS.md` / `SKILL.md` conventions into Datalog rules.',
            '**Accurate `.gitignore` and subroot scanning**: nested subroots and Rust workspace targets now respect parent `.gitignore` rules without leaking loose scans into the daemon.',
          ],
        },
      ],
    },
  ],
};
