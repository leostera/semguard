#!/usr/bin/env bun
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  ARCHIVES,
  ARCHIVE_FILES,
  CRATES,
  MAX_FILE_BYTES,
  NPM,
  OUTPUT,
  PLATFORM_NPM,
  TARGETS,
  archiveName,
  npmTarballFile,
  object,
  parseSha,
  parseTag,
  parseVersion,
  positiveId,
  requireThat,
  sameNames,
} from "./release/model";
import { parseManifest, type Manifest } from "./release/manifest";
import {
  hash,
  identity,
  localFile,
  requirePublisher,
  run,
  sourceGuard,
  tarMember,
  verifyCargoPackages,
  verifyFiles,
} from "./release/io";
import { publishCrates, publishGithub, publishNpm, reconcile } from "./release/publish";
import { bootstrapGc } from "./release/bootstrap";
import { checkReleaseEnvironment, checkSourceCi } from "./release/environment";
import { assertCredentialIsolation, isolateCredentials } from "./release/credentials";
import { checkVersions } from "./release/versions";

function options(args: string[]): Map<string, string> {
  const values = new Map<string, string>();
  for (let i = 0; i < args.length; i += 2) {
    const key = args[i];
    const value = args[i + 1];
    requireThat(
      key !== undefined && key.startsWith("--") && value !== undefined && !value.startsWith("--") && !values.has(key),
      "invalid/duplicate CLI option",
    );
    requireThat(
      ["--version", "--tag", "--source", "--manifest", "--out", "--channel", "--binary"].includes(key),
      `unknown option ${key}`,
    );
    values.set(key, value);
  }
  return values;
}

function argument(values: Map<string, string>, key: string): string {
  const value = values.get(key);
  requireThat(value !== undefined, `missing ${key}`);
  return value;
}

export async function preflight(tag: string, source: string): Promise<void> {
  const { version } = parseTag(tag);
  parseSha(source);
  checkVersions(process.cwd(), version);
  await run(["git", "fetch", "--no-tags", "origin", "refs/heads/main:refs/remotes/origin/main"]);
  await sourceGuard(tag, source);
  await checkReleaseEnvironment(tag);
  await checkSourceCi(source);
}

async function zipMember(path: string, member: string): Promise<Uint8Array> {
  const proc = Bun.spawn(["unzip", "-p", path, member], { stdout: "pipe", stderr: "inherit" });
  const [code, bytes] = await Promise.all([proc.exited, new Response(proc.stdout).arrayBuffer()]);
  requireThat(code === 0 && bytes.byteLength > 0 && bytes.byteLength <= MAX_FILE_BYTES, "invalid Windows archive");
  return new Uint8Array(bytes);
}

async function inspectPayloads(root: string, manifest: Manifest): Promise<void> {
  const sums = ARCHIVE_FILES
    .map(name => `${manifest.archives[name]!.sha256}  ${name}`)
    .sort()
    .join("\n") + "\n";
  requireThat(readFileSync(join(root, manifest.archives["SHA256SUMS.txt"]!.path), "utf8") === sums, "checksum inventory differs");

  for (const name of ARCHIVE_FILES) {
    const sidecar = readFileSync(join(root, manifest.archives[`${name}.sha256`]!.path), "utf8");
    requireThat(sidecar === `${manifest.archives[name]!.sha256}  ${name}\n`, `sidecar checksum differs: ${name}`);
  }

  for (const name of NPM) {
    const bytes = localFile(root, manifest.npm[name]!.path);
    const pkg = object(JSON.parse(new TextDecoder().decode(await tarMember(bytes, "package/package.json"))), "packed npm manifest");
    requireThat(pkg.name === name && pkg.version === manifest.version, `packed npm version differs: ${name}`);
    if (name === "semguard") {
      const opt = object(pkg.optionalDependencies, "packed optionalDependencies");
      requireThat(sameNames(Object.keys(opt), PLATFORM_NPM), "packed optionalDependencies inventory differs");
      for (const plat of PLATFORM_NPM) {
        requireThat(opt[plat] === manifest.version, `packed optionalDependency version differs: ${plat}`);
      }
    }
  }

  for (const [target, spec] of Object.entries(TARGETS)) {
    const archiveFile = archiveName(target);
    const archivePath = manifest.archives[archiveFile]!.path;
    const memberPath = `semguard-${target}/${spec.bin}`;
    const native = target.includes("windows")
      ? await zipMember(join(root, archivePath), memberPath)
      : await tarMember(localFile(root, archivePath), memberPath);
    requireThat(native.byteLength > 0 && native.byteLength <= MAX_FILE_BYTES, "native binary exceeds verifier size contract");
    const npmBinary = await tarMember(localFile(root, manifest.npm[spec.pkg]!.path), `package/bin/${spec.bin}`);
    requireThat(hash(npmBinary) === hash(native), `platform npm/archive binary differs: ${target}`);
  }

  for (const name of CRATES) {
    const bytes = localFile(root, manifest.crates[name]!.path);
    const prefix = `${name}-${manifest.version}`;
    const info = object(JSON.parse(new TextDecoder().decode(await tarMember(bytes, `${prefix}/.cargo_vcs_info.json`))), "crate VCS");
    const git = object(info.git, "crate git identity");
    requireThat(git.sha1 === manifest.source && (git.dirty === undefined || git.dirty === false), `crate source differs: ${name}`);
    const doc = object(Bun.TOML.parse(new TextDecoder().decode(await tarMember(bytes, `${prefix}/Cargo.toml`))), "packaged Cargo.toml");
    const pkg = object(doc.package, "packaged crate");
    requireThat(pkg.name === name && pkg.version === manifest.version, `packaged crate identity differs: ${name}`);
  }
}

export async function createManifest(root: string, tag: string, source: string, runId: string, attempt: string): Promise<Manifest> {
  const { version } = parseTag(tag);
  parseSha(source);
  mkdirSync(join(root, OUTPUT, "crates"), { recursive: true });
  for (const name of CRATES) {
    copyFileSync(join(root, "target/package", `${name}-${version}.crate`), join(root, OUTPUT, "crates", `${name}-${version}.crate`));
  }
  const files = Object.fromEntries(
    ARCHIVE_FILES.map(name => [name, identity(root, `${OUTPUT}/archives/${name}`)]),
  );
  for (const [name, file] of Object.entries(files)) {
    writeFileSync(join(root, OUTPUT, `archives/${name}.sha256`), `${file.sha256}  ${name}\n`, { flag: "wx" });
  }
  const sums = Object.entries(files)
    .map(([name, file]) => `${file.sha256}  ${name}`)
    .sort()
    .join("\n") + "\n";
  writeFileSync(join(root, OUTPUT, "archives/SHA256SUMS.txt"), sums, { flag: "wx" });
  const manifest = parseManifest({
    schema: 1,
    tag,
    version,
    source,
    runId: positiveId(runId),
    stagingAttempt: positiveId(attempt),
    archives: Object.fromEntries(ARCHIVES.map(n => [n, identity(root, `${OUTPUT}/archives/${n}`)])),
    npm: Object.fromEntries(NPM.map(n => [n, identity(root, `${OUTPUT}/npm-tarballs/${npmTarballFile(n)}`)])),
    crates: Object.fromEntries(CRATES.map(n => [n, identity(root, `${OUTPUT}/crates/${n}-${version}.crate`)])),
  });
  await inspectPayloads(root, manifest);
  return manifest;
}

async function main(): Promise<void> {
  const [command, ...args] = Bun.argv.slice(2);
  const opts = options(args);
  const root = process.cwd();
  if (command === "isolate-credentials") {
    isolateCredentials();
  } else if (command === "bootstrap-gc") {
    await bootstrapGc();
  } else if (command === "check-versions") {
    checkVersions(root, parseVersion(argument(opts, "--version")));
  } else if (command === "preflight") {
    await preflight(argument(opts, "--tag"), argument(opts, "--source"));
  } else if (command === "binary-version") {
    const expected = parseVersion(argument(opts, "--version"));
    const actual = await run([argument(opts, "--binary"), "--version"]);
    requireThat(actual.stdout === `semguard ${expected}`, `compiled binary version differs from tag/source: got ${actual.stdout}`);
  } else if (command === "manifest") {
    const tag = argument(opts, "--tag");
    const source = argument(opts, "--source");
    await preflight(tag, source);
    const manifest = await createManifest(root, tag, source, Bun.env.GITHUB_RUN_ID ?? "", Bun.env.GITHUB_RUN_ATTEMPT ?? "");
    writeFileSync(argument(opts, "--out"), JSON.stringify(manifest, null, 2) + "\n", { flag: "wx" });
  } else if (command === "cargo-packages") {
    const manifest = parseManifest(JSON.parse(readFileSync(argument(opts, "--manifest"), "utf8")));
    verifyCargoPackages(root, manifest);
  } else if (command === "reconcile" || command === "apply") {
    const manifest = parseManifest(JSON.parse(readFileSync(argument(opts, "--manifest"), "utf8")));
    requirePublisher(manifest, Bun.env);
    assertCredentialIsolation(Bun.env);
    await preflight(manifest.tag, manifest.source);
    verifyFiles(root, manifest);
    await inspectPayloads(root, manifest);
    console.log(JSON.stringify(await reconcile(manifest, root), null, 2));
    if (command === "apply") {
      const channel = argument(opts, "--channel");
      if (channel === "crates") await publishCrates(manifest);
      else if (channel === "npm") await publishNpm(manifest, root);
      else if (channel === "github") await publishGithub(manifest);
      else throw new Error("unknown publication channel; expected crates|npm|github");
    }
  } else {
    throw new Error("expected isolate-credentials|bootstrap-gc|check-versions|preflight|binary-version|manifest|cargo-packages|reconcile|apply");
  }
}

if (import.meta.main) {
  main().catch(error => {
    console.error(error instanceof Error ? error.message : "release CI failed");
    process.exitCode = 1;
  });
}
