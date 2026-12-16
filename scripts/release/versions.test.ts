import { describe, expect, test } from "bun:test";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { CRATES } from "../../.github/scripts/release/model.ts";
import { checkVersions } from "../../.github/scripts/release/versions.ts";
import { applyEdits } from "./coordinator.ts";
import { currentVersion, ManualPromotionRequired, planVersionEdits } from "./versions.ts";

const ROOT = resolve(import.meta.dir, "../..");

function copyReleaseFixture(root: string): string {
  const copy = mkdtempSync(join(tmpdir(), "semguard-versions-"));
  const paths = [
    "Cargo.toml",
    "Cargo.lock",
    "CITATION.cff",
    "README.md",
    "npm/semguard/package.json",
    "packages/opencode-semguard/package.json",
    "packages/opencode-semguard/package-lock.json",
    "packages/pi-semguard/package.json",
    "packages/pi-semguard/package-lock.json",
    "packages/claude-semguard/.claude-plugin/plugin.json",
    "packages/codex-semguard/.codex-plugin/plugin.json",
    "sites/semguard.leostera.dev/wasm/Cargo.toml",
    "sites/semguard.leostera.dev/wasm/Cargo.lock",
    "sites/semguard.leostera.dev/src/changelog/index.ts",
    "sites/semguard.leostera.dev/src/changelog/posts/v0.11.ts",
    "sites/semguard.leostera.dev/public/og/v0.11.png",
    ...CRATES.map(name => `crates/${name}/Cargo.toml`),
  ];
  for (const rel of paths) {
    mkdirSync(dirname(join(copy, rel)), { recursive: true });
    cpSync(join(root, rel), join(copy, rel));
  }
  return copy;
}

describe("release version planner", () => {
  test("plans and applies complete version bump cleanly and passes checkVersions", () => {
    const fixture = copyReleaseFixture(ROOT);
    try {
      const from = currentVersion(fixture);
      const next = from === "0.10.0" ? "0.11.0" : from;
      const edits = planVersionEdits(fixture, next, "2026-12-16");
      if (from === "0.10.0") {
        expect(edits.map(e => e.path)).toEqual([
          "CITATION.cff",
          "Cargo.lock",
          "Cargo.toml",
          "README.md",
          "npm/semguard/package.json",
          "packages/claude-semguard/.claude-plugin/plugin.json",
          "packages/codex-semguard/.codex-plugin/plugin.json",
          "packages/opencode-semguard/package-lock.json",
          "packages/opencode-semguard/package.json",
          "packages/pi-semguard/package-lock.json",
          "packages/pi-semguard/package.json",
          "sites/semguard.leostera.dev/wasm/Cargo.lock",
          "sites/semguard.leostera.dev/wasm/Cargo.toml",
        ]);
        applyEdits(fixture, edits);
        expect(() => checkVersions(fixture, "0.11.0")).not.toThrow();
        expect(readFileSync(join(fixture, "README.md"), "utf8")).toContain("leostera/semguard@v0.11");
        expect(readFileSync(join(fixture, "CITATION.cff"), "utf8")).toContain('date-released: "2026-12-16"');
        // Patched datafox stays at 0.9.0 in wasm/Cargo.lock.
        expect(readFileSync(join(fixture, "sites/semguard.leostera.dev/wasm/Cargo.lock"), "utf8")).toContain('name = "datafox"\nversion = "0.9.0"');
      } else {
        expect(() => checkVersions(fixture, from)).not.toThrow();
      }
    } finally {
      rmSync(fixture, { recursive: true, force: true });
    }
  });

  test("requires changelog post and OG image before planning a new version", () => {
    const fixture = copyReleaseFixture(ROOT);
    try {
      expect(() => planVersionEdits(fixture, "0.99.0", "2026-12-16")).toThrow(ManualPromotionRequired);
    } finally {
      rmSync(fixture, { recursive: true, force: true });
    }
  });

  test("refuses CAS apply if a file changed concurrently", () => {
    const fixture = copyReleaseFixture(ROOT);
    try {
      const from = currentVersion(fixture);
      if (from !== "0.10.0") return;
      const edits = planVersionEdits(fixture, "0.11.0", "2026-12-16");
      writeFileSync(join(fixture, "CITATION.cff"), readFileSync(join(fixture, "CITATION.cff"), "utf8") + "\n");
      expect(() => applyEdits(fixture, edits)).toThrow(/source changed/);
    } finally {
      rmSync(fixture, { recursive: true, force: true });
    }
  });
});
