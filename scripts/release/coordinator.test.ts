import { describe, expect, test } from "bun:test";
import { parseOptions } from "./coordinator.ts";
import { checkEnvironment, remoteTag } from "./git.ts";
import { parseRuns } from "./runs.ts";
import { REPO } from "../../.github/scripts/release/model.ts";

const SHA = "1".repeat(40);

describe("release coordinator options and guards", () => {
  test("parses release options and validates vMAJOR.MINOR confirm tag", () => {
    expect(parseOptions(["--version", "0.11.0", "--plan"])).toEqual({
      version: "0.11.0",
      mode: "plan",
      confirm: undefined,
      retryFailed: false,
    });
    expect(parseOptions(["--version", "0.11.0", "--confirm", "v0.11"])).toEqual({
      version: "0.11.0",
      mode: "release",
      confirm: "v0.11",
      retryFailed: false,
    });
    expect(parseOptions(["--version", "0.11.0", "--resume", "--retry-failed", "--confirm", "v0.11"])).toEqual({
      version: "0.11.0",
      mode: "resume",
      confirm: "v0.11",
      retryFailed: true,
    });
    expect(() => parseOptions(["--version", "0.11.0", "--confirm", "v0.11.0"])).toThrow();
    expect(() => parseOptions(["--version", "0.11.0", "--plan", "--confirm", "v0.11"])).toThrow();
    expect(() => parseOptions(["--version", "0.11.0", "--retry-failed"])).toThrow();
  });

  test("validates GitHub release environment policy", () => {
    const env = {
      name: "release",
      protection_rules: [{ type: "branch_policy" }],
      deployment_branch_policy: { custom_branch_policies: true, protected_branches: false },
    };
    const policies = { branch_policies: [{ type: "tag", name: "v*" }] };
    expect(() => checkEnvironment(env, policies)).not.toThrow();
    expect(() => checkEnvironment({ ...env, name: "other" }, policies)).toThrow();
    expect(() => checkEnvironment(env, { branch_policies: [] })).toThrow();
  });

  test("resolves annotated remote tags and rejects lightweight tags", async () => {
    const annotated = async () => `${"2".repeat(40)}\trefs/tags/v0.11\n${SHA}\trefs/tags/v0.11^{}`;
    expect(await remoteTag(annotated, "v0.11")).toBe(SHA);
    expect(await remoteTag(async () => "", "v0.11")).toBeUndefined();
    await expect(remoteTag(async () => `${SHA}\trefs/tags/v0.11`, "v0.11")).rejects.toThrow(/annotated/);
  });

  test("parses GitHub Actions run payloads strictly", () => {
    const runs = parseRuns([{
      databaseId: 42,
      headSha: SHA,
      event: "push",
      status: "completed",
      conclusion: "success",
      url: `https://github.com/${REPO}/actions/runs/42`,
    }], SHA);
    expect(runs).toHaveLength(1);
    expect(runs[0]!.databaseId).toBe(42);
    expect(() => parseRuns([{
      databaseId: 42,
      headSha: SHA,
      event: "push",
      status: "completed",
      conclusion: "success",
      url: "https://github.com/other/repo/actions/runs/42",
    }], SHA)).toThrow();
  });
});
