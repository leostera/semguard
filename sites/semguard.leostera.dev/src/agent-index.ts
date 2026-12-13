import { fieldRules, playgroundLanguages } from './field-rules.ts';

import rubrics from './rubrics.json';

const site = 'https://semguard.leostera.dev';

export function agentIndex(): string {
  return `# semguard

> Fast, deterministic semantic guardrails for agents.

semguard checks edits against rules about a project's code, architecture and domain.
Teams can enable built-in rule packs or write Datalog rules for their own conventions.
The CLI reports the rule and source location so an agent can fix the edit and check again.
The same rules can run locally and in CI.

## Get started
- [Installation and agent setup](${site}/install.md): install the CLI, initialize a repository, configure agent hooks and verify a check. The guide distinguishes the released CLI from each agent plugin. Ask before converting existing guides into rules; test an allowed example, a violation, and any reasoned exception before baselining.
- [Browser playground](${site}/try): edit an example or open a public repository, run the WebAssembly checker, then fix the code and check again. No local installation required. The complete rule catalog loads at startup, while language bundles download and compile in parallel in a background worker; extra WASM heaps are allocated only when needed. Repository language badges filter visible warnings/errors with multi-select and an All reset, without changing enabled rules or rerunning checks. JSON rules also read JSONC configurations such as Wrangler files, including comments.
- [Changelog](${site}/changelog): release notes and benchmark measurements for each semguard release.

## What's on the homepage
- [Runnable rules](${site}/#rules): examples of project-written rules and enabled pack rules. Each links to its source and an editable example.
${fieldRules.map(r => `  - [${r.title}](${site}/try?lang=${r.lang}&example=${r.id}): ${r.repo}, ${r.rule}.`).join('\n')}
- [Guardrails for anything](${site}/#rubrics): ${rubrics.length} project policies and review checks. The comparison is against typical linter defaults, not custom plugins. Design and readability checks flag code for review.
${rubrics.map(r => `  - [${r.label}](${site}/try?lang=${r.lang}&example=${r.id}): ${r.desc}`).join('\n')}
- [Language coverage](${site}/#languages): ${playgroundLanguages.map(l => l.name).join(', ')}.
- [Project measurements](${site}/#size): codebases ordered by descending repository LOC, with files checked, enabled rules and cold, unchanged and one-file-edit timings on an Apple M1 Ultra. Project configurations and fresh-install experiments have different provenance. The Linux row is a single cold, warm and one-file-edit trial on the full repository using Datafox 0.9.0.
- [Agents love SemGuard!](${site}/#voices): six attributed accounts of checks in practice. These are testimonials, not benchmark measurements.
- [Ready to keep your agents in check?](${site}/#ready): copy the onboarding prompt to start from the installation guide.

## Evidence and references
- [Configured project trials](${site}/measurements/agent-turns.json)
- [Fresh-install trials](${site}/measurements/open-source.json)
- [Source line counts and counting method](${site}/measurements/source-lines.json)
- [Full Linux repository: cold, warm and one-file-edit results](${site}/measurements/linux-root.json)
- [Source and documentation](https://github.com/leostera/semguard)
- [Paper](https://github.com/leostera/semguard/blob/main/paper/semguard.pdf)
- [Rust crate](https://crates.io/crates/semguard) and [npm CLI](https://www.npmjs.com/package/semguard)

Made with <3 by @leostera at @cloudflare.
`;
}
