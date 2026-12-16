import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import {
  CRATES,
  PLATFORM_NPM,
  object,
  parseVersion,
  requireThat,
  sameNames,
} from "./model";

export const SOURCE_NPM = ["semguard", "opencode-semguard", "pi-semguard"] as const;

export const SOURCE_NPM_DIRS: Record<(typeof SOURCE_NPM)[number], string> = {
  semguard: "npm/semguard",
  "opencode-semguard": "packages/opencode-semguard",
  "pi-semguard": "packages/pi-semguard",
};

export const PLUGIN_MANIFESTS = [
  "packages/claude-semguard/.claude-plugin/plugin.json",
  "packages/codex-semguard/.codex-plugin/plugin.json",
] as const;

export const WASM_DIR = "sites/semguard.leostera.dev/wasm";

/** Also usable by the local coordinator before a tag exists. No Cargo/network effects. */
export function checkVersions(root: string, expected: string): void {
  const version = parseVersion(expected);
  const cargo = object(Bun.TOML.parse(readFileSync(join(root, "Cargo.toml"), "utf8")), "Cargo.toml");
  const workspace = object(cargo.workspace, "workspace");
  requireThat(object(workspace.package, "workspace.package").version === version, "workspace version differs");
  const dependencies = object(workspace.dependencies, "workspace.dependencies");
  const memberNames: string[] = [];
  for (const dir of readdirSync(join(root, "crates"), { withFileTypes: true })) {
    if (!dir.isDirectory()) continue;
    const doc = object(Bun.TOML.parse(readFileSync(join(root, "crates", dir.name, "Cargo.toml"), "utf8")), dir.name);
    const pkg = object(doc.package, "package");
    const inherited = typeof pkg.version === "object" && object(pkg.version, "package.version").workspace === true;
    requireThat(inherited || pkg.version === version, `wrong package version: ${String(pkg.name)}`);
    if (pkg.publish !== false) {
      requireThat(typeof pkg.name === "string", "missing crate name");
      memberNames.push(pkg.name);
    }
    const groups = [doc, ...Object.values(object(doc.target ?? {}, "target")).map(v => object(v, "target group"))];
    for (const group of groups) {
      for (const kind of ["dependencies", "build-dependencies", "dev-dependencies"]) {
        for (const [name, raw] of Object.entries(object(group[kind] ?? {}, kind))) {
          if (typeof raw !== "object" || raw === null) continue;
          const dep = object(raw, name);
          const resolvedValue = dep.workspace === true ? dependencies[name] : dep;
          requireThat(resolvedValue !== undefined, `missing inherited dependency: ${name}`);
          if (typeof resolvedValue !== "object" || resolvedValue === null) continue;
          const resolved = object(resolvedValue, name);
          if (resolved.path !== undefined && resolved.version !== undefined) {
            requireThat(resolved.version === version, `wrong internal requirement: ${name}`);
          }
        }
      }
    }
  }
  requireThat(sameNames(memberNames, CRATES), "publishable crate inventory changed; review release contract");

  const lock = object(Bun.TOML.parse(readFileSync(join(root, "Cargo.lock"), "utf8")), "Cargo.lock");
  requireThat(Array.isArray(lock.package), "missing lock packages");
  for (const name of CRATES) {
    const entries = lock.package.map(p => object(p, "lock package")).filter(p => p.name === name && p.source === undefined);
    requireThat(entries.length === 1 && entries[0]!.version === version, `wrong lock version: ${name}`);
  }

  for (const name of SOURCE_NPM) {
    const dir = SOURCE_NPM_DIRS[name];
    const pkg = object(JSON.parse(readFileSync(join(root, dir, "package.json"), "utf8")), name);
    requireThat(pkg.name === name && pkg.version === version, `wrong npm source identity: ${name}`);
    const repo = object(pkg.repository, "npm repository");
    requireThat(repo.url === "git+https://github.com/leostera/semguard.git", `wrong npm repository: ${name}`);
    if (name === "semguard") {
      const optional = object(pkg.optionalDependencies, "semguard optionalDependencies");
      requireThat(sameNames(Object.keys(optional), PLATFORM_NPM), "semguard optionalDependencies inventory changed");
      for (const plat of PLATFORM_NPM) {
        requireThat(optional[plat] === version, `wrong optionalDependency version: ${plat}`);
      }
    } else {
      const lockJson = object(JSON.parse(readFileSync(join(root, dir, "package-lock.json"), "utf8")), `${name} lock`);
      const lockPackages = object(lockJson.packages, `${name} lock packages`);
      const lockRoot = object(lockPackages[""], `${name} lock root`);
      requireThat(lockJson.name === name && lockJson.version === version && lockRoot.version === version,
        `wrong npm lock version: ${name}`);
    }
  }

  for (const manifestPath of PLUGIN_MANIFESTS) {
    const manifest = object(JSON.parse(readFileSync(join(root, manifestPath), "utf8")), manifestPath);
    requireThat(manifest.name === "semguard" && manifest.version === version, `wrong plugin version: ${manifestPath}`);
  }

  const wasmToml = object(Bun.TOML.parse(readFileSync(join(root, WASM_DIR, "Cargo.toml"), "utf8")), "wasm Cargo.toml");
  const wasmPkg = object(wasmToml.package, "wasm package");
  requireThat(wasmPkg.name === "semguard-wasm" && wasmPkg.version === version, "wrong wasm package version");
  const wasmLock = object(Bun.TOML.parse(readFileSync(join(root, WASM_DIR, "Cargo.lock"), "utf8")), "wasm Cargo.lock");
  requireThat(Array.isArray(wasmLock.package), "missing wasm lock packages");
  const localNames = new Set<string>(["semguard-wasm", ...CRATES]);
  for (const raw of wasmLock.package) {
    const entry = object(raw, "wasm lock package");
    if (entry.source === undefined && typeof entry.name === "string" && localNames.has(entry.name)) {
      requireThat(entry.version === version, `wrong wasm lock version: ${entry.name}`);
    }
  }

  const citation = readFileSync(join(root, "CITATION.cff"), "utf8");
  const match = citation.match(/^version:\s*"([^"]+)"/m);
  requireThat(match?.[1] === version, "wrong CITATION.cff version");
}
