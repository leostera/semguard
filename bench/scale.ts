// Mega-scale speed & memory-budget accountability benchmark for `semguard`.
//
// Runs `semguard check --format json` on very large real-world repositories (Linux kernel,
// VS Code, rust-analyzer, CPython) with their shipped language packs, recording wall time,
// peak RSS (`/usr/bin/time`), warm server RSS, and internal stage timings, and checking
// every point against explicit never-OOM memory ceilings and latency budgets.
//
//   node bench/scale.ts [--semguard target/release/semguard] [--target NAME]... \
//     [--scenario NAME]... [--runs N] [--label L] [--enforce]

import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  appendFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { arch, cpus, loadavg, platform, tmpdir, totalmem } from "node:os";
import { dirname, join, resolve } from "node:path";
import { parseArgs } from "node:util";

const SCHEMA_VERSION = 1;
const BENCH = dirname(new URL(import.meta.url).pathname);
const REPO = resolve(BENCH, "..");

type Scenario = "cold" | "cached" | "edit" | "server-cached" | "server-edit";
const SCENARIOS: Scenario[] = ["cold", "cached", "edit", "server-cached", "server-edit"];

interface Budgets {
  /** Hard peak resident set size ceiling (MiB) for one-shot checks (`cold`, `cached`, `edit`). */
  maxRssMiB: number;
  /** Hard resident set size ceiling (MiB) for the warm daemon (`server-*`). */
  serverRssMiB: number;
  /** Median wall-time ceilings (ms) per scenario. */
  wallMs: Partial<Record<Scenario, number>>;
}

interface ScaleTarget {
  name: string;
  description: string;
  url: string;
  /** Pinned commit SHA so every run checks the exact same source tree. */
  rev: string;
  /** Human-readable tag/ref for provenance. */
  refLabel: string;
  /** Languages declared in `semguard.toml` (empty = auto-detect). */
  languages?: string[];
  /** Shipped packs enabled in `semguard.toml`. */
  packs: string[];
  /** File appended with a benign comment during `edit` / `server-edit` runs. */
  edit: string;
  /** Comment prefix for `edit`. */
  commentPrefix: string;
  /** Accountability budgets: never OOM and stay fast. */
  budgets: Budgets;
}

const TARGETS: ScaleTarget[] = [
  {
    name: "linux",
    description: "Linux kernel v6.14 (~60k C/H files)",
    url: "https://github.com/torvalds/linux.git",
    rev: "38fec10eb60d687e30c8c6b5420d86e8149f7557",
    refLabel: "v6.14",
    languages: ["c"],
    packs: ["c"],
    edit: "kernel/sched/core.c",
    commentPrefix: "//",
    budgets: {
      maxRssMiB: 3072,
      serverRssMiB: 4096,
      wallMs: {
        cold: 180_000,
        cached: 4_500,
        edit: 4_500,
        "server-cached": 2_000,
        "server-edit": 4_500,
      },
    },
  },
  {
    name: "vscode",
    description: "VS Code 1.99.0 (~6k TypeScript files)",
    url: "https://github.com/microsoft/vscode.git",
    rev: "4437686ffebaf200fa4a6e6e67f735f3edf24ada",
    refLabel: "1.99.0",
    languages: ["typescript"],
    packs: ["typescript", "structure"],
    edit: "src/vs/base/common/strings.ts",
    commentPrefix: "//",
    budgets: {
      maxRssMiB: 1536,
      serverRssMiB: 2048,
      wallMs: {
        cold: 12_000,
        cached: 1_800,
        edit: 2_000,
        "server-cached": 200,
        "server-edit": 1_200,
      },
    },
  },
  {
    name: "rust-analyzer",
    description: "rust-analyzer (~1k Rust files)",
    url: "https://github.com/rust-lang/rust-analyzer.git",
    rev: "9c74e78e01d7cd31663f4ecf71e65b1cc4b9ccb8",
    refLabel: "9c74e78e",
    languages: ["rust"],
    packs: ["rust", "structure"],
    edit: "crates/hir-def/src/lib.rs",
    commentPrefix: "//",
    budgets: {
      maxRssMiB: 1024,
      serverRssMiB: 1024,
      wallMs: {
        cold: 4_000,
        cached: 750,
        edit: 1_000,
        "server-cached": 100,
        "server-edit": 750,
      },
    },
  },
  {
    name: "cpython",
    description: "CPython v3.13.3 (~3k Python + C files)",
    url: "https://github.com/python/cpython.git",
    rev: "6280bb547840b609feedb78887c6491af75548e8",
    refLabel: "v3.13.3",
    languages: ["python", "c"],
    packs: ["python", "c", "structure"],
    edit: "Lib/json/__init__.py",
    commentPrefix: "#",
    budgets: {
      maxRssMiB: 2048,
      serverRssMiB: 1536,
      wallMs: {
        cold: 15_000,
        cached: 1_500,
        edit: 1_500,
        "server-cached": 150,
        "server-edit": 800,
      },
    },
  },
];

interface StageTiming {
  name: string;
  ms: number;
}

interface Run {
  wallMs: number;
  exit: number;
  signal: string | null;
  error: string | null;
  maxRssBytes: number | null;
  timingsMs: { extract: number; derive: number; evaluate: number; total: number } | null;
  stagesMs: StageTiming[];
  files: { total: number; by_stat: number; by_content: number; computed: number } | null;
  symbols: number | null;
  facts: number | null;
  errors: number | null;
  warnings: number | null;
  violationsDigest: string | null;
  answer: string | null;
}

interface BudgetResult {
  passed: boolean;
  reasons: string[];
}

interface Point {
  target: string;
  scenario: Scenario;
  loadAvg: number[];
  runs: Run[];
  serverRssBytes: number | null;
  budget: BudgetResult;
}

function git(args: string[], cwd: string): string {
  return execFileSync("git", args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
}

function semguardToml(target: ScaleTarget): string {
  const lines = [
    `[project]`,
    `id = "scale-${target.name}"`,
  ];
  if (target.languages !== undefined && target.languages.length > 0) {
    lines.push(`languages = [${target.languages.map((l) => JSON.stringify(l)).join(", ")}]`);
  }
  lines.push(
    ``,
    `[rules]`,
    `packs = [${target.packs.map((p) => JSON.stringify(p)).join(", ")}]`,
    ``,
  );
  return lines.join("\n");
}

function checkout(target: ScaleTarget): string {
  const dir = join(BENCH, ".targets", `scale-${target.name}`);
  if (!existsSync(join(dir, ".git"))) {
    process.stderr.write(`cloning ${target.name} (${target.refLabel}) into ${dir}...\n`);
    mkdirSync(dir, { recursive: true });
    git(["init", "-q"], dir);
    git(["fetch", "--depth", "1", target.url, target.rev], dir);
    git(["checkout", "-q", "FETCH_HEAD"], dir);
  } else if (git(["rev-parse", "HEAD"], dir) !== target.rev) {
    process.stderr.write(`updating ${target.name} to ${target.refLabel}...\n`);
    git(["fetch", "--depth", "1", target.url, target.rev], dir);
    git(["checkout", "-q", "--force", "FETCH_HEAD"], dir);
  }
  // Always keep our benchmark semguard.toml up to date without mutating tracked files.
  writeFileSync(join(dir, "semguard.toml"), semguardToml(target));
  return dir;
}

function normalizeStages(raw: unknown): StageTiming[] {
  if (Array.isArray(raw)) {
    return raw.flatMap((item) => {
      if (Array.isArray(item) && typeof item[0] === "string" && typeof item[1] === "number") {
        return [{ name: item[0], ms: item[1] }];
      }
      if (item && typeof item === "object" && "name" in item && "ms" in item) {
        const obj = item as { name: unknown; ms: unknown };
        if (typeof obj.name === "string" && typeof obj.ms === "number") {
          return [{ name: obj.name, ms: obj.ms }];
        }
      }
      return [];
    });
  }
  if (raw && typeof raw === "object") {
    return Object.entries(raw as Record<string, unknown>)
      .filter(([, v]) => typeof v === "number")
      .map(([name, ms]) => ({ name, ms: ms as number }));
  }
  return [];
}

function parseRssBytes(stderr: string): number | null {
  const darwin = /(\d+)\s+maximum resident set size/.exec(stderr);
  if (darwin !== null) return Number(darwin[1]);
  const linux = /Maximum resident set size \(kbytes\): (\d+)/.exec(stderr);
  if (linux !== null) return Number(linux[1]) * 1024;
  return null;
}

function check(
  semguard: string,
  root: string,
  home: string,
  server: boolean,
  timeoutMs: number,
): Run {
  const timeArgs = platform() === "darwin" ? ["-l"] : ["-v"];
  const started = process.hrtime.bigint();
  const child = spawnSync(
    "/usr/bin/time",
    [...timeArgs, semguard, "--root", root, "check", "--format", "json"],
    {
      env: { ...process.env, SEMGUARD_HOME: home, SEMGUARD_SERVER: server ? "on" : "off" },
      encoding: "utf8",
      maxBuffer: 1 << 30,
      timeout: timeoutMs,
    },
  );
  const wallMs = Number(process.hrtime.bigint() - started) / 1e6;
  const maxRssBytes = parseRssBytes(child.stderr ?? "");
  const exit = child.status ?? -1;
  const signal = child.signal ?? null;

  if (child.error !== undefined) {
    return {
      wallMs,
      exit,
      signal,
      error: `spawn error: ${child.error.message}`,
      maxRssBytes,
      timingsMs: null,
      stagesMs: [],
      files: null,
      symbols: null,
      facts: null,
      errors: null,
      warnings: null,
      violationsDigest: null,
      answer: null,
    };
  }
  if (signal !== null) {
    return {
      wallMs,
      exit,
      signal,
      error: `killed by signal ${signal}`,
      maxRssBytes,
      timingsMs: null,
      stagesMs: [],
      files: null,
      symbols: null,
      facts: null,
      errors: null,
      warnings: null,
      violationsDigest: null,
      answer: null,
    };
  }
  if (exit !== 0 && exit !== 1) {
    const tail = (child.stderr ?? "").trim().split("\n").slice(-5).join(" | ");
    return {
      wallMs,
      exit,
      signal,
      error: `exited with ${exit}: ${tail}`,
      maxRssBytes,
      timingsMs: null,
      stagesMs: [],
      files: null,
      symbols: null,
      facts: null,
      errors: null,
      warnings: null,
      violationsDigest: null,
      answer: null,
    };
  }
  if (server && (child.stderr ?? "").includes("semguard: server:")) {
    return {
      wallMs,
      exit,
      signal,
      error: `server fallback: ${(child.stderr ?? "").trim()}`,
      maxRssBytes,
      timingsMs: null,
      stagesMs: [],
      files: null,
      symbols: null,
      facts: null,
      errors: null,
      warnings: null,
      violationsDigest: null,
      answer: null,
    };
  }

  let report: {
    timings_ms: { extract: number; derive: number; evaluate: number; total: number };
    stages_ms?: unknown;
    files: { total: number; by_stat: number; by_content: number; computed: number };
    symbols: number;
    facts: number;
    counts: { errors: number; warnings: number };
    violations: unknown[];
    server?: { answer?: string } | null;
  };
  try {
    report = JSON.parse(child.stdout);
  } catch (err) {
    return {
      wallMs,
      exit,
      signal,
      error: `invalid json output: ${String(err)}`,
      maxRssBytes,
      timingsMs: null,
      stagesMs: [],
      files: null,
      symbols: null,
      facts: null,
      errors: null,
      warnings: null,
      violationsDigest: null,
      answer: null,
    };
  }

  const served = (report.server ?? null) !== null;
  if (server !== served) {
    return {
      wallMs,
      exit,
      signal,
      error: `asked server=${server}, got served=${served}`,
      maxRssBytes,
      timingsMs: report.timings_ms,
      stagesMs: normalizeStages(report.stages_ms),
      files: report.files,
      symbols: report.symbols,
      facts: report.facts,
      errors: report.counts.errors,
      warnings: report.counts.warnings,
      violationsDigest: null,
      answer: report.server?.answer ?? null,
    };
  }

  return {
    wallMs,
    exit,
    signal,
    error: null,
    maxRssBytes,
    timingsMs: report.timings_ms,
    stagesMs: normalizeStages(report.stages_ms),
    files: report.files,
    symbols: report.symbols,
    facts: report.facts,
    errors: report.counts.errors,
    warnings: report.counts.warnings,
    violationsDigest: createHash("sha256")
      .update(JSON.stringify(report.violations))
      .digest("hex")
      .slice(0, 16),
    answer: report.server?.answer ?? null,
  };
}

function readServerRss(semguard: string, home: string): number | null {
  const env = { ...process.env, SEMGUARD_HOME: home };
  const status = spawnSync(semguard, ["server", "status"], { env, encoding: "utf8" }).stdout ?? "";
  const pid = /, pid (\d+),/.exec(status)?.[1];
  const rss =
    pid === undefined
      ? ""
      : (spawnSync("ps", ["-o", "rss=", "-p", pid], { encoding: "utf8" }).stdout ?? "").trim();
  return rss === "" ? null : Number(rss) * 1024;
}

function stopServer(semguard: string, home: string): number | null {
  const rss = readServerRss(semguard, home);
  spawnSync(semguard, ["server", "stop"], { env: { ...process.env, SEMGUARD_HOME: home } });
  return rss;
}

function median(values: number[]): number {
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 1 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

function evaluateBudget(
  target: ScaleTarget,
  scenario: Scenario,
  runs: Run[],
  serverRssBytes: number | null,
): BudgetResult {
  const reasons: string[] = [];
  for (const run of runs) {
    if (run.error !== null) {
      reasons.push(`run failed: ${run.error}`);
    }
  }
  if (reasons.length > 0) return { passed: false, reasons };

  const medWall = median(runs.map((r) => r.wallMs));
  const wallBudget = target.budgets.wallMs[scenario];
  if (wallBudget !== undefined && medWall > wallBudget) {
    reasons.push(`wall ${medWall.toFixed(0)}ms > budget ${wallBudget}ms`);
  }

  const peakRssBytes = Math.max(0, ...runs.map((r) => r.maxRssBytes ?? 0));
  const peakRssMiB = peakRssBytes / (1024 * 1024);
  if (peakRssMiB > target.budgets.maxRssMiB) {
    reasons.push(`peak RSS ${peakRssMiB.toFixed(0)}MiB > budget ${target.budgets.maxRssMiB}MiB`);
  }

  if (serverRssBytes !== null) {
    const serverRssMiB = serverRssBytes / (1024 * 1024);
    if (serverRssMiB > target.budgets.serverRssMiB) {
      reasons.push(
        `server RSS ${serverRssMiB.toFixed(0)}MiB > budget ${target.budgets.serverRssMiB}MiB`,
      );
    }
  }

  const digests = new Set(runs.map((r) => r.violationsDigest).filter((d) => d !== null));
  if (digests.size > 1) {
    reasons.push(`nondeterministic violations across runs (${[...digests].join(", ")})`);
  }

  return { passed: reasons.length === 0, reasons };
}

interface TargetSession {
  scratch: string;
  warmHome: string;
  diskWarmed: boolean;
  serverStarted: boolean;
}

function measure(
  semguard: string,
  target: ScaleTarget,
  root: string,
  scenario: Scenario,
  runs: number,
  timeoutMs: number,
  session: TargetSession,
): Omit<Point, "target" | "scenario" | "loadAvg"> {
  const server = scenario.startsWith("server-");
  const results: Run[] = [];
  let serverRssBytes: number | null = null;

  const edited = (i: number, during: () => void) => {
    const file = join(root, target.edit);
    const original = readFileSync(file);
    try {
      appendFileSync(file, `\n${target.commentPrefix} semguard scale bench ${Date.now()}-${i}\n`);
      during();
    } finally {
      writeFileSync(file, original);
    }
  };

  if (scenario === "cold") {
    for (let i = 0; i < runs; i++) {
      const lastCold = i === runs - 1;
      const coldHome = lastCold ? session.warmHome : join(session.scratch, `c-${i}`);
      rmSync(coldHome, { recursive: true, force: true });
      const run = check(semguard, root, coldHome, false, timeoutMs);
      results.push(run);
      if (!lastCold) rmSync(coldHome, { recursive: true, force: true });
      if (run.error !== null) break;
      if (lastCold) session.diskWarmed = true;
    }
  } else {
    if (!session.diskWarmed) {
      const warm = check(semguard, root, session.warmHome, false, timeoutMs);
      if (warm.error !== null) {
        results.push(warm);
        const budget = evaluateBudget(target, scenario, results, null);
        return { runs: results, serverRssBytes: null, budget };
      }
      session.diskWarmed = true;
    }
    if (server && !session.serverStarted) {
      const warm = check(semguard, root, session.warmHome, true, timeoutMs);
      if (warm.error !== null) {
        results.push(warm);
        const budget = evaluateBudget(target, scenario, results, null);
        return { runs: results, serverRssBytes: null, budget };
      }
      session.serverStarted = true;
    }
    for (let i = 0; i < runs; i++) {
      switch (scenario) {
        case "cached":
        case "server-cached":
          results.push(check(semguard, root, session.warmHome, server, timeoutMs));
          break;
        case "edit":
          edited(i, () => results.push(check(semguard, root, session.warmHome, false, timeoutMs)));
          break;
        case "server-edit":
          edited(i, () => results.push(check(semguard, root, session.warmHome, true, timeoutMs)));
          // Restore warm state after reverting the edit.
          check(semguard, root, session.warmHome, true, timeoutMs);
          break;
      }
      if (results[results.length - 1].error !== null) break;
    }
    if (server) serverRssBytes = readServerRss(semguard, session.warmHome);
  }

  const budget = evaluateBudget(target, scenario, results, serverRssBytes);
  return { runs: results, serverRssBytes, budget };
}

function fmtMiB(bytes: number | null): string {
  return bytes === null ? "-" : `${(bytes / (1024 * 1024)).toFixed(0)} MiB`;
}

function fmtMs(ms: number): string {
  return ms >= 1000 ? `${(ms / 1000).toFixed(2)}s` : `${ms.toFixed(0)}ms`;
}

function topStages(run: Run | undefined): string {
  if (run === undefined || run.stagesMs.length === 0) return "";
  const top = [...run.stagesMs]
    .sort((a, b) => b.ms - a.ms)
    .slice(0, 3)
    .map((s) => `${s.name}=${fmtMs(s.ms)}`);
  return top.join(", ");
}

function writeAtomic(path: string, content: string) {
  mkdirSync(dirname(path), { recursive: true });
  const tmp = `${path}.tmp`;
  writeFileSync(tmp, content);
  renameSync(tmp, path);
}

function main() {
  const { values } = parseArgs({
    options: {
      semguard: { type: "string", default: join(REPO, "target/release/semguard") },
      target: { type: "string", multiple: true },
      scenario: { type: "string", multiple: true },
      runs: { type: "string", default: "3" },
      "cold-runs": { type: "string", default: "1" },
      "timeout-sec": { type: "string", default: "300" },
      label: { type: "string", default: "scale" },
      enforce: { type: "boolean", default: false },
      list: { type: "boolean", default: false },
    },
  });

  if (values.list) {
    for (const t of TARGETS) {
      console.log(
        `${t.name.padEnd(15)} ${t.description.padEnd(42)} rss<=${t.budgets.maxRssMiB}MiB  packs=${t.packs.join(",")}`,
      );
    }
    return;
  }

  const semguard = resolve(values.semguard);
  if (!existsSync(semguard)) {
    throw new Error(`semguard binary not found at ${semguard}; run \`cargo gc build --release -p semguard\``);
  }

  const runs = Number(values.runs);
  const coldRuns = Number(values["cold-runs"]);
  const timeoutMs = Number(values["timeout-sec"]) * 1000;

  const selectedTargets =
    values.target === undefined || values.target.length === 0
      ? TARGETS
      : TARGETS.filter((t) => values.target!.includes(t.name));
  if (selectedTargets.length === 0) {
    throw new Error(`unknown target(s); known: ${TARGETS.map((t) => t.name).join(", ")}`);
  }

  const selectedScenarios =
    values.scenario === undefined || values.scenario.length === 0
      ? SCENARIOS
      : (values.scenario as Scenario[]);
  for (const s of selectedScenarios) {
    if (!SCENARIOS.includes(s)) {
      throw new Error(`unknown scenario ${s}; known: ${SCENARIOS.join(", ")}`);
    }
  }

  const startedAt = new Date().toISOString();
  const safeTime = startedAt.replace(/[:.]/g, "-");
  const outPath = join(BENCH, "results", `${safeTime}-scale-${values.label}.json`);

  const doc = {
    schemaVersion: SCHEMA_VERSION,
    startedAt,
    label: values.label,
    semguard,
    semguardRev: git(["rev-parse", "HEAD"], REPO),
    semguardDirty: git(["status", "--porcelain"], REPO) !== "",
    host: {
      platform: platform(),
      arch: arch(),
      cpus: cpus().length,
      cpuModel: cpus()[0]?.model ?? "unknown",
      totalMemBytes: totalmem(),
    },
    targets: selectedTargets.map((t) => ({
      name: t.name,
      refLabel: t.refLabel,
      rev: t.rev,
      packs: t.packs,
      budgets: t.budgets,
    })),
    points: [] as Point[],
  };

  let failures = 0;

  for (const target of selectedTargets) {
    const root = checkout(target);
    process.stderr.write(`\n=== ${target.name} (${target.description}) ===\n`);

    // Keep the scratch path short so macOS Unix domain sockets stay well under 104 bytes.
    const scratch = mkdtempSync(join("/tmp", `sg-sc-`));
    const session: TargetSession = {
      scratch,
      warmHome: join(scratch, "h"),
      diskWarmed: false,
      serverStarted: false,
    };

    try {
      for (const scenario of selectedScenarios) {
        const n = scenario === "cold" ? coldRuns : runs;
        const load = loadavg();
        const measured = measure(semguard, target, root, scenario, n, timeoutMs, session);
        const point: Point = {
          target: target.name,
          scenario,
          loadAvg: load,
          ...measured,
        };
        doc.points.push(point);
        writeAtomic(outPath, `${JSON.stringify(doc, null, 2)}\n`);

        const okRuns = point.runs.filter((r) => r.error === null);
        const status = point.budget.passed ? "PASS" : "FAIL";
        if (!point.budget.passed) failures++;

        if (okRuns.length === 0) {
          process.stderr.write(
            `  ${scenario.padEnd(14)} ${status}  ${point.runs[0]?.error ?? "failed"}  peak=${fmtMiB(point.runs[0]?.maxRssBytes ?? null)}\n`,
          );
        } else {
          const medWall = median(okRuns.map((r) => r.wallMs));
          const peakRss = Math.max(...okRuns.map((r) => r.maxRssBytes ?? 0));
          const sample = okRuns[0];
          const filesTotal = sample.files?.total ?? 0;
          const filesComputed = sample.files?.computed ?? 0;
          const rssDisplay =
            point.serverRssBytes !== null
              ? `cli=${fmtMiB(peakRss)} srv=${fmtMiB(point.serverRssBytes)}`
              : `rss=${fmtMiB(peakRss)}`;
          const reasons = point.budget.reasons.length > 0 ? `  [${point.budget.reasons.join("; ")}]` : "";
          const stages = topStages(sample);
          process.stderr.write(
            `  ${scenario.padEnd(14)} ${status}  wall=${fmtMs(medWall).padStart(7)}  ${rssDisplay.padEnd(22)}  files=${filesTotal} (computed=${filesComputed})  err=${sample.errors ?? 0} warn=${sample.warnings ?? 0}${stages ? `  (${stages})` : ""}${reasons}\n`,
          );
        }
      }
    } finally {
      if (session.serverStarted) stopServer(semguard, session.warmHome);
      rmSync(scratch, { recursive: true, force: true });
    }
  }

  process.stderr.write(`\nresults written to ${outPath}\n`);
  if (failures > 0) {
    process.stderr.write(`${failures} budget check(s) failed\n`);
    if (values.enforce) process.exit(1);
  }
}

main();
