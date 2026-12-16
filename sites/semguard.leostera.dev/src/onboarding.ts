/**
 * /install.md: what an agent reads when someone pastes the onboarding prompt. It installs
 * semguard, wires the agent's hooks/plugin first, sets up the project, writes the project's
 * first rules with the person, and keeps checking.
 */
import { LANGUAGES, RULES } from './languages.ts';

export const ORIGIN = 'https://semguard.leostera.dev';

export const onboardPrompt = `Follow ${ORIGIN}/install.md to set up semguard. Then ask whether I want to migrate this repo’s agent rules. Keep the original guides unchanged.`;

export const onboarding = `# Set up semguard guardrails for your coding agent

semguard checks the code an agent changes against the team's rules for quality,
safety, product behavior, domain logic, and conventions. When a change introduces
an error, the agent plugin can return the rule and location so the agent can fix
the edit. The same rules run locally and in CI. Choose from
${RULES.toLocaleString('en-US')} built-in rules across ${LANGUAGES.length} languages or add project rules.

Install and check the project first. Using existing guides as a source of
guardrails is optional; ask before migrating anything.

## Install

Check \`semguard --version\` against the [latest CLI release](https://github.com/leostera/semguard/releases/latest). If you need to install or upgrade, choose **one** method:

\`\`\`sh
npm install -g semguard
# or: cargo install semguard
# or, on macOS and Linux: curl -fsSL https://semguard.leostera.dev/install.sh | sh
\`\`\`

Windows x64 users can use npm or the Windows ZIP from the release. Verify
\`semguard --version\` before continuing.

## Install the agent plugin and hooks (priority)

For agent feedback, install the plugin for the agent the maintainer uses, not every
CLI on the machine. For CLI or CI use only, skip to **Set up**. Automatic checks
require a \`semguard.toml\` or \`.semguard/rules/\` in the project; an explicit
\`semguard check\` also works without them.

Install the CLI and agent plugin separately; their published versions need not match.
Check the [pi package](https://www.npmjs.com/package/pi-semguard) or [OpenCode package](https://www.npmjs.com/package/opencode-semguard) for the plugin you use.
A new error can request one correction per user prompt; unchanged
findings and warnings alone do not restart the turn. If the checker fails or times
out, let the agent finish. Use \`semguard check\` when you need the full report.

### Pi (\`PI_*\` env vars or \`pi\` on PATH)

\`\`\`sh
pi install npm:pi-semguard
# or project-local: pi install npm:pi-semguard -l
\`\`\`

Verify with \`pi list\`, and tell the user to run \`/reload\` (or restart pi) to activate the
extension.

### Claude Code (\`CLAUDECODE\` env var, \`.claude/\`, or \`claude\` CLI)

Preferred — install the official plugin (adds both turn hooks and the \`semguard mcp\` server):

\`\`\`sh
claude plugin marketplace add leostera/semguard
claude plugin install semguard@semguard
\`\`\`

If running inside Claude Code without plugin CLI access, ask the user to run:

\`\`\`
/plugin marketplace add leostera/semguard
/plugin install semguard@semguard
\`\`\`

Use one integration, not both the plugin and manual Stop hooks. If plugins are unavailable,
use \`semguard check\` explicitly rather than wiring a second hook into the agent.

### Codex (\`CODEX_*\` env vars or \`codex\` CLI)

\`\`\`sh
codex plugin marketplace add leostera/semguard
codex plugin add semguard@semguard
\`\`\`

Verify with \`codex plugin list\`, and remind the user to approve/trust the plugin's hooks when
Codex prompts.

### OpenCode with plugin support (\`opencode.json\` / \`opencode.jsonc\`)

Add \`"opencode-semguard"\` to the \`"plugins"\` array in \`opencode.json\` (at the project root or
\`~/.config/opencode/opencode.json\`), creating the file if it doesn't exist:

\`\`\`json
{
  "plugins": ["opencode-semguard"]
}
\`\`\`

If a plugin is unavailable, use the CLI. Do not add a second mandatory check to the team's agent instructions.

## Set up

In the project's root (the directory with its \`Cargo.toml\`, \`package.json\`, \`pyproject.toml\`,
\`go.mod\`, \`pom.xml\`, \`Package.swift\`, \`.sln\`/\`.csproj\`, etc.):

\`\`\`sh
semguard init      # writes semguard.toml with packs for the project's languages and structure
semguard check
\`\`\`

Git hooks are separate from agent plugins. Interactive init offers pre-commit and pre-push with neither
selected by default. Leave it that way unless the maintainer requests one. Use
\`semguard init --git-hooks none\` in scripts only if \`semguard init --help\` lists that flag.

## Ask before migrating agent rules

Once setup works, ask the maintainer and **wait for their answer**:

> Do you want me to migrate all the agent rules in this repo to semguard, start with
> one guide you choose, or stop after installation? I'll keep your original guides
> unchanged and show what each rule catches.

**No answer or “not now” means stop after installation.** Do not inventory guides
or write migration rules without an explicit yes. If they choose one guide, stay within its
scope. Even a full migration is additive: do not delete, edit, shorten, move, or
disable any source guidance, including Markdown, skills, or Cursor rules.

### If they opt in

1. **Inventory the agreed scope.** For a full migration, look for root and nested
   \`AGENTS.md\` and \`CLAUDE.md\`, \`.agents/*.md\`, skill files (\`SKILL.md\`),
   Cursor rules (\`.cursor/rules/\` and \`.cursorrules\`), and repository style guides,
   architecture docs, and specs that instruct agents. List each file's path and
   byte size. For each distinct claim, record its heading, scope and exceptions.
   Don't read personal or global agent profiles.
2. **Choose the right check.** If a type, test, linter, or existing semguard rule
   already enforces it, point to that check instead of duplicating it. Run
   \`semguard rules\` and inspect the project's rules. For a condition visible in
   semguard's facts, reuse a matching rule or write a small one in
   \`.semguard/rules/\`. Cite the original path and heading in its comment. Leave
   judgment calls and workflow instructions in prose. If a claim needs a runtime
   test, a missing fact, or clarification, say so rather than guessing.
3. **Prove the rule.** Use a violating example and an allowed example in a
   temporary fixture. Show the rule ID and location for the violation, and show
   that the allowed case produces no such finding. Then run \`semguard check\`
   in the real project. Review findings with the maintainer before baselining;
   never overwrite an existing baseline as part of migration.
   If an exception must be justified, add \`% semguard-ignore: reason\` to the rule.
   In the code, use \`// semguard: -<rule> -- <reason>\` for a line or
   \`// semguard-file: -<rule> -- <reason>\` for a file. Test the exception too.
4. **Report coverage in your reply.** For each source claim, list its rule or
   existing check and the test result, or explain why it still needs human review.
   Don't count an untested rule as covered.

For example, \`AGENTS.md\` under **Configuration** says only \`config\` may call
\`std::env::var\`. In a Rust crate named \`shop\`, this is
\`.semguard/rules/env-chokepoint.dl\`:

\`\`\`prolog
% Only config calls std::env::var.
%
% AGENTS.md, Configuration: use the accessor in config instead.
ref(From, "std::env::var", _, File, Line), !within(From, "shop::config")
\`\`\`

A call in \`src/checkout.rs\` is reported; the same call in \`src/config.rs\` is allowed.
[Try the example](https://semguard.leostera.dev/try?lang=rust&example=style-guide).

### Optional: measure what the prose contributes

If the maintainer also asks for a blinded comparison (after @poteto's ablation prompt),
pick one or two representative tasks and agree
on the rubric and decision threshold **before** running them. Keep the code,
checks, model, and tasks fixed. Vary only the optional project text supplied to
fresh isolated sessions: all guides, domain guidance only, or a minimal root
guide. Run three times per condition. Record which guides were actually supplied
or opened; grade anonymized diffs and artifacts with the same tests and a blind
reviewer. Report the scores, which guides were never opened, and recurring failures
a rule or test could catch. Leave the original files unchanged regardless of the score.

## Rule reference

A rule file can define relations of its own before its query (\`name(X) :- body.\`), recursive
or counting (\`count(X)\`, \`sum\`, \`min\`, \`max\`), and \`.semguard/lib/*.dl\` holds the ones every
rule shares. Builtins: \`startsWith\`, \`endsWith\`, \`contains\` and their \`!\` forms, and
comparisons (\`<\`, \`!=\`, ...).

The relations (\`semguard facts <relation>\` prints them; \`semguard query '<query>'\` tries one):

- \`symbol(S, Kind, Name)\`, \`parent(S, Parent)\`, \`within(S, Ancestor)\`, \`module_of(S, M)\`,
  \`defined_at(S, File, Line)\`
- \`ref(From, To, Kind, File, Line)\`: kinds use, call, type, value, macro, impl, method.
  Method calls are matched by name only.
- \`dep(Parent, From, To)\`, \`scc(Parent, Scc, Size)\`, \`scc_member(Scc, S)\`, \`fan_in(S, N)\`
- Language AST relations (\`<lang>:node\`, \`<lang>:parent\`, \`<lang>:text\`, \`<lang>:call\`,
  \`<lang>:comment\`, \`<lang>:lines\`, \`<lang>:params\`, etc.) — inspect with \`semguard facts\`
  or the \`semguard mcp\` server.
- \`rust:method_target(From, Target, File, Line)\`: what a Rust method call calls, by its
  receiver's type. Naming it runs rust-analyzer (\`rustup component add rust-analyzer\`).
- \`ts:method_target(From, Target, File, Line)\`: what a TypeScript method call calls, by its
  receiver's type. Naming it runs \`scip-typescript\` (\`npm i -D @sourcegraph/scip-typescript\`).
- \`astro:script(File, Kind, StartLine, EndLine)\`: script regions in \`.astro\` components
  (\`"frontmatter"\`, \`"client"\`, \`"inline"\`).

A rule that names a relation that doesn't exist, or uses one with the wrong number of
arguments, is an error \`semguard check\` explains, with the name it may mean. In
\`semguard.toml\`, \`[rules] warn = [...]\` and \`off = [...]\` set a rule's severity. Individual
lines or files can be suppressed with inline comments (\`// semguard: -<rule> -- <reason>\` or
\`// semguard-file: -<rule> -- <reason>\`).

## Adopt a rule without fixing everything first

- \`semguard baseline\` accepts every violation a check finds now (\`.semguard/baseline.json\`):
  only new ones fail a check, and the check says which accepted ones are gone.

## Keep checking

Use \`semguard check\` when the project requires it or when you need the full report. If a
rule is wrong for the change, say so instead of working around it. Do not turn a missed
automatic check into a retry loop.

Use \`semguard check --no-server\` for a foreground check. In GitHub Actions, add
the SemGuard action after checkout and dependency setup. Use \`uses: leostera/semguard@<release-tag>\`, replacing the placeholder with an immutable numbered tag from the [releases page](https://github.com/leostera/semguard/releases), or pin its full commit SHA.
`;
