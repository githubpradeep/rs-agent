# Experimental goal-driven swarm

Give `rs-agent-swarm` a coding goal, the project files it may copy, and a Bash
check that defines success. By default it decides what to investigate and edit
without worker briefs. It copies the selected files as they exist on disk,
including uncommitted edits, and runs workers and checks in separate Unkernel
guests. A passing patch goes to stdout; progress and check output go to stderr.
The runner never applies a patch to the checkout.

## Web access is a worker capability

Add `--web --evidence NEW_FILE.json` to a swarm goal to let workers search and
fetch public pages. It works with or without project files. The coordinator
owns the web client, cache, shared `--web-requests` limit, and dated source
excerpts. Workers can follow leads, but search results aren't evidence until
the page is fetched. Unkernel guests still have no network; tool calls go
through the coordinator.

With `OPENROUTER_API_KEY` and `MODEL` set, also set `EXA_API_KEY` or save
`exa = "your-key"` under `[api_keys]` in `~/.rs-agent/secrets.toml`:

```sh
cargo run --bin rs-agent-swarm -- --model "$MODEL" --web \
  --prompt "Explore AI startup ideas in India" \
  --accept "Give concrete ideas with a buyer, a problem, and a cheap demand test" \
  --evidence india-ai-evidence.json > india-ai-report.md
```

Without project files, workers use the same model runtime and request budget
without booting a guest. The coordinator assembles their work and asks a
separate model call to judge the answer against the original prompt and any
`--accept` requirements and checks whether cited excerpts support the claims.
The coordinator checks that inline source IDs exist. Missing work, failed checks, and malformed
replies feed a new wave, up to three waves within `--requests`. A rejected
run saves its partial candidate, sources, and missing requirements and exits
nonzero without emitting an accepted report. Cancellation and the outer
deadline can still interrupt the run before an evidence file is saved.

For **web-backed startup or market opportunity goals**, the first wave discovers
leads, not recommendations. The coordinator assigns a fresh investigator to
try to disprove each selected opening. `--attempts` limits the leads selected;
`--concurrency` limits active workers, not the size of the investigation queue.
Open questions can trigger another assignment. Killed leads are not promoted
by a later summarizer.

A survivor needs quoted buyer/workaround evidence and evidence about a named
alternative from distinct hosts, a reason the buyer would switch, and a cheap
demand test. Both quotes must match pages read by an investigator for that lead.
A supported rejection needs actual counterevidence. An unsupported idea stays
unverified, and if all leads lack evidence the run exits incomplete, not
“there is no market.” The evidence JSON records the leads, worker assignments,
reads, dispositions and remaining request budget. Model judgment still matters:
different hosts need not be independent, and a quote is not proof of demand.

When project files are supplied, the Bash acceptance script remains the
authority. Web fetching supports public HTML and text, not browser-rendered
pages or logged-in sessions. Do not include private information in search
queries. Model-based acceptance is not a proof of accuracy.

Test answer recovery without API keys:

```sh
cargo build --bin rs-agent-swarm
python3 scripts/test-swarm-answer.py target/debug/rs-agent-swarm
python3 scripts/test-swarm-diligence.py target/debug/rs-agent-swarm
```

## Prepare and run

From a source checkout, with stable Rust, Node 24+ with JSPI, and npm:

```sh
npm ci --prefix swarm --ignore-scripts --no-audit --no-fund
cargo build --bin rs-agent-swarm
runtime="$(mktemp -d)"
node swarm/prepare.mjs "$runtime/assets"
distro="$runtime/assets/v0.3.0-261202-b033dc7/debian.erofs"
python="$runtime/assets/python.tar"
```

Preparation downloads the SDK's pinned ARM64 Debian image and a checksum-pinned
ARM64 Python distribution. Reuse those files for subsequent runs. The helper
files and installed SDK must stay in the source checkout where the binary was
built. No Docker daemon is needed.

With `OPENROUTER_API_KEY` set and `MODEL` set to an OpenRouter model ID:

```sh
task=evals/tasks/fix_bug
target/debug/rs-agent-swarm \
  --root "$task/fixture" --file math_util.py --check "$task/check.sh" \
  --distro "$distro" --python "$python" --model "$MODEL" \
  --attempts 4 --requests 24 --prompt "$(cat "$task/prompt.txt")" \
  > result.patch
```

Repeat `--file` for each input. Use a separate trusted Bash check script that
exits nonzero on failure; do not include the script in `--file`. It runs in a
fresh guest with only the candidate's selected files. Review the diff and check
evidence before using it. The check can also use authorized additions and
explicit offline dependencies, as shown below. To run the regression suite
without an API key:

```sh
python3 scripts/test-swarm.py target/debug/rs-agent-swarm "$distro" "$python"
```

### Try a multi-file goal without writing worker briefs

The deliberately broken `example/swarm-readiness` report needs to select
runnable tasks and count blocked tasks. The goal and check describe the
expected behavior, not how to divide the edits.

```sh
task=example/swarm-readiness
target/debug/rs-agent-swarm \
  --root "$task" --file paired.py --file report.py --check "$task/check.sh" \
  --prompt "$(cat "$task/goal.txt")" \
  --distro "$distro" --python "$python" --model "$MODEL" \
  --attempts 2 --concurrency 2 --requests 24 > readiness.patch
```

Look for `goal: planning investigations`, `goal: dispatching`, and
`acceptance check` on stderr. The planner may choose one multi-file assignment
or complementary assignments. To choose the assignments yourself, add
`--briefs "$task/briefs.txt"`; that skips the autonomous planning and repair
rounds. File assignments guide the model; `--file` defines what is copied.

### Deliver a feature that adds a module and needs pytest

`example/swarm-feature` starts with a working CSV inventory CLI. The goal is to
add an opt-in JSON report without breaking the existing text format. The
acceptance script runs six pytest cases against the CLI and its new importable
renderer. The script creates the tests outside the project in the check guest;
the suite is not sourced from candidate files.

```sh
task=example/swarm-feature
wheelhouse="$(mktemp -d)"
python3 -m pip download --only-binary=:all: --no-deps --require-hashes \
  -r "$task/test-requirements.txt" -d "$wheelhouse"
(
  set --
  for wheel in "$wheelhouse"/*.whl; do set -- "$@" --wheel "$wheel"; done
  target/debug/rs-agent-swarm \
    --root "$task" --file inventory.py --create-under formats \
    --check "$task/check.sh" --prompt "$(cat "$task/goal.txt")" \
    --distro "$distro" --python "$python" --model "$MODEL" \
    --attempts 2 --concurrency 2 --requests 24 --timeout 420 --check-timeout 60 "$@"
) > inventory.patch
git apply --check --directory="$task" inventory.patch
```

`--create-under DIR` authorizes export of new regular UTF-8 files below a
project-relative directory. It does not copy that directory or make unselected
host files editable. Repeat it for multiple directories. Files created outside
those directories are not exported. Keep scratch files and tool caches outside
creation scopes, since regular text inside them is included in the patch.

Give `--wheel` once per trusted wheel, including the full transitive dependency
set. Prepare the bundle on the host for the guest's CPython 3.12 on ARM64 Linux;
pure Python wheels work across platforms. The runner stages the bundle once
(at most 128 wheels and 64 MiB), then installs it offline in every
implementation and check guest before loading project files. Dependencies are
not exported. Installation failures are setup errors, not acceptance failures.
Wheel installation consumes part of the run-wide `--timeout`, not the
per-check `--check-timeout`.
This is wheel-only setup, not a general package manager or build-image loader.

## Limits and trust

### How the local coordinator works

1. **Plan from evidence.** Run the check on the baseline. If it passes, return
   without a patch or model calls. Otherwise use file previews and the
   baseline failure to choose up to eight read-only investigations. Scouts
   examine their assigned source without command or edit tools. The planner
   turns their findings into implementation assignments.
2. **Queue assignments, not VMs.** `--attempts` is a maximum per phase in goal
   mode (default 4), or an exact count with `--briefs`. `--concurrency` caps
   simultaneous workers (default 4). Planning, scouting, worker calls and
   retries all count against `--requests`. Allow at least four requests for
   goal mode. Workers reserve one first call apiece and share the rest of
   their wave's allocation. Worker output starts
   at up to 1,536 tokens. If the provider reports a length stop, discard that
   entire turn (including any partial tool call) and retry with twice the room,
   up to `--output-tokens` (default 8,192). A length stop at the hard ceiling
   ends that attempt rather than treating unfinished reasoning as a solution.
3. **Check work, not final messages.** After edit, write, or shell execution,
   even a nonzero shell exit, capture selected files and authorized additions. If they changed,
   enqueue the candidate and wait for feedback before spending another model
   call. At most one additional guest runs the acceptance command; rejected
   snapshots are deduplicated across workers and waves. An exact repeat gets
   the prior check output rather than another check guest. A worker can revise
   a rejected edit.
   `--check-timeout` bounds a check command (default 30 seconds).
4. **Combine complementary work.** When a candidate fails the check, try one
   untested pairing with a recent worker that changed different files. Run the
   combined result in a new guest against the same checks. Retain at most
   eight workers' latest failed snapshots. Never guess how to resolve two
   edits to the same file; this is bounded pairwise integration, not a general
   merge engine.
5. **Replan or stop on evidence.** A worker saying it is done does not close
   the goal. The next plan sees worker completion and failure counts,
   whether edits reached a check, timeouts, and repeated candidates. When
   available, it also receives the last newly rejected snapshot's diff and
   check output. There are at most three implementation waves. If none
   passes, the command exits nonzero without a patch. Every check
   still uses the original acceptance script, and any final patch is relative
   to the original project snapshot. The first passing candidate wins, even
   when the tool call that produced it used the worker's last credit. The
   coordinator drops remaining worker tasks and kills their Node helpers.
   Provider calls already in flight may still incur charges.

The implementation is a foreground, single-host coordinator. The queue and
candidate fingerprints live in memory. A distributed deployment could replace
the local slot allocator with worker leases and the in-memory candidate queue
with durable storage; neither is required for the local workflow, and neither
is implemented here. Queuing 1,000 attempts is not running 1,000 VMs at once.

### Workspace and spending limits

- The runner exports up to 128 UTF-8 text files, with 128 KiB per file and
  512 KiB total. Additions are opt-in. Path collisions with unselected host
  files and symlinks are rejected. Deletions, binary files, and mode changes
  are not supported. It does not copy `.git`, dependencies, or the rest of
  the tree automatically.
- Each active attempt gets its own Node helper and guest. Guest networking is
  disabled, and the live checkout, host home, and provider keys are not
  mounted or forwarded to the guest. **Selected files and command output can
  still be sent to the configured model provider.** Select only files you
  intend to share. No host hooks, MCP, nested agents, or host shell fallback
  are enabled. This is not a hardened hostile-code or multi-tenant boundary.
- The request allowance is shared among the attempts. Retries consume it;
  `--output-tokens` caps requested output per call. This gives comparable
  request ceilings, not equal spend or an exact dollar cap. A whole-run
  deadline and Ctrl-C stop the foreground run. No daemon, long polling,
  resumable runs, or automatic checkout apply.
- The checked patch is not necessarily the best patch. Passing depends on the
  checks the user provided. The offline fixture exercises the plumbing; it
  does not demonstrate that four attempts outperform one on real regressions.
