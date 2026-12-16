export const REPO = "leostera/semguard";

export const TARGETS = {
  "aarch64-apple-darwin": {
    platform: "darwin-arm64",
    pkg: "@leostera/semguard-darwin-arm64",
    dir: "semguard-darwin-arm64",
    bin: "semguard",
  },
  "x86_64-apple-darwin": {
    platform: "darwin-x64",
    pkg: "@leostera/semguard-darwin-x64",
    dir: "semguard-darwin-x64",
    bin: "semguard",
  },
  "x86_64-unknown-linux-musl": {
    platform: "linux-x64",
    pkg: "@leostera/semguard-linux-x64",
    dir: "semguard-linux-x64",
    bin: "semguard",
  },
  "aarch64-unknown-linux-musl": {
    platform: "linux-arm64",
    pkg: "@leostera/semguard-linux-arm64",
    dir: "semguard-linux-arm64",
    bin: "semguard",
  },
  "x86_64-pc-windows-msvc": {
    platform: "win32-x64",
    pkg: "@leostera/semguard-win32-x64",
    dir: "semguard-win32-x64",
    bin: "semguard.exe",
  },
} as const;

export const PLATFORM_NPM = [
  "@leostera/semguard-darwin-arm64",
  "@leostera/semguard-darwin-x64",
  "@leostera/semguard-linux-x64",
  "@leostera/semguard-linux-arm64",
  "@leostera/semguard-win32-x64",
] as const;

/** Publish platform binary packages before `semguard` so optionalDependencies resolve immediately. */
export const NPM = [...PLATFORM_NPM, "semguard", "opencode-semguard", "pi-semguard"] as const;

// Cargo remains responsible for dependency order, including target-specific edges.
export const CRATES = [
  "semguard",
  "semguard-cache",
  "semguard-check",
  "semguard-fsevents",
  "semguard-graph",
  "semguard-lang",
  "semguard-lang-csharp",
  "semguard-lang-python",
  "semguard-lang-rust",
  "semguard-lang-swift",
  "semguard-lang-ts",
  "semguard-langs",
  "semguard-scip",
  "semguard-server",
] as const;

export const OUTPUT = "target/release-ci";
export const MAX_FILE_BYTES = 128 * 1024 * 1024;
export const MAX_NPM_ZIP_BYTES = 160 * 1024 * 1024;

export const archiveName = (target: string) =>
  `semguard-${target}.${target.includes("windows") ? "zip" : "tar.gz"}`;

export const ARCHIVE_FILES = Object.keys(TARGETS).map(archiveName);
export const ARCHIVES = [
  ...ARCHIVE_FILES,
  ...ARCHIVE_FILES.map(name => `${name}.sha256`),
  "SHA256SUMS.txt",
];

const unscoped = (pkg: string): string => (pkg.includes("/") ? pkg.split("/")[1]! : pkg);
export const npmTarballFile = (pkg: string): string => `${unscoped(pkg)}.tgz`;
export const npmTarballUrl = (pkg: string, version: string): string =>
  `https://registry.npmjs.org/${pkg}/-/${unscoped(pkg)}-${version}.tgz`;
export const npmDistTagsUrl = (pkg: string): string =>
  `https://registry.npmjs.org/-/package/${encodeURIComponent(pkg)}/dist-tags`;

export function requireThat(value: unknown, message: string): asserts value {
  if (!value) throw new Error(message);
}

export function object(value: unknown, label: string): Record<string, unknown> {
  requireThat(value !== null && typeof value === "object" && !Array.isArray(value), `invalid ${label}`);
  return value as Record<string, unknown>;
}

export function parseVersion(value: string): string {
  requireThat(/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.0$/.test(value), "expected canonical MAJOR.MINOR.0");
  return value;
}

/** SemGuard releases use major.minor tags (`vX.Y`); Cargo and npm use `X.Y.0`. */
export function parseTag(tag: string): { tag: string; version: string } {
  requireThat(/^v(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(tag), "release tag must match vMAJOR.MINOR");
  return { tag, version: `${tag.slice(1)}.0` };
}

export function tagForVersion(version: string): string {
  return `v${parseVersion(version).slice(0, -2)}`;
}

export function parseSha(value: string): string {
  requireThat(/^[a-f0-9]{40}$/.test(value), "expected full lowercase source SHA");
  return value;
}

export function positiveId(value: unknown): string {
  requireThat(typeof value === "string" && /^[1-9]\d*$/.test(value), "invalid run identity");
  return value;
}

export function sameNames(actual: readonly string[], expected: readonly string[]): boolean {
  return actual.length === expected.length && [...actual].sort().join("\n") === [...expected].sort().join("\n");
}
