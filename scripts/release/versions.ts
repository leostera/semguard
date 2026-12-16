import { existsSync, lstatSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import {
  CRATES,
  PLATFORM_NPM,
  object,
  parseVersion,
  requireThat,
  sameNames,
  tagForVersion,
} from "../../.github/scripts/release/model.ts";
import {
  PLUGIN_MANIFESTS,
  SOURCE_NPM,
  SOURCE_NPM_DIRS,
  WASM_DIR,
  checkVersions,
} from "../../.github/scripts/release/versions.ts";

export interface VersionEdit {
  /** Repository-relative path; before/after are complete file contents, not fragments. */
  path: string;
  before: string;
  after: string;
}

const DEPENDENCY_KINDS = ["dependencies", "dev-dependencies", "build-dependencies"];

function read(root: string, path: string): string {
  requireThat(lstatSync(join(root, path)).isFile(), `${path}: release inputs must be regular files, not symlinks`);
  return readFileSync(join(root, path), "utf8");
}

const toml = (text: string, label: string) => object(Bun.TOML.parse(text), label);
const escape = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** Changelog promotion is a reviewed input, never auto-generated during version bump. */
export class ManualPromotionRequired extends Error {
  constructor(public readonly paths: string[], reason: string) {
    super(`manual release-copy promotion required (${paths.join(", ")}): ${reason}`);
    this.name = "ManualPromotionRequired";
  }
}

export function currentVersion(root: string): string {
  const workspace = object(toml(read(root, "Cargo.toml"), "Cargo.toml").workspace, "workspace");
  const version = object(workspace.package, "workspace.package").version;
  requireThat(typeof version === "string", "workspace.package.version must be a string");
  return parseVersion(version);
}

class FilePlan implements VersionEdit {
  readonly before: string;
  after: string;
  constructor(root: string, public readonly path: string) {
    this.before = this.after = read(root, path);
  }
  replace(pattern: RegExp, count: number, update: (match: RegExpExecArray) => string): void {
    const matches = [...this.after.matchAll(pattern)];
    requireThat(matches.length === count, `${this.path}: expected ${count} catalog matches for ${pattern}, got ${matches.length}`);
    for (const match of matches.reverse()) {
      this.after = this.after.slice(0, match.index!) + update(match) + this.after.slice(match.index! + match[0].length);
    }
  }
}

function changeField(file: FilePlan, pattern: RegExp, before: string, after: string, count = 1): void {
  file.replace(pattern, count, match => {
    requireThat(match[2] === before, `${file.path}: version drift, expected ${before}, got ${match[2]}`);
    return match[1]! + after + match[3]!;
  });
}

function parseDate(date: string): string {
  requireThat(/^\d{4}-\d{2}-\d{2}$/.test(date) && !date.startsWith("0000-"), "expected release date YYYY-MM-DD");
  const parsed = new Date(`${date}T00:00:00Z`);
  requireThat(Number.isFinite(parsed.getTime()) && parsed.toISOString().slice(0, 10) === date, "invalid release calendar date");
  return date;
}

function requireForward(current: string, next: string): void {
  const [major, minor] = current.split(".").map(BigInt);
  const [nextMajor, nextMinor] = next.split(".").map(BigInt);
  requireThat(nextMajor! > major! || (nextMajor === major && nextMinor! >= minor!), "release version must not decrease");
}

interface Member {
  name: string;
  path: string;
  doc: Record<string, unknown>;
}

function workspaceMembers(root: string, version: string): Member[] {
  const members = readdirSync(join(root, "crates"), { withFileTypes: true })
    .filter(entry => entry.isDirectory())
    .map(entry => {
      const path = `crates/${entry.name}/Cargo.toml`;
      const doc = toml(read(root, path), path);
      const pkg = object(doc.package, path);
      requireThat(pkg.name === entry.name && (CRATES as readonly string[]).includes(entry.name), `${path}: workspace member inventory changed`);
      requireThat(pkg.publish !== false, `${path}: publish policy changed`);
      const inherited = typeof pkg.version === "object" && pkg.version !== null && object(pkg.version, path).workspace === true;
      requireThat(inherited || pkg.version === version, `${path}: package version differs`);
      return { name: entry.name, path, doc };
    });
  requireThat(sameNames(members.map(m => m.name), CRATES), "workspace member inventory changed");
  return members;
}

function dependencyGroups(doc: Record<string, unknown>): Array<{ kind: string; deps: Record<string, unknown> }> {
  const targets = Object.values(object(doc.target ?? {}, "target")).map(value => object(value, "target group"));
  return [doc, ...targets].flatMap(group => DEPENDENCY_KINDS.map(kind => ({ kind, deps: object(group[kind] ?? {}, kind) })));
}

function planRequirements(
  file: FilePlan,
  groups: Array<{ kind: string; deps: Record<string, unknown> }>,
  root: string,
  members: Member[],
  current: string,
  next: string,
): void {
  const counts = new Map<string, number>();
  for (const { kind, deps } of groups) {
    for (const [alias, raw] of Object.entries(deps)) {
      if (typeof raw !== "object" || raw === null) {
        requireThat(!(CRATES as readonly string[]).includes(alias), `${file.path}: internal dependency ${alias} needs an explicit workspace/path contract`);
        continue;
      }
      const dep = object(raw, alias);
      if (dep.workspace === true) continue;
      const name = typeof dep.package === "string" ? dep.package : alias;
      if (dep.path === undefined) {
        requireThat(!(CRATES as readonly string[]).includes(name), `${file.path}: internal dependency ${alias} has no local path`);
        continue;
      }
      const member = members.find(candidate => candidate.name === name);
      requireThat(member && typeof dep.path === "string", `${file.path}: unknown local dependency ${alias}`);
      requireThat(resolve(root, dirname(file.path), dep.path) === resolve(root, dirname(member.path)), `${file.path}: unexpected dependency path for ${alias}`);
      if (kind === "dev-dependencies" && dep.version === undefined) continue;
      requireThat(dep.version === current, `${file.path}: wrong internal requirement for ${alias}`);
      counts.set(alias, (counts.get(alias) ?? 0) + 1);
    }
  }
  for (const [alias, count] of counts) {
    changeField(
      file,
      new RegExp(`^([ \\t]*${escape(alias)}[ \\t]*=[ \\t]*\\{[^\\r\\n]*?\\bversion[ \\t]*=[ \\t]*")([^"]+)("[^\\r\\n]*)$`, "gm"),
      current,
      next,
      count,
    );
  }
}

function planCargoLock(root: string, lockPath: string, targetNames: ReadonlySet<string>, current: string, next: string): FilePlan {
  const file = new FilePlan(root, lockPath);
  const packages = toml(file.before, file.path).package;
  requireThat(Array.isArray(packages), `${lockPath}: missing packages`);
  const matched = packages
    .map(raw => object(raw, "lock package"))
    .filter(pkg => pkg.source === undefined && typeof pkg.name === "string" && targetNames.has(pkg.name));
  requireThat(matched.length > 0, `${lockPath}: no matching local packages`);
  for (const pkg of matched) {
    requireThat(pkg.version === current, `${lockPath}: wrong workspace version for ${String(pkg.name)}`);
  }
  let changed = 0;
  file.after = file.before.replace(/^\[\[package\]\][\s\S]*?(?=^\[\[package\]\]|$(?![\s\S]))/gm, block => {
    const parsed = toml(block, "lock block").package as Record<string, unknown>[];
    const pkg = parsed[0]!;
    if (pkg.source !== undefined || typeof pkg.name !== "string" || !targetNames.has(pkg.name)) return block;
    changed++;
    return block.replace(/^(version\s*=\s*")[^"]+(".*)$/m, (_, prefix, suffix) => prefix + next + suffix);
  });
  requireThat(changed === matched.length, `${lockPath}: unsupported package layout`);
  return file;
}

function planCargo(root: string, current: string, next: string): FilePlan[] {
  const rootFile = new FilePlan(root, "Cargo.toml");
  const workspace = object(toml(rootFile.before, rootFile.path).workspace, "workspace");
  requireThat(
    Array.isArray(workspace.members) && workspace.members.every(member => typeof member === "string")
      && sameNames(workspace.members, ["crates/*"]) && workspace.exclude === undefined,
    "workspace membership layout changed",
  );
  const members = workspaceMembers(root, current);
  const requirements = object(workspace.dependencies, "workspace.dependencies");
  const names = new Set(members.map(m => m.name));
  for (const member of members) {
    for (const { deps } of dependencyGroups(member.doc)) {
      for (const [alias, raw] of Object.entries(deps)) {
        if (typeof raw !== "object" || raw === null || object(raw, alias).workspace !== true) continue;
        requireThat(requirements[alias] !== undefined, `${member.path}: missing workspace dependency ${alias}`);
        if (names.has(alias)) requireThat(object(requirements[alias], alias).path !== undefined, `internal workspace dependency ${alias} has no path`);
      }
    }
  }
  changeField(rootFile, /(^\[workspace\.package\]\r?\n(?:[^\[]*?\r?\n)?version\s*=\s*")([^"]+)(")/gm, current, next);
  planRequirements(rootFile, [{ kind: "dependencies", deps: requirements }], root, members, current, next);
  const files = [rootFile];
  for (const member of members) {
    const file = new FilePlan(root, member.path);
    if (typeof object(member.doc.package, member.path).version === "string") {
      changeField(file, /(^version\s*=\s*")([^"]+)(")/gm, current, next);
    }
    planRequirements(file, dependencyGroups(member.doc), root, members, current, next);
    files.push(file);
  }
  return [...files, planCargoLock(root, "Cargo.lock", new Set<string>(CRATES), current, next)];
}

function planWasm(root: string, current: string, next: string): FilePlan[] {
  const cargo = new FilePlan(root, `${WASM_DIR}/Cargo.toml`);
  changeField(cargo, /(^\[package\]\r?\nname\s*=\s*"semguard-wasm"\r?\nversion\s*=\s*")([^"]+)(")/gm, current, next);
  const lock = planCargoLock(root, `${WASM_DIR}/Cargo.lock`, new Set<string>(["semguard-wasm", ...CRATES]), current, next);
  return [cargo, lock];
}

function planPackages(root: string, current: string, next: string): FilePlan[] {
  const plans: FilePlan[] = [];
  for (const name of SOURCE_NPM) {
    const dir = SOURCE_NPM_DIRS[name];
    const file = new FilePlan(root, `${dir}/package.json`);
    const pkg = object(JSON.parse(file.before), file.path);
    requireThat(pkg.name === name && pkg.version === current, `${file.path}: source package identity/version differs`);
    changeField(file, /(^\s*"version"\s*:\s*")([^"]+)(")/gm, current, next);
    if (name === "semguard") {
      for (const plat of PLATFORM_NPM) {
        changeField(file, new RegExp(`(^\\s*"${escape(plat)}"\\s*:\\s*")([^"]+)(")`, "gm"), current, next);
      }
    } else {
      const lock = new FilePlan(root, `${dir}/package-lock.json`);
      const lockJson = object(JSON.parse(lock.before), lock.path);
      requireThat(lockJson.name === name && lockJson.version === current, `${lock.path}: lock version differs`);
      // Top-level "version" + root packages[""].version
      lock.replace(new RegExp(`(^\\s*"name"\\s*:\\s*"${escape(name)}",\\r?\\n\\s*"version"\\s*:\\s*")([^"]+)(")`, "gm"), 2, match => {
        requireThat(match[2] === current, `${lock.path}: version drift, expected ${current}, got ${match[2]}`);
        return match[1]! + next + match[3]!;
      });
      plans.push(lock);
    }
    plans.push(file);
  }
  for (const manifestPath of PLUGIN_MANIFESTS) {
    const file = new FilePlan(root, manifestPath);
    const manifest = object(JSON.parse(file.before), file.path);
    requireThat(manifest.name === "semguard" && manifest.version === current, `${file.path}: plugin version differs`);
    changeField(file, /(^\s*"version"\s*:\s*")([^"]+)(")/gm, current, next);
    plans.push(file);
  }
  return plans;
}

function planCitation(root: string, current: string, next: string, date: string): FilePlan {
  const file = new FilePlan(root, "CITATION.cff");
  changeField(file, /(^version:\s*")([^"]+)(")/gm, current, next);
  file.replace(/(^date-released:\s*")([^"]+)(")/gm, 1, match => {
    parseDate(match[2]!);
    return match[1]! + date + match[3]!;
  });
  return file;
}

export const DOC_FIELDS: Array<{ path: string; pattern: RegExp; count?: number }> = [
  { path: "README.md", pattern: /(uses:\s*leostera\/semguard@)(v\d+\.\d+)()/g, count: 2 },
];

function planStableDocs(root: string, current: string, next: string): FilePlan[] {
  const fromTag = tagForVersion(current);
  const toTag = tagForVersion(next);
  const files = new Map<string, FilePlan>();
  for (const field of DOC_FIELDS) {
    let file = files.get(field.path);
    if (!file) files.set(field.path, file = new FilePlan(root, field.path));
    file.replace(field.pattern, field.count ?? 1, match => {
      requireThat(match[2] === fromTag || match[2] === toTag, `${field.path}: unclassified tag ${match[2]}; expected ${fromTag} or ${toTag}`);
      return match[1]! + toTag + match[3]!;
    });
  }
  return [...files.values()];
}

function requireReviewedPromotion(root: string, next: string): void {
  const tag = tagForVersion(next);
  const postPath = `sites/semguard.leostera.dev/src/changelog/posts/${tag}.ts`;
  const indexPath = "sites/semguard.leostera.dev/src/changelog/index.ts";
  const ogPath = `sites/semguard.leostera.dev/public/og/${tag}.png`;
  if (!existsSync(join(root, postPath)) || !existsSync(join(root, ogPath)) || !read(root, indexPath).includes(`./posts/${tag}.ts`)) {
    throw new ManualPromotionRequired(
      [postPath, indexPath, ogPath],
      `write the ${tag} changelog post and run \`bun run og\` in sites/semguard.leostera.dev before releasing`,
    );
  }
}

/** No writes, subprocesses or network. The coordinator must CAS before applying a plan. */
export function planVersionEdits(root: string, next: string, date: string): VersionEdit[] {
  next = parseVersion(next);
  date = parseDate(date);
  const current = currentVersion(root);
  requireForward(current, next);
  requireReviewedPromotion(root, next);
  checkVersions(root, current);
  return [
    ...planCargo(root, current, next),
    ...planWasm(root, current, next),
    ...planPackages(root, current, next),
    planCitation(root, current, next, date),
    ...planStableDocs(root, current, next),
  ]
    .filter(file => file.before !== file.after)
    .map(({ path, before, after }) => ({ path, before, after }))
    .sort((left, right) => (left.path < right.path ? -1 : left.path > right.path ? 1 : 0));
}
