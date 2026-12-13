# bench

The question: how long does `semguard check`, the operation pi-semguard runs twice
per agent run, take on a large workspace, in its own process and through
`semguard server` (RFD0002)?

The target: a cached check of a large workspace in about 200 ms of wall time,
so checking a run costs less than the model's first token.

## What a run measures

`run.ts` runs `semguard check --format json` as a process, the way pi-semguard
does, on each target and in each scenario, several times:

| scenario | the state of the check |
|---|---|
| `cold` | an empty `SEMGUARD_HOME`: every file is parsed |
| `no-cache` | `--no-cache`: every file is parsed, nothing kept (TypeScript facts in memory, not the fact database) |
| `cached` | the warm cache and an unchanged tree: every file is a stat hit |
| `worktree` | a copy of the tree at a new path: no stat index, every file's content cached |
| `edit` | one line appended to one file: one file parsed |
| `server-cached` | through a warm server, the tree unchanged: a reused report |
| `server-edit` | through a warm server, asked at once after an edit: the request checks |
| `server-settled` | through a warm server, asked once the server has checked the edit itself |

Server scenarios start a server in a fresh home before the point and stop it
after, recording its RSS; the others run with `SEMGUARD_SERVER=off`. For a
reused report, the stage timings are those of the check that computed it.

Before each point it runs one unmeasured check into a fresh cache. It
records the wall time (`process.hrtime` around the process), max RSS (from
`/usr/bin/time`), semguard's own stage timings, the file counts and a digest
of the violations, which must not change between scenarios of one tree.

The targets are semguard itself, ripgrep and rust-analyzer, each pinned to a
revision in `run.ts`. Targets without an `semguard.toml` get one that points at
`bench/rules`. For TypeScript (RFD0004) there are two of Cloudflare's
repositories, which aren't public: `artifacts` (2,300 files) and `stratus`
(36,000). They're measured from APFS copies at `/tmp/ts-targets/<name>`, at
the revision `run.ts` pins, with an `semguard.toml` naming `bench/rules-ts`;
where there's no copy they're skipped.

## Run it

```sh
cargo build --release
node bench/run.ts --label baseline             # every target and scenario, 5 runs each
node bench/run.ts --target rust-analyzer --scenario cached --runs 10
node bench/report.ts bench/results/<run>.json  # tables from the data
```

The first run clones the targets into `bench/.targets/`. Results go to
`bench/results/<time>-<label>.json` after every point.

## Two builds, in turns

`turns.py` compares two builds of semguard on one project per language, the way an
agent's turn runs them: whether they find the same violations, a cold check, a
check through a warm server asked right after an edit, the same after a turn
that adds a function (RFD0021), and a reused report (RFD0019). Both builds run every point in turn, so the machine's drift lands
on both, each on its own copy of the project with its own server.

```sh
python3 bench/turns.py --base <semguard> --new target/release/semguard --targets <dir> --label L
```

`<dir>` has a checkout of each target `turns.py` names, with the `semguard.toml`
`semguard init` writes for it: what a project that adopts semguard checks. Django is the large one: 3,052 files, where whatever a turn does
for every file shows. Results, every sample and its provenance, go to
`bench/results/<time>-<label>.json`.

`turns.py` reads each server's resident memory once, after its turns, and a
server's resident memory after the same turns spreads by a hundred MiB or more
on Django. `memory.py` asks each build's server for the same turns, a few
rounds in turn, and records its physical footprint at its peak (`vmmap`):

```sh
python3 bench/memory.py --builds <semguard>,<semguard> --target <dir>/django --edit django/utils/text.py --rounds 5 --label L
```

`stages.py` shows where one build's edit turn goes, on the same projects: the
median of each stage of the report's `stages_ms`, over turns that each append a
comment to the file `turns.py` edits, through a warm server.

```sh
python3 bench/stages.py --semguard target/release/semguard --targets <dir> --label L
```

## Against the incumbents

`defects.ts` asks how long after an edit each tool reports the defect the edit
introduced, and whether it does at all: semguard and each language's linters
(Clippy, ESLint, oxlint, Biome, SwiftLint, Ruff), on pinned open-source
projects, warm and cold. `defects-report.ts` turns its results into the
README's and the site's tables.

```sh
(cd bench/defects && bun install --frozen-lockfile)   # the linters, pinned
node bench/defects.ts --target django --runs 7 --label mac-studio-django
node bench/defects-report.ts bench/results/<run>-defects-*.json \
  --site sites/semguard.leostera.dev/src/benchmark.ts --readme README.md
```

Each target is installed the way its own docs say, as a contributor would:
the harness runs the install command `defects.ts` gives it. zod's
CONTRIBUTING.md asks for Nub 0.8.3, and its `postinstall` runs `nub` too, so
Nub must be on `PATH`, not only named by `NUB`. Ruff is `RUFF`, else `ruff`
on `PATH`. Public numbers come from one machine's runs of every target at one
commit, the Mac Studio's.

RFD0016 also holds each rule a language's incumbent has to that tool's
findings on real projects: `incumbents/` has each incumbent's setup and the
scripts that compare findings by file and line. Clippy's are in RFD0017;
every other incumbent's go through `compare.py`, with a map from each rule to
the incumbent's codes for the same check (`bash-shellcheck.txt`,
`sql-squawk.txt`, `sql-sqlfluff.txt`, `yaml-zizmor.txt`,
`yaml-actionlint.txt`, `yaml-yamllint.txt`, `yaml-kubelinter.txt`,
`make-checkmake.txt`, `toml-taplo.txt`, `toml-cargo-deny.txt`,
`json-biome.txt`), and results in `results/*-bash-shellcheck.json`,
`results/*-sql-squawk-sqlfluff.json`,
`results/*-yaml-zizmor-actionlint-yamllint-kubelinter.json`,
`results/*-make-checkmake.json`, `results/*-toml-taplo-cargo-deny.json` and
`results/*-json-biome.json`. `measure.py <make|toml|json>` makes the last
three: it checks each project out at its revision under
`~/.cache/semguard-rfd16`, runs semguard and each incumbent as the project
would, times both by wall clock and CPU time, and compares them.

## Mega-scale memory & latency budgets

`scale.ts` runs `semguard check --format json` with shipped language packs against
very large pinned open-source repositories (`linux` v6.14 ~60k C/H files, `vscode`
1.99.0 ~5.7k TypeScript files, `rust-analyzer` ~1k Rust files, `cpython` v3.13.3 ~3k
Python + C files) across `cold`, `cached`, `edit`, `server-cached`, and `server-edit`.
Each target defines explicit peak RSS and latency ceilings so regressions or OOMs fail
loudly with `--enforce`:

```sh
cargo gc build --release -p semguard
node bench/scale.ts --list
node bench/scale.ts --target rust-analyzer --target cpython --target vscode --enforce
node bench/scale.ts --target linux --enforce
```

## Caveats

These are local numbers from one laptop: they say what one person's check
costs, not what a CI machine's does. A scenario's runs are sequential and
share the page cache, so `cold` is a cold semguard cache, not a cold disk.
