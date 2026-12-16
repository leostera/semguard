#!/usr/bin/env bun
import { resolve } from "node:path";
import { execute, HELP, parseOptions } from "./release/coordinator.ts";
import { runner } from "./release/git.ts";

export async function main(args = process.argv.slice(2)): Promise<void> {
  if (args.length === 1 && args[0] === "--help") {
    console.log(HELP);
    return;
  }
  const options = parseOptions(args);
  const root = resolve(import.meta.dir, "..");
  await execute(root, runner(root), options);
}

if (import.meta.main) {
  main().catch(error => {
    console.error(`release: ${error instanceof Error ? error.message : String(error)}`);
    console.error("Stopped without rollback. Preserve the checkout and inspect before retrying.");
    process.exitCode = 1;
  });
}
