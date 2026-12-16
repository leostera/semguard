import type { ReleasePost } from '../types.ts';

export const V0_8: ReleasePost = {
  slug: 'v0.8',
  version: '0.8.0',
  tag: 'v0.8',
  prevTag: 'v0.7',
  date: '2026-12-07',
  dateLabel: 'Dec. 7, 2026',
  title: 'Datafox 0.9, JSONC configuration rules, and 15 runnable guardrail rubrics',
  summary:
    'SemGuard 0.8.0 upgrades the embedded Datalog engine to Datafox 0.9, carries full Linux reports over the background daemon, adds JSONC support for config policies like Wrangler files, and ships 15 verified playground rubrics plus /llms.txt.',
  ogImage: 'https://semguard.leostera.dev/og/v0.8.png',
  intro: [
    'SemGuard 0.8.0 upgrades the embedded Datalog engine from Datafox 0.5 to **Datafox 0.9**, brings full-repository daemon reporting up to Linux-kernel scale, and teaches the JSON frontend to parse **JSONC** (JSON with comments and trailing commas) so rules can audit real-world configuration files like `wrangler.jsonc`.',
    'The website and browser playground also gain 15 runnable guardrail rubrics, refreshed WebAssembly bundles, and a plain-text `/llms.txt` index for coding agents.',
  ],
  installCmd: 'curl -fsSL https://semguard.leostera.dev/install.sh | sh',
  sections: [
    {
      id: 'datafox-and-daemon',
      heading: 'Datafox 0.9 and full-scale daemon reports',
      blocks: [
        {
          kind: 'p',
          text: 'Upgrading to Datafox 0.9 accelerates Datalog evaluation across every language pack and expands the background server protocol so large reports — including checks over the entire Linux kernel tree — stream cleanly across the local daemon socket without hitting frame limits.',
        },
      ],
    },
    {
      id: 'jsonc',
      heading: 'JSONC configuration policies',
      blocks: [
        {
          kind: 'p',
          text: 'The JSON frontend now reads `.jsonc` files (preserving comments and line numbers), enabling project rules that check deployment and runtime configuration alongside application code — such as verifying Wrangler preview settings directly from syntax facts.',
        },
        {
          kind: 'links',
          items: [{ label: 'Try a JSONC rule in the playground →', href: '/try?lang=json' }],
        },
      ],
    },
    {
      id: 'rubrics-and-llms',
      heading: '15 verified guardrail rubrics and /llms.txt',
      blocks: [
        {
          kind: 'p',
          text: 'Published 15 end-to-end guardrail examples on the homepage — each backed by an interactive WebAssembly playground link and automated test verifying both the violation and the clean fix — along with `/llms.txt` and refreshed playground WASM bundles.',
        },
        {
          kind: 'links',
          items: [
            { label: 'Explore the rubrics →', href: '/#rubrics' },
            { label: 'Read /llms.txt →', href: '/llms.txt' },
          ],
        },
      ],
    },
  ],
};
