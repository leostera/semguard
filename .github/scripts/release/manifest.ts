import {
  ARCHIVES,
  CRATES,
  MAX_FILE_BYTES,
  MAX_NPM_ZIP_BYTES,
  NPM,
  OUTPUT,
  npmTarballFile,
  object,
  parseSha,
  parseTag,
  positiveId,
  requireThat,
  sameNames,
} from "./model";

export interface FileIdentity {
  path: string;
  size: number;
  sha256: string;
}

export interface Manifest {
  schema: 1;
  tag: string;
  version: string;
  source: string;
  runId: string;
  stagingAttempt: string;
  archives: Record<string, FileIdentity>;
  npm: Record<string, FileIdentity>;
  crates: Record<string, FileIdentity>;
}

function parseFile(raw: unknown, expected: string): FileIdentity {
  const data = object(raw, "file identity");
  requireThat(data.path === expected, `unexpected artifact path: ${String(data.path)}`);
  requireThat(typeof data.size === "number" && Number.isSafeInteger(data.size) && data.size > 0 && data.size <= MAX_FILE_BYTES, "invalid artifact size");
  requireThat(typeof data.sha256 === "string" && /^[a-f0-9]{64}$/.test(data.sha256), "invalid artifact digest");
  return { path: expected, size: data.size, sha256: data.sha256 };
}

function parseInventory(raw: unknown, names: readonly string[], path: (name: string) => string): Record<string, FileIdentity> {
  const entries = object(raw, "inventory");
  requireThat(sameNames(Object.keys(entries), names), "artifact inventory differs");
  return Object.fromEntries(names.map(name => [name, parseFile(entries[name], path(name))]));
}

export function parseManifest(raw: unknown): Manifest {
  const data = object(raw, "release manifest");
  requireThat(data.schema === 1 && typeof data.tag === "string", "unknown manifest schema");
  const { tag, version } = parseTag(data.tag);
  requireThat(data.version === version && typeof data.source === "string", "manifest version/source differs");
  const npm = parseInventory(data.npm, NPM, n => `${OUTPUT}/npm-tarballs/${npmTarballFile(n)}`);
  requireThat(Object.values(npm).reduce((sum, file) => sum + file.size, 0) <= MAX_NPM_ZIP_BYTES - 1024 * 1024,
    "tested npm ZIP would exceed verifier size contract");
  return {
    schema: 1,
    tag,
    version,
    source: parseSha(data.source),
    runId: positiveId(data.runId),
    stagingAttempt: positiveId(data.stagingAttempt),
    archives: parseInventory(data.archives, ARCHIVES, n => `${OUTPUT}/archives/${n}`),
    npm,
    crates: parseInventory(data.crates, CRATES, n => `${OUTPUT}/crates/${n}-${version}.crate`),
  };
}

export type RegistryResult = { kind: "absent" } | { kind: "present"; bytes: Uint8Array };
export type Decision = "publish" | "verified";

export function reconcileBytes(expected: FileIdentity, result: RegistryResult, hash: (bytes: Uint8Array) => string): Decision {
  if (result.kind === "absent") return "publish";
  requireThat(result.bytes.byteLength === expected.size && hash(result.bytes) === expected.sha256,
    `published artifact conflicts: ${expected.path}`);
  return "verified";
}

export function latestDecision(version: string, latest: unknown): "keep" | "advance" {
  if (latest === undefined) return "advance";
  requireThat(typeof latest === "string" && /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(latest), "invalid current latest");
  const left = version.split(".").map(Number);
  const right = latest.split(".").map(Number);
  const index = left.findIndex((n, i) => n !== right[i]);
  if (index < 0) return "keep";
  requireThat(left[index]! > right[index]!, "a later version already exists; never downgrade latest");
  return "advance";
}
