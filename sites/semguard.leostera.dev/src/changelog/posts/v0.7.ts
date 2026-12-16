import type { ReleasePost } from '../types.ts';

export const V0_7: ReleasePost = {
  slug: 'v0.7',
  version: '0.7.0',
  tag: 'v0.7',
  prevTag: 'v0.6',
  date: '2026-12-05',
  dateLabel: 'Dec. 5, 2026',
  title: 'Complete file-and-rule warning groups',
  summary:
    'SemGuard 0.7.0 prints every warning grouped cleanly by file and rule after streamed errors, ensuring no warning location is hidden behind truncated summaries.',
  ogImage: 'https://semguard.leostera.dev/og/v0.7.png',
  intro: [
    'SemGuard 0.7.0 refines human diagnostic output so every warning is printed cleanly, grouped by file and rule right after streamed errors. Agents and reviewers always see every matched location without losing sight of blocking errors first.',
  ],
  installCmd: 'curl -fsSL https://semguard.leostera.dev/install.sh | sh',
  sections: [
    {
      id: 'warning-groups',
      heading: 'Every warning, grouped by file and rule',
      blocks: [
        {
          kind: 'p',
          text: 'Previously, noisy warning rules could collapse into a summary line that hid individual sites. In 0.7.0, blocking errors still stream immediately as files finish, followed by complete warning groups sharing a single file heading — keeping output compact while preserving every actionable line.',
        },
      ],
    },
  ],
};
