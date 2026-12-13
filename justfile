set shell := ["bash", "-euo", "pipefail", "-c"]

# Repo rules as code (crates/wts-lint): clean room, Rust only, user paths, parser sources, root-instruction budget.
# Part of the land-self gate (no queue: one small std-only crate, seconds). Prints `path:line: [rule] message` per violation.
lint:
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/coord}" cargo run -q --profile land -p wts-lint --bin wts-lint

# Fail the scripted benchmark if a guarded play frame or fixed simulation tick calls the global allocator.
alloc-check:
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/kimi-ots-perf-guard}" GLSLC=A:/dev/toolchains/VulkanSDK/1.4.363.1/Bin/glslc.exe spira-tool heavy --cpu -n alloc-check-build -t 580 -- cargo build --release -p wts-app --features alloc-guard
    T="${CARGO_TARGET_DIR:-A:/dev/wts-targets/kimi-ots-perf-guard}"; spira-tool heavy --gpu -n alloc-check-run -t 240 -- "$T/release/ots.exe" play --city barstow --job 3 --seed 1 --script --seconds 60 --hidden --mute

# Write DHAT load and 60 s driving profiles under run/dhat (PLAY FAIL from a short load-only run is expected).
heap-profile:
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/kimi-ots-perf-guard}" GLSLC=A:/dev/toolchains/VulkanSDK/1.4.363.1/Bin/glslc.exe spira-tool heavy --cpu -n heap-build -t 580 -- cargo build --release -p wts-app --features dhat-heap
    mkdir -p run/dhat; T="${CARGO_TARGET_DIR:-A:/dev/wts-targets/kimi-ots-perf-guard}"; spira-tool heavy --gpu -n heap-load -t 180 -- "$T/release/ots.exe" play --spot barstow --script --seconds 0 --hidden --mute || true; mv dhat-heap.json run/dhat/load.json
    T="${CARGO_TARGET_DIR:-A:/dev/wts-targets/kimi-ots-perf-guard}"; spira-tool heavy --gpu -n heap-drive -t 240 -- "$T/release/ots.exe" play --spot barstow --script --seconds 60 --hidden --mute; mv dhat-heap.json run/dhat/drive.json

# Build the dev-only Rerun viewer and watch a scripted gate run live (bus channels plus trace zones).
telemetry-view:
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/kimi-ots-perf-guard}" GLSLC=A:/dev/toolchains/VulkanSDK/1.4.363.1/Bin/glslc.exe spira-tool heavy --cpu -n telemetry-build -t 580 -- cargo build -p wts-app --features telemetry
    T="${CARGO_TARGET_DIR:-A:/dev/wts-targets/kimi-ots-perf-guard}"; spira-tool heavy --gpu -n telemetry-run -t 240 -- "$T/debug/ots.exe" telemetry --max-seconds 60

# Compile check of the whole workspace in a throwaway target dir on A:.
check:
    CARGO_TARGET_DIR=A:/dev/wts-targets/coord GLSLC=A:/dev/toolchains/VulkanSDK/1.4.363.1/Bin/glslc.exe spira-tool heavy --cpu -n wts-coord-check -t 580 -- cargo check --workspace --color never
    rm -rf A:/dev/wts-targets/coord

# Build ots and run the 60 s scripted Barstow drive hidden and muted through the GPU queue.
# Prints the frame-time line, the missing-content line and PLAY PASS/FAIL; pictures land in {{shots}} (default run/coord-shots).
# Usage: just drive-check            (extra ots flags: just drive-check "--trailer"; land-self passes profile land and its own shots folder)
drive-check flags="" profile="release" shots="run/coord-shots":
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/coord}" GLSLC=A:/dev/toolchains/VulkanSDK/1.4.363.1/Bin/glslc.exe spira-tool heavy --cpu -n wts-drive-check -t 580 -- cargo build --profile {{profile}} -p wts-app --color never 2>&1 | grep -E "^error|Finished|failed|exceeded"
    mkdir -p {{shots}}
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/coord}"; spira-tool heavy --gpu -n wts-drive-run -t 240 -- "$CARGO_TARGET_DIR/{{profile}}/ots.exe" play --spot barstow --script --hidden --mute --deadline 200 --shots {{shots}} {{flags}} > {{shots}}/out.txt 2> {{shots}}/err.txt || true
    grep -hE "PLAY (PASS|FAIL)|frame time|not in the store" {{shots}}/out.txt {{shots}}/err.txt

# Takes every picture request under run/shot-requests/*.toml (format: crates/wts-shots/src/main.rs) in as few GPU runs
# as it can: one `ots play --still-list` run per build and flag set. Pictures go to each request's `out`; requests
# and their `.done` markers (OK or FAILED, then the log) to run/shot-requests/done/. Extra: --dry-run, --max N.
shots-batch *args="":
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/coord}" cargo run -q --release -p wts-shots --bin shots-batch -- --exe "${CARGO_TARGET_DIR:-A:/dev/wts-targets/coord}/release/ots.exe" {{args}}

# Push main to the public GitHub repo through the cleaned `public` branch (owner 2026-12-05).
# Local main keeps its own history; `public` is main with the private strings in .git/info/pii-strip
# (a sed script, never committed) removed from every justfile version. The rewrite is deterministic,
# so each run extends the last push and needs no force (crates/wts-publish-filter: same hashes as git filter-branch, about 1 s instead of 17 min). Never `git push origin main` directly.
publish:
    bash tools/gate/land-self.sh --full-check || { echo "full check failed: nothing published"; exit 1; }
    test "$(cat run/full-check.ok)" = "$(git rev-parse main)" || { echo "main moved after the full check: run just publish again"; exit 1; }
    test ! -f run/land.lock || { echo "run/land.lock is a file, not the lock directory: remove it"; exit 1; }
    test -z "$(git status --porcelain)" || { echo "main checkout is not clean"; exit 1; }
    test -s .git/info/pii-patterns && test -s .git/info/pii-strip || { echo "missing .git/info/pii-patterns or pii-strip"; exit 1; }
    P="$(pwd)/.git/info"; CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/coord}" cargo run -q --release -p wts-publish-filter -- main refs/heads/public "$P/pii-patterns" "$P/pii-strip"
    test -z "$(git diff --stat main public)" || { echo "public tree differs from main"; exit 1; }
    if git log public -p --format='%an %ae %cn %ce %B' | grep -qEf .git/info/pii-patterns; then echo "identity scan failed"; exit 1; fi
    test "$(git log public --format='%an %cn' | sort -u)" = "finalpantasy finalpantasy"
    GH_TOKEN="$(gh auth token --user finalpantasy)" git push origin public:main

# Coordinator inbox: every branch with work not on main, how long it has waited and whether it merges cleanly.
inbox:
    @git for-each-ref --format='%(refname:short)' refs/heads/claude refs/heads/gemini refs/heads/ots-* | while read b; do n=$(git rev-list --count main..$b); [ "$n" = 0 ] && continue; if git merge-tree --write-tree main $b >/dev/null 2>&1; then c=clean; else c=CONFLICT; fi; echo "$(git log -1 --format='%cr' $b) | $b | $n commits | $c | $(git log -1 --format='%s' $b | cut -c1-60)"; done
    @ls -1 run/done 2>/dev/null | sed 's/^/done note: /' || true

# Coordinator: for each run/done note, check its DONE hash is on main, delete untracked landed notes and drop the
# backlog lines their branch still claims; BLOCKED and unlanded notes stay (tools/gate/inbox-land.sh).
inbox-land:
    bash tools/gate/inbox-land.sh

# The whole suite on main HEAD (owner 12-10: landings gate only what they touch): lint, all crate tests, both job
# simulations and the window drive check, in a gate slot. Stamps run/full-check.ok. Run it every few landings; publish runs it.
full-check:
    bash tools/gate/land-self.sh --full-check

# Hourly batch (owner 12-11): one release build of main, the full tests of the crates changed since the last good
# batch (run/batch-check.ok), both job simulations, the window drive check when a drawing path changed, then the
# desktop build refresh. A failure bisects over the landings since the last good batch, reverts the bad one on main
# and writes a line to run/done/BATCH-FAILED.md. Exit 3: the PC failed it, run again.
batch-check:
    bash tools/gate/land-self.sh --batch-check

# Refresh the owner's desktop build (A:/dev/ots-play) from this checkout. Run after every landing.
play-update:
    CARGO_TARGET_DIR=A:/dev/wts-targets/coord GLSLC=A:/dev/toolchains/VulkanSDK/1.4.363.1/Bin/glslc.exe spira-tool heavy --cpu -n play-update -t 580 -- cargo build --release -p wts-app
    cp A:/dev/wts-targets/coord/release/ots.exe A:/dev/ots-play/ots.exe.new && mv -f A:/dev/ots-play/ots.exe.new A:/dev/ots-play/ots.exe
    git log -1 --format='%h %s' > A:/dev/ots-play/build.txt || echo "desktop build in use, not refreshed"

# A worker lands its own finished branch (owner 2026-12-06: nothing waits for the coordinator).
# Run from the worker's worktree. Quick gate (owner 12-11, tools/gate/land-self.sh): main merged, lint and bvcheck,
# `cargo check --all-targets` of the touched crates and their dependents (dev profile, no release build, no ots.exe),
# the tests the branch adds (all tests of a touched crate when no added test name is found), identity scan.
# Job simulations, release build and the window drive check moved to `just batch-check`. Builds run in a warm gate
# checkout (A:/dev/wts-gate/slotN). One landing at a time (lock folder). It lands only with a COMPLETE spec (--spec or
# "Spec:" lines) or --no-spec "<why>" (run/land.log).
[positional-arguments]
land-self *args:
    bash tools/gate/land-self.sh "$@"

# The reverse-engineering specs (outside the repo): header, no guesses, every number in rules and worked
# examples tagged, no executable addresses. Under 2 s. Name files to check only those.
[positional-arguments]
spec-lint *args:
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/coord}" cargo run -q --profile land -p wts-lint --bin spec-lint -- "$@"

# Did my landing finish? The last gate run of each branch named (all when none): RUNNING, DIED (killed with no
# verdict: run it again) or its logged result. Read this, not your wrapper's exit code.
[positional-arguments]
land-status *branches:
    bash -c '. tools/gate/lib.sh; land_status "${OTS_MAIN:-A:/dev/world-truck-sim}/run/gate-log.jsonl" "$@"' land-status "$@"

# New lane (owner 12-12): branch claude/<name>, worktree A:/dev/wts-wt/<name> from local main, target dir seeded from the
# warm targets (release from vs-stock, land from gate-slot1; OTS_LANE_SEEDS or a 2nd arg override) so the first build is not cold; prints the env lines to export. Refuses if any exists.
lane-new name seed="":
    bash tools/gate/lane-new.sh {{name}} {{seed}}

# The land-self gate on this branch without landing (same checks, stops before the lock).
land-gate:
    bash tools/gate/land-self.sh --dry-run

# Tests of the gate's locks, its LANDED/FAILED verdict, the spec check and spec-lint (throwaway repos; under 1 min).
gate-test:
    bash tools/gate/test.sh

# Coordinator: land several ready worker branches at once. Merges them onto main in a throwaway worktree, gates
# the result once, fast-forwards main. A failing set is bisected over the branches: the one that breaks it is
# named and left out, the rest land. Usage: just land-batch claude/a claude/b="merge message" ...
[positional-arguments]
land-batch +branches:
    bash tools/gate/land-self.sh --batch "$@"

# Kept-open stock game for runtime checks (crates/wts-stock/src/serve.rs; script steps in its header).
# One serve on the machine. Rebuild the kit into run/stock-serve/bin (stop serve first: the exe is in use).
stock-serve-build:
    CARGO_TARGET_DIR=A:/dev/wts-targets/ots-serve spira-tool heavy --cpu -n ots-serve -t 580 -- cargo build --release -p wts-stock --color never 2>&1 | grep -E "^error|Finished"
    mkdir -p A:/dev/world-truck-sim/run/stock-serve/bin && cp A:/dev/wts-targets/ots-serve/release/ots-stock.exe A:/dev/world-truck-sim/run/stock-serve/bin/ots-stock.exe

# Queue one check script on the kept-open game and wait for its result (rule checks: just stock-check FILE --rule).
stock-check script *flags:
    A:/dev/world-truck-sim/run/stock-serve/bin/ots-stock.exe submit {{script}} --wait 900 {{flags}}

stock-status:
    A:/dev/world-truck-sim/run/stock-serve/bin/ots-stock.exe status

# Parity scoreboard: our pictures at the census spots and the Barstow slice poses against the stored
# stock pictures, one line per spot, appended to docs/parity-scores.md with the main hash. One GPU job.
parity-score note="":
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/coord}" GLSLC=A:/dev/toolchains/VulkanSDK/1.4.363.1/Bin/glslc.exe spira-tool heavy --cpu -n parity-score-build -t 580 -- cargo build --release -p wts-app -p wts-parity-score --color never 2>&1 | grep -E "^error|Finished"
    T="${CARGO_TARGET_DIR:-A:/dev/wts-targets/coord}/release"; "$T/wts-parity-score.exe" --ots "$T/ots.exe" --stamp "$(date '+%Y-%m-%d %H:%M')" {{ if note == "" { "" } else { "--note '" + note + "'" } }}

# First commit where the no-window job simulation stops delivering a job. Runs `git bisect run` in a
# throwaway worktree (never this checkout), reusing A:/dev/wts-targets/bisect between steps.
# Usage: just bisect-job f305504 bdb6c0b 9 1 [seconds]: simulated seconds a run, default 570. A row that reaches
# its yard late needs more (hms_con_svc 2:27 arrives at 782 s; its bisect used 1500). JOB is a number, or a name
# (source@city/cargo/target@city, see sim_jobs_env) when GOOD already reads names.
bisect-job good bad job seed seconds="570":
    #!/usr/bin/env bash
    set -uo pipefail
    R=$PWD; T=A:/dev/wts-bisect/$(date +%Y%m%d-%H%M%S); export CARGO_TARGET_DIR=A:/dev/wts-targets/bisect
    git worktree add --detach "$T" {{bad}} >/dev/null && trap 'cd "$R"; git worktree remove --force "$T"; git worktree prune; rm -rf "$T" "$T.step.sh" "$T.out" "$T.out.build"' EXIT
    printf '%s\n' '#!/usr/bin/env bash' 'export OTS_SIM_JOBS="$1:$2" OTS_JOB_MPH=55 OTS_SIM_SECONDS={{seconds}} OTS_SIM_CACHE=A:/dev/wts-targets/bisect/sector-cache GLSLC=A:/dev/toolchains/VulkanSDK/1.4.363.1/Bin/glslc.exe' \
      'spira-tool heavy --cpu -n bisect-build -t 580 -- cargo test --profile land -p wts-app --no-run >"$3.build" 2>&1 || exit 125' \
      'spira-tool heavy --cpu -n bisect -t 590 -- cargo test --profile land -p wts-app sim_jobs_env -- --ignored --nocapture >"$3" 2>&1' \
      'grep -q "job $1 seed $2: Ok(Delivered)" "$3"' >"$T.step.sh"
    cd "$T"; S="bash $T.step.sh {{job}} {{seed}} $T.out"
    $S; rc=$?; test $rc -eq 1 || { echo "BAD {{bad}} gives rc=$rc (0 = it delivers, 125 = no build): wrong pair, no bisect"; exit 2; }
    git checkout -q {{good}}; $S; rc=$?; test $rc -eq 0 || { echo "GOOD {{good}} gives rc=$rc (1 = it does not deliver, 125 = no build): wrong pair, no bisect"; exit 2; }
    git bisect start {{bad}} {{good}} >/dev/null && git bisect run bash "$T.step.sh" {{job}} {{seed}} "$T.out" | tail -n 12
    echo "first bad: $(git log -1 --oneline refs/bisect/bad)"; echo "stage at it: $(grep -o "job {{job}} seed {{seed}}: .*" "$T.out" | tail -1)"
    git bisect reset >/dev/null 2>&1; rm -f "$T.step.sh" "$T.out" "$T.out.build"

# Drive replay (crates/wts-replay): replays the inputs of a recorded stock drive in our sim and prints, per channel,
# where our truck differs. `just replay run/replay/drive1.rec.jsonl`. Record one with `just replay-record drive1`
# (needs the stock-serve kit and a stopped serve: it starts its own game in run/replay-home, about 2 min).
replay rec:
    CARGO_TARGET_DIR=A:/dev/wts-targets/replay spira-tool heavy --cpu -n replay -t 580 -- cargo build --release -p wts-app --bin ots
    CARGO_TARGET_DIR=A:/dev/wts-targets/replay spira-tool heavy --cpu -n replay -t 580 -- cargo build --release -p wts-replay
    spira-tool heavy --gpu -n replay-run -t 580 -- A:/dev/wts-targets/replay/release/wts-replay.exe run {{rec}}

replay-record name="drive1":
    CARGO_TARGET_DIR=A:/dev/wts-targets/replay spira-tool heavy --cpu -n replay -t 580 -- cargo build --release -p wts-replay
    A:/dev/wts-targets/replay/release/wts-replay.exe record {{name}}

# Replay matrix: `just replay-set HOME NAME 3,1,2 [SAVE_DIR]` records one stock session (one recording per g_trans mode, each with the truck
# configuration in its header) into run/replay/mx; `just replay run/replay/mx/NAME-m3.rec.jsonl` replays one against the same configuration
# and prints every configuration difference; `just replay-matrix [--full]` prints one summary row per recording (max difference per channel).
replay-set home name modes save="":
    CARGO_TARGET_DIR=A:/dev/wts-targets/replay spira-tool heavy --cpu -n replay -t 580 -- cargo build --release -p wts-replay
    A:/dev/wts-targets/replay/release/wts-replay.exe record-set {{home}} {{name}} {{modes}} {{save}}

replay-matrix *flags:
    CARGO_TARGET_DIR=A:/dev/wts-targets/replay spira-tool heavy --cpu -n replay -t 580 -- cargo build --release -p wts-replay
    A:/dev/wts-targets/replay/release/wts-replay.exe matrix {{flags}}

# Parity scoreboard (crates/wts-parity): per spec, rules cited on item docs (impl), in asserting tests (tested), and
# on items with a non-test caller (wired); stub/open cites credit nothing (rules in the crate doc). Specs outside the repo
# (`$OTS_SPECS`, default A:/dev/wts-re/specs); a clone without them prints "specs not found, skipped".
# Extra args pass through: `just parity --missing gps`, `--update`, `--unresolved`, `--items gps`, `--rules gps`.
[positional-arguments]
parity *args:
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/parity}" cargo run -q --release -p wts-parity -- "$@"

# Same, failing when any implemented, tested or wired count fell below docs/parity-baseline.tsv.
parity-check:
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/parity}" cargo run -q --release -p wts-parity -- --check

# Only the rustfmt syntax check on .rs files changed from main (`--all-rs`: every file). Seconds: run before queueing a test run.
fmt-check *args:
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/coord}" cargo run -q --profile land -p wts-lint --bin wts-lint -- --fmt-only {{args}}

# Regenerate docs/media/progress.svg and code-by-crate.svg from docs/media/progress.tsv and the crates' line counts.
charts:
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/coord}" cargo run -q --release -p wts-charts -- .

# Per rule of one spec (same rules as `just parity`): uncited / cited-not-tested / not-wired / open stub, tag, title,
# top 3 source files by token hits. `set -f` and no positional arguments: a --files glob reaches the tool unexpanded
# (Git Bash globs positional arguments that just hands it, even quoted ones):
# `just parity-gaps traffic-complete --settled-only --files 'crates/wts-traffic*'`
parity-gaps spec *args:
    set -f; CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/parity}" cargo run -q --release -p wts-parity -- --gaps {{spec}} {{args}}

# Gameplay check through the real `ots` app (crates/wts-playcheck, docs/play.md "Play check"): a disposable profile under
# run/playcheck-<scenario>/, a new career's first job and a second job from the desktop, both deliveries through
# Results and Continue, each save parsed with wts-save (balance, XP, delivery log rows, job state) and reloaded by the app.
# Scenarios: career-two (both deliveries booked by the explicit --career-deliver-after shortcut), career-two-driven, career-reload-continue (job 1, save, quit; fresh ots through the menu's Continue Career takes and delivers job 2).
play-check scenario="career-two" *args="":
    T="${CARGO_TARGET_DIR:-A:/dev/wts-targets/coord}"; CARGO_TARGET_DIR="$T" GLSLC=A:/dev/toolchains/VulkanSDK/1.4.363.1/Bin/glslc.exe spira-tool heavy --cpu -n play-check-build -t 580 -- cargo build --release -p wts-app -p wts-playcheck --color never 2>&1 | grep -E "^error|Finished|failed|exceeded"
    T="${CARGO_TARGET_DIR:-A:/dev/wts-targets/coord}"; CARGO_TARGET_DIR="$T" spira-tool heavy --gpu -n play-check-run -t 580 -- "$T/release/play-check.exe" {{scenario}} {{args}}

# Ours against stock, one table with PASS/FAIL per row (crates/wts-vs-stock, docs/vs-stock.md). Areas: traffic (headless, 3 spots, 8 seeds x 300 s pooled per spot),
# sound (release ots at SOUND-LANE, hidden, muted), render (release ots stills seat+chase at 13:00/20:00/23:00, fixed boxes). Stock numbers: $OTS_STOCK_REFS/vs-stock/<area>.tsv (default A:/dev/wts-re/stock-refs).
# The build line is pinned by wts-lint (spira-tool injects RUSTC_WRAPPER=sccache and passes the caller CARGO_INCREMENTAL): keep `env -u`, CARGO_INCREMENTAL=0 and the --config file.
# Workers paste the table into the done note. Not `parity` (rule citations) or `parity-score` (pictures).
vs-stock area:
    #!/usr/bin/env bash
    set -uo pipefail
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-A:/dev/wts-targets/vs-stock}" GLSLC=A:/dev/toolchains/VulkanSDK/1.4.363.1/Bin/glslc.exe
    case "{{area}}" in
      traffic) pkgs="-p wts-traffic --bin wts-traffic" ;;
      sound|render) pkgs="-p wts-app --bin ots" ;;
      *) echo "areas: traffic, sound, render"; exit 2 ;;
    esac
    mkdir -p "$CARGO_TARGET_DIR"
    spira-tool heavy --cpu -n vs-stock-build -t 580 -- env -u RUSTC_WRAPPER -u CARGO_BUILD_RUSTC_WRAPPER CARGO_INCREMENTAL=0 cargo --config tools/gate/no-sccache.toml build --release $pkgs -p wts-vs-stock --bin wts-vs-stock --color never > "$CARGO_TARGET_DIR/vs-stock-build.log" 2>&1; rc=$?
    grep -E "^error|Finished" "$CARGO_TARGET_DIR/vs-stock-build.log"
    exe="$CARGO_TARGET_DIR/release/wts-vs-stock.exe"
    [ "$rc" = 0 ] && [ -x "$exe" ] || { echo "vs-stock: build failed (exit $rc), not running an old exe; log $CARGO_TARGET_DIR/vs-stock-build.log"; exit 1; }
    "$exe" stamp {{area}} || exit 1
    "$exe" {{area}}
