import { describe, expect, test } from "bun:test";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import {
  ARCHIVES,
  CRATES,
  NPM,
  OUTPUT,
  PLATFORM_NPM,
  REPO,
  TARGETS,
  npmDistTagsUrl,
  npmTarballFile,
  npmTarballUrl,
  parseTag,
  parseVersion,
  tagForVersion,
} from "./release/model";
import { latestDecision, parseManifest, reconcileBytes } from "./release/manifest";
import { hash, integrity, requirePublisher } from "./release/io";
import { assertCredentialIsolation, credentialPaths } from "./release/credentials";
import { assertReleaseEnvironment, assertSourceCi } from "./release/environment";
import { gcAsset } from "./release/bootstrap";
import { publishCrates, publishGithub, publishNpm, reconcile, requireNpmOidc, type Providers } from "./release/publish";
import { checkVersions } from "./release/versions";

const ROOT = resolve(import.meta.dir, "../..");
const SHA = "a".repeat(40);
const DIGEST = "b".repeat(64);

function sampleManifest(version = "0.11.0", tag = "v0.11") {
  return parseManifest({
    schema: 1,
    tag,
    version,
    source: SHA,
    runId: "12345",
    stagingAttempt: "1",
    archives: Object.fromEntries(ARCHIVES.map(name => [name, { path: `${OUTPUT}/archives/${name}`, size: 12, sha256: DIGEST }])),
    npm: Object.fromEntries(NPM.map(name => [name, { path: `${OUTPUT}/npm-tarballs/${npmTarballFile(name)}`, size: 12, sha256: DIGEST }])),
    crates: Object.fromEntries(CRATES.map(name => [name, { path: `${OUTPUT}/crates/${name}-${version}.crate`, size: 12, sha256: DIGEST }])),
  });
}

describe("release model", () => {
  test("parses canonical semguard major.minor tags and X.Y.0 versions", () => {
    expect(parseVersion("0.11.0")).toBe("0.11.0");
    expect(parseTag("v0.11")).toEqual({ tag: "v0.11", version: "0.11.0" });
    expect(tagForVersion("0.11.0")).toBe("v0.11");
    expect(() => parseVersion("0.11.1")).toThrow();
    expect(() => parseTag("v0.11.0")).toThrow();
    expect(() => parseTag("0.11")).toThrow();
  });

  test("formats scoped and unscoped npm URLs and filenames", () => {
    expect(npmTarballFile("@leostera/semguard-darwin-arm64")).toBe("semguard-darwin-arm64.tgz");
    expect(npmTarballFile("semguard")).toBe("semguard.tgz");
    expect(npmTarballUrl("@leostera/semguard-darwin-arm64", "0.11.0"))
      .toBe("https://registry.npmjs.org/@leostera/semguard-darwin-arm64/-/semguard-darwin-arm64-0.11.0.tgz");
    expect(npmTarballUrl("semguard", "0.11.0"))
      .toBe("https://registry.npmjs.org/semguard/-/semguard-0.11.0.tgz");
    expect(npmDistTagsUrl("@leostera/semguard-darwin-arm64"))
      .toBe("https://registry.npmjs.org/-/package/%40leostera%2Fsemguard-darwin-arm64/dist-tags");
  });

  test("publishes platform npm packages before semguard", () => {
    const semguardIndex = NPM.indexOf("semguard");
    for (const plat of PLATFORM_NPM) {
      expect(NPM.indexOf(plat)).toBeLessThan(semguardIndex);
    }
    expect(Object.keys(TARGETS).length).toBe(5);
    expect(CRATES.length).toBe(14);
    expect(NPM.length).toBe(8);
    expect(ARCHIVES.length).toBe(11);
  });

  test("validates current workspace versions cleanly", () => {
    const cargo = Bun.TOML.parse(readFileSync(join(ROOT, "Cargo.toml"), "utf8"));
    const version = (cargo as { workspace: { package: { version: string } } }).workspace.package.version;
    expect(() => checkVersions(ROOT, version)).not.toThrow();
  });

  test("reconcileBytes and latestDecision enforce monotonicity and exact bytes", () => {
    const payload = new TextEncoder().encode("hello-world!");
    const file = { path: `${OUTPUT}/archives/SHA256SUMS.txt`, size: payload.byteLength, sha256: hash(payload) };
    expect(reconcileBytes(file, { kind: "absent" }, hash)).toBe("publish");
    expect(reconcileBytes(file, { kind: "present", bytes: payload }, hash)).toBe("verified");
    expect(() => reconcileBytes(file, { kind: "present", bytes: new TextEncoder().encode("different!!!") }, hash)).toThrow();

    expect(latestDecision("0.11.0", undefined)).toBe("advance");
    expect(latestDecision("0.11.0", "0.10.0")).toBe("advance");
    expect(latestDecision("0.11.0", "0.11.0")).toBe("keep");
    expect(() => latestDecision("0.10.0", "0.11.0")).toThrow();
  });
});

describe("environment, credentials, and bootstrap guards", () => {
  test("accepts only tag-only v* release environment", () => {
    const env = {
      name: "release",
      protection_rules: [{ type: "branch_policy" }],
      deployment_branch_policy: { protected_branches: false, custom_branch_policies: true },
    };
    const policies = { total_count: 1, branch_policies: [{ type: "tag", name: "v*" }] };
    expect(() => assertReleaseEnvironment(env, policies)).not.toThrow();
    expect(() => assertReleaseEnvironment(env, { total_count: 1, branch_policies: [{ type: "branch", name: "main" }] })).toThrow();
    expect(() => assertReleaseEnvironment(env, { total_count: 0, branch_policies: [] })).toThrow();
  });

  test("requires completed successful main push CI run", () => {
    const ok = {
      workflow_runs: [{
        head_sha: SHA,
        head_branch: "main",
        event: "push",
        path: ".github/workflows/ci.yml",
        status: "completed",
        conclusion: "success",
        repository: { full_name: REPO },
        head_repository: { full_name: REPO },
      }],
    };
    expect(() => assertSourceCi(ok, SHA)).not.toThrow();
    expect(() => assertSourceCi({ workflow_runs: [] }, SHA)).toThrow();
  });

  test("enforces credential isolation and OIDC publisher identity", () => {
    const temp = mkdtempSync(join(tmpdir(), "semguard-cred-"));
    try {
      const paths = credentialPaths(temp);
      mkdirSync(paths.cargo, { recursive: true });
      writeFileSync(paths.npmUser, "registry=https://registry.npmjs.org/\n");
      writeFileSync(paths.npmGlobal, "# No global credential fallback.\n");
      const env = {
        RUNNER_TEMP: temp,
        CARGO_HOME: paths.cargo,
        NPM_CONFIG_USERCONFIG: paths.npmUser,
        NPM_CONFIG_GLOBALCONFIG: paths.npmGlobal,
      };
      expect(() => assertCredentialIsolation(env)).not.toThrow();
      expect(() => assertCredentialIsolation({ ...env, NPM_TOKEN: "secret" })).toThrow();
      expect(() => requireNpmOidc({ ACTIONS_ID_TOKEN_REQUEST_TOKEN: "t", ACTIONS_ID_TOKEN_REQUEST_URL: "https://x" })).not.toThrow();
      expect(() => requireNpmOidc({ NPM_TOKEN: "legacy" })).toThrow();
    } finally {
      rmSync(temp, { recursive: true, force: true });
    }

    const manifest = sampleManifest();
    expect(() => requirePublisher(manifest, {
      GITHUB_ACTIONS: "true",
      GITHUB_REPOSITORY: REPO,
      GITHUB_EVENT_NAME: "push",
      GITHUB_REF: "refs/tags/v0.11",
      GITHUB_SHA: SHA,
      GITHUB_RUN_ID: "12345",
    })).not.toThrow();
    expect(() => requirePublisher(manifest, { GITHUB_ACTIONS: "true", GITHUB_REPOSITORY: "other/repo" })).toThrow();
  });

  test("pins cargo-gc assets for all five runner platforms", () => {
    expect(gcAsset("darwin", "arm64").target).toBe("aarch64-apple-darwin");
    expect(gcAsset("linux", "x64").target).toBe("x86_64-unknown-linux-gnu");
    expect(() => gcAsset("freebsd", "x64")).toThrow();
  });
});

describe("reconcile and publish channels", () => {
  test("reconcile checks all crates, npm packages, and GitHub release before mutating", async () => {
    const manifest = sampleManifest();
    const calls: string[] = [];
    const io: Providers = {
      env: {},
      sleep: async () => {},
      run: async () => ({ exitCode: 0, stdout: "" }),
      read: async (url, missing) => {
        calls.push(url);
        if (url.includes("/crates/") && url.endsWith(`/${manifest.version}`)) return null;
        if (url.includes("crates.io/api/v1/crates/")) return new TextEncoder().encode(JSON.stringify({ crate: { name: "x" } }));
        if (url.includes("registry.npmjs.org") && url.includes("dist-tags")) {
          return new TextEncoder().encode(JSON.stringify({ latest: "0.8.0" }));
        }
        if (url.includes("registry.npmjs.org")) return null;
        if (url.endsWith("/releases/latest")) return new TextEncoder().encode(JSON.stringify({ tag_name: "v0.10" }));
        if (url.includes("/releases?per_page=100")) return new TextEncoder().encode(JSON.stringify([]));
        if (missing) return null;
        throw new Error(`unexpected URL: ${url}`);
      },
    };
    const result = await reconcile(manifest, ROOT, io);
    expect(Object.values(result.crates).every(v => v === "publish")).toBe(true);
    expect(Object.values(result.npm).every(v => v === "publish")).toBe(true);
    expect(result.githubAssets).toEqual([]);
    expect(calls.some(u => u.includes("%40leostera%2Fsemguard-darwin-arm64/dist-tags"))).toBe(true);
  });

  test("publishNpm publishes missing packages in order with OIDC and verifies latest", async () => {
    const temp = mkdtempSync(join(tmpdir(), "semguard-npm-"));
    try {
      mkdirSync(join(temp, OUTPUT, "npm-tarballs"), { recursive: true });
      const payloads = new Map<string, Uint8Array>();
      for (const name of NPM) {
        const bytes = new TextEncoder().encode(`tarball-${name}`);
        payloads.set(name, bytes);
        writeFileSync(join(temp, OUTPUT, "npm-tarballs", npmTarballFile(name)), bytes);
      }
      const manifest = parseManifest({
        schema: 1,
        tag: "v0.11",
        version: "0.11.0",
        source: SHA,
        runId: "12345",
        stagingAttempt: "1",
        archives: Object.fromEntries(ARCHIVES.map(name => [name, { path: `${OUTPUT}/archives/${name}`, size: 12, sha256: DIGEST }])),
        npm: Object.fromEntries(NPM.map(name => {
          const bytes = payloads.get(name)!;
          return [name, { path: `${OUTPUT}/npm-tarballs/${npmTarballFile(name)}`, size: bytes.byteLength, sha256: hash(bytes) }];
        })),
        crates: Object.fromEntries(CRATES.map(name => [name, { path: `${OUTPUT}/crates/${name}-0.11.0.crate`, size: 12, sha256: DIGEST }])),
      });
      const published = new Set<string>();
      const tarballReads = new Map<string, number>();
      const commands: string[][] = [];
      const io: Providers = {
        env: { ACTIONS_ID_TOKEN_REQUEST_TOKEN: "tok", ACTIONS_ID_TOKEN_REQUEST_URL: "https://oidc" },
        sleep: async () => {},
        run: async argv => {
          commands.push(argv);
          if (argv[0] === "npm" && argv[1] === "--version") return { exitCode: 0, stdout: "11.21.0" };
          if (argv[0] === "npm" && argv[1] === "publish") {
            const match = NPM.find(n => manifest.npm[n]!.path === argv[2]);
            if (match) published.add(match);
          }
          return { exitCode: 0, stdout: "" };
        },
        read: async (url, missing) => {
          for (const name of NPM) {
            if (url === npmDistTagsUrl(name)) {
              return new TextEncoder().encode(JSON.stringify({ latest: published.has(name) ? "0.11.0" : "0.8.0" }));
            }
            if (url === `https://registry.npmjs.org/${name}/0.11.0`) {
              if (!published.has(name)) return null;
              return new TextEncoder().encode(JSON.stringify({
                name,
                version: "0.11.0",
                dist: { tarball: npmTarballUrl(name, "0.11.0"), integrity: integrity(payloads.get(name)!) },
              }));
            }
            if (url === npmTarballUrl(name, "0.11.0")) {
              // Simulate npm serving version metadata before the tarball CDN propagates.
              const count = (tarballReads.get(name) ?? 0) + 1;
              tarballReads.set(name, count);
              if (count === 1 && missing) return null;
              return payloads.get(name)!;
            }
          }
          return null;
        },
      };
      await publishNpm(manifest, temp, io);
      const publishCmds = commands.filter(c => c[0] === "npm" && c[1] === "publish").map(c => c[2]);
      expect(publishCmds).toEqual(NPM.map(n => manifest.npm[n]!.path));
    } finally {
      rmSync(temp, { recursive: true, force: true });
    }
  });

  test("publishGithub creates a complete draft before flipping draft=false", async () => {
    const manifest = sampleManifest();
    let stage: "none" | "draft" | "published" = "none";
    const assetBytes = new TextEncoder().encode("x".repeat(12));
    const fixedManifest = parseManifest({
      ...manifest,
      archives: Object.fromEntries(ARCHIVES.map(name => [name, { path: `${OUTPUT}/archives/${name}`, size: assetBytes.byteLength, sha256: hash(assetBytes) }])),
    });
    const commands: string[][] = [];
    const io: Providers = {
      env: { GH_TOKEN: "ghs_test" },
      sleep: async () => {},
      run: async argv => {
        commands.push(argv);
        if (argv[2] === "create") stage = "draft";
        if (argv[2] === "edit") stage = "published";
        return { exitCode: 0, stdout: "" };
      },
      read: async (url) => {
        if (url.includes("/releases?per_page=100")) {
          if (stage === "none") return new TextEncoder().encode("[]");
          return new TextEncoder().encode(JSON.stringify([{
            id: 42,
            tag_name: "v0.11",
            draft: stage === "draft",
            prerelease: false,
            assets: ARCHIVES.map(name => ({
              name,
              state: "uploaded",
              size: assetBytes.byteLength,
              digest: `sha256:${hash(assetBytes)}`,
              browser_download_url: `https://github.com/${REPO}/releases/download/v0.11/${name}`,
            })),
          }]));
        }
        return assetBytes;
      },
    };
    await publishGithub(fixedManifest, io);
    expect(commands.map(c => c.slice(0, 3))).toEqual([
      ["gh", "release", "create"],
      ["gh", "release", "edit"],
    ]);
    expect(commands[0]).toContain("--draft");
    expect(commands[1]).toContain("--draft=false");
  });

  test("publishCrates skips work when all crates are already verified", async () => {
    const bytes = new TextEncoder().encode("crate-bytes!");
    const manifest = parseManifest({
      schema: 1,
      tag: "v0.11",
      version: "0.11.0",
      source: SHA,
      runId: "12345",
      stagingAttempt: "1",
      archives: Object.fromEntries(ARCHIVES.map(name => [name, { path: `${OUTPUT}/archives/${name}`, size: 12, sha256: DIGEST }])),
      npm: Object.fromEntries(NPM.map(name => [name, { path: `${OUTPUT}/npm-tarballs/${npmTarballFile(name)}`, size: 12, sha256: DIGEST }])),
      crates: Object.fromEntries(CRATES.map(name => [name, { path: `${OUTPUT}/crates/${name}-0.11.0.crate`, size: bytes.byteLength, sha256: hash(bytes) }])),
    });
    let ran = false;
    const io: Providers = {
      env: {},
      sleep: async () => {},
      run: async () => {
        ran = true;
        return { exitCode: 0, stdout: "" };
      },
      read: async (url) => {
        if (url.includes("crates.io/api/v1/crates/")) {
          const name = url.split("/crates/")[1]!.split("/")[0]!;
          return new TextEncoder().encode(JSON.stringify({
            version: { crate: name, num: "0.11.0", yanked: false, checksum: hash(bytes) },
          }));
        }
        return bytes;
      },
    };
    await publishCrates(manifest, io);
    expect(ran).toBe(false);
  });
});
