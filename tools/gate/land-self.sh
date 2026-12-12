#!/usr/bin/env bash
# The landing gate.
#   just land-self "<msg>" --spec <file> | --no-spec "<why>"      gate this branch, then land it. It lands only
#       when every spec named (--spec, or "Spec: <file>" lines in the commits) says Status: COMPLETE at land time.
#   just land-gate            tools/gate/land-self.sh --dry-run      gate this branch, land nothing
#   just land-batch b1 b2 ... tools/gate/land-self.sh --batch b1 ... (coordinator) merge ready branches onto main
#       in a throwaway worktree, gate the result once, fast-forward main. A branch may carry its merge message
#       as branch=message. When the combined gate fails, the gate bisects over the branches (not the commits),
#       names the one that broke it, drops it and lands the rest. --batch-dry does all of it but the landing.
#
# Quick land gate (owner 12-11): lint, cargo check of the touched crates, the added tests; heavy checks run in
# `--batch-check` (just batch-check) once an hour. Earlier speed notes (2026-12-08, fast-gate): every build runs in one of a few fixed gate checkouts
# (A:/dev/wts-gate/slotN, detached git worktrees) with its own target dir (A:/dev/wts-targets/gate-slotN).
# The commit to gate is checked out there, so git rewrites only the files that differ from the slot's last
# gate (mtime now, so cargo rebuilds exactly those crates) and every landing starts warm: no cold per-branch
# build, no time-cap retries. Build and both job simulations run in one queue job.
# The last line is always LANDED <main hash> (exit 0) or FAILED <step> (a dry run: PASSED or FAILED). Exit 1 a real
# failure (code, lint, delivery, conflict), 3 the PC (killed at the cap, out of memory: GATE KILLED or GATE OUT OF
# MEMORY with the last 20 lines, run it again). A run whose branch tip is not on main at the end never exits 0.
# Locks (run/land.lock, the slots) carry PID and boot time; a dead or pre-reboot holder is taken over (lib.sh).
set -euo pipefail
mode=land; bcheck=0
case "${1:-}" in --dry-run) mode=dry; shift ;; --batch) mode=batch; shift ;; --batch-dry) mode=batchdry; shift ;; --full-check) mode=full; shift ;; --batch-check) mode=full; bcheck=1; shift ;; esac
gate_start=$SECONDS; gate_last=$SECONDS
gate_mark() { local now=$SECONDS; echo "GATE STEP $1: $((now - gate_last)) s"; gate_last=$now; }
M=${OTS_MAIN:-A:/dev/world-truck-sim}
G=${OTS_GATE_DIR:-A:/dev/wts-gate}
nslots=${OTS_GATE_SLOTS:-6}
export GLSLC=${GLSLC:-A:/dev/toolchains/VulkanSDK/1.4.363.1/Bin/glslc.exe}
. "$(dirname "$0")/lib.sh"
export LOCK_LOG="$M/run/land-lock.log"
built=1; gclass=full; infra=0; fclass=""
fail_exit() { [ $infra -eq 1 ] && exit 3; exit 1; }
# What runs now (named in the FAILED line), the commits that must end on main, and what to clean up on exit.
step=start; tips=(); held_land=0; W=""
IDENT='^finalpantasy ([0-9]+\+)?finalpantasy@users.noreply.github.com finalpantasy ([0-9]+\+)?finalpantasy@users.noreply.github.com$'

# Paths the window drive check watches (drawing, streaming, the frame loop, content lookup). A landing that
# touches none of them never starts a GPU run.
DRAW_PATHS='^crates/(wts-render|wts-stream|wts-cook|wts-world|wts-formats|wts-traffic|rw-[a-z]+)/|^crates/wts-app/src/(main|play|frame_trace|detail_ring|head_start|shot|cameras|chase_cam|reflection|mirrors|flares|daynight|weather|maplights|truck_model|trailer_model|truck_paint|truck_lights|paint_job|plates|nmap_uv|trains|wipers|dash|logo|hud[a-z_]*)\.rs$|^crates/wts-app/src/ui/|\.(glsl|vert|frag|comp|wgsl|hlsl)$|^Cargo\.(toml|lock)$|^\.cargo/'

# The identity and name scan of what the branch adds (every class runs it before the merge).
identity_scan() {
    if git log --format='%an %ae %cn %ce' main..HEAD | grep -Ev "$IDENT"; then echo "identity scan failed"; return 1; fi
    if git diff main...HEAD | grep '^+' | grep -nEf "$M/.git/info/pii-patterns"; then echo "identity scan failed"; return 1; fi
}

# Paths no build or job simulation reads (the lint still checks them).

# Scope: the crates the branch changes, every crate that depends on them, and always wts-app (the job
# simulation runs in it). A change outside any crate that can reach the build (root Cargo.toml, Cargo.lock,
# .cargo, tools) checks the whole workspace; docs, markdown, the justfile and run/ do not.
land_meta() {
    cargo metadata --no-deps --format-version 1 --offline | jq -r '.workspace_root as $r | .packages[] | "\(.name) \(.manifest_path | ltrimstr($r) | gsub("\\\\"; "/") | ltrimstr("/") | rtrimstr("/Cargo.toml")) \([.dependencies[] | select(.path != null) | .name] | join(" "))"' | tr -d '\r'
}

# crates a small landing touches, one per word; prints FULL when the change needs the whole gate: a path no crate
# owns (root Cargo.toml, Cargo.lock, .cargo), any file of wts-app (callers, play.rs, truck_model.rs hooks: job
# simulations and the window check), or any path the window check watches (DRAW_PATHS: its exe would be stale).
touched_crates() {
    local meta f p set=" "
    meta=$(land_meta)
    for f in $(git diff --name-only "$(git merge-base main HEAD)" HEAD); do
        no_build_path "$f" && continue
        echo "$f" | grep -qE "$DRAW_PATHS" && { echo FULL; return; }
        p=$(echo "$meta" | awk -v f="$f" '{ if (index(f, $2 "/") == 1 && length($2) > best) { best = length($2); n = $1 } } END { print n }')
        { [ -z "$p" ] || [ "$p" = wts-app ]; } && { echo FULL; return; }
        case "$set" in *" $p "*) ;; *) set="$set$p " ;; esac
    done
    echo $set
}

land_scope() {
    local meta files f full=0 set next p deps d
    meta=$(land_meta)
    files=${SCOPE_FILES-$(git diff --name-only "$(git merge-base main HEAD)" HEAD)}   # SCOPE_FILES: a caller that merged main first
    set=" wts-app "
    for f in $files; do
        no_build_path "$f" && continue
        p=$(echo "$meta" | awk -v f="$f" '{ if (index(f, $2 "/") == 1 && length($2) > best) { best = length($2); n = $1 } } END { print n }')
        if [ -z "$p" ]; then full=1; else case "$set" in *" $p "*) ;; *) set="$set$p " ;; esac; fi
    done
    [ $full -eq 1 ] && { echo "--workspace"; return; }
    while :; do
        next="$set"
        while read -r p d deps; do
            case "$next" in *" $p "*) continue ;; esac
            for d in $deps; do case "$set" in *" $d "*) next="$next$p "; break ;; esac; done
        done <<< "$meta"
        [ "$next" = "$set" ] && break; set="$next"
    done
    for p in $set; do printf -- '-p %s ' "$p"; done
}

# Take a free gate slot (tools/gate/lib.sh: a slot whose holder died or predates this boot is taken over).
slot=""; S=""; L=""
open_slot() {
    mkdir -p "$G"
    slot=$(take_any_lock "$G/slot" "$nslots" "${b:-batch}")
    S="$G/slot$slot"; L="$G/slot$slot.lock"
    export CARGO_TARGET_DIR=${OTS_GATE_TARGET:-A:/dev/wts-targets/gate-slot$slot}
    echo "gate slot $slot: $S, target $CARGO_TARGET_DIR"
}
release_slot() { [ -n "$L" ] || return 0; rm -rf "$G/slot$slot.last"; mv "$L" "$G/slot$slot.last" 2>/dev/null || rm -rf "$L"; L=""; }

# Put the branch commit into the slot. Only files that differ get rewritten, so cargo's mtime check
# rebuilds exactly the crates that changed since this slot's last landing.
slot_checkout() {
    if ! git -C "$S" rev-parse --git-dir >/dev/null 2>&1; then
        rm -rf "$S"; git -C "$M" worktree prune; git -C "$M" worktree add -q --detach "$S" "$1"
    fi
    git -C "$S" checkout -q --detach -f "$1"; git -C "$S" clean -fdq
}

# One failed queue job: say what kind of failure it is, then its last 20 lines.
report_fail() {
    local rc=$1 log=$2 what=$3
    if [ "$rc" -eq 124 ]; then
        infra=1; fclass=killed
        echo "GATE KILLED: $what hit its time limit (build ${GATE_BUILD_S} s, each job simulation ${GATE_SIM_S} s; starved queue or a big rebuild). Nothing is retried; run just land-self again: slot $slot keeps what it built."
    elif grep -qiE "memory allocation of [0-9]+ bytes failed|out of memory|STATUS_NO_MEMORY|0xc0000017|paging file is too small" "$log"; then
        infra=1; fclass=oom
        echo "GATE OUT OF MEMORY: $what (exit $rc). The PC ran out of memory, not your code: run just land-self again once fewer builds run."
    else
        fclass=failed
        echo "GATE FAILED: $what (exit $rc)."
    fi
    echo "--- last 20 lines of $what ---"; tail -n 20 "$log"
}

# The gate, one queue job (one wait in the FIFO instead of four): every test target in scope (the compile
# check), the land ots.exe that is copied to the desktop build after a landing, then (sims=1) both job
# simulations side by side, each with its own sector cache. The build stops the job with exit 90.
# Limits (owner 12-10: the gate build step is exempt from the 10-minute rule): the build gets GATE_BUILD_S
# (1200 s) in all, each job simulation GATE_SIM_S (580 s); the queue job's cap covers both plus a minute.
GATE_BUILD_S=${OTS_GATE_BUILD_S:-1200}; GATE_SIM_S=580
gate_job() {
    local name=$1 sims=$2 rc=0 i=0 js job seed bad=0 log="$L/$1.log" sh="$L/$1.sh" cap=$((GATE_BUILD_S + 60)) src
    [ "$sims" = 1 ] && cap=$((GATE_BUILD_S + GATE_SIM_S + 60))
    {
        echo "export RUSTC_WRAPPER=  # sccache hangs builds under machine load (12-12); the slot target dirs stay warm without it"
        echo "date +%s > $L/t0; cd $S"
        echo "B=\$(( \$(cat $L/t0) + $GATE_BUILD_S ))"
        echo "lim() { local left=\$(( B - \$(date +%s) )); [ \$left -gt 0 ] || return 124; timeout \$left \"\$@\"; }"
        if [ "$sims" = 2 ]; then echo "{ lim cargo test --profile land $scope --color never; } > $L/build.log 2>&1 || { r=\$?; [ \$r -eq 124 ] && exit 124; exit 90; }"; else
        echo "{ lim cargo test --profile land $scope --all-targets --no-run --color never && lim cargo test --profile land -p wts-app --no-run --color never --message-format=json-render-diagnostics > $L/tests.json && lim cargo build --profile land -p wts-app --color never; } > $L/build.log 2>&1 || { r=\$?; [ \$r -eq 124 ] && exit 124; exit 90; }"
        fi
        echo "echo BUILD OK >> $L/build.log; date +%s > $L/t1"
        [ -n "${GATE_RUN_TESTS:-}" ] && echo "lim cargo test --profile land $scope --color never > $L/crate-tests.log 2>&1 || { r=\$?; [ \$r -eq 124 ] && exit 124; exit 92; }"
        if [ "$sims" = 1 ]; then
            echo "exe=\$(jq -r 'select(.reason==\"compiler-artifact\" and .target.name==\"ots\" and .profile.test==true) | .executable // empty' $L/tests.json | tail -n 1)"
            echo "test -n \"\$exe\" || { echo 'no wts-app test binary in the build output'; exit 91; }"
            echo "cd crates/wts-app"
            for js in ${gate_jobs//,/ }; do
                i=$((i + 1))
                echo "( OTS_SIM_JOBS='$js' OTS_JOB_MPH=55 OTS_SIM_SECONDS=900 OTS_SIM_CACHE='$CARGO_TARGET_DIR/land-sim-cache-$i' timeout $GATE_SIM_S \"\$exe\" sim_jobs_env --ignored --nocapture > '$L/sim$i.log' 2>&1; echo \$? > '$L/sim$i.rc' ) &"
            done
            echo "wait; date +%s > $L/t2"
        fi
    } > "$sh"
    rm -f "$L/t0" "$L/t1" "$L/t2" "$L"/sim*.rc; local t=$(date +%s)
    spira-tool heavy --cpu -n "$name" -t "$cap" -- "$(cygpath -m "$BASH")" "$sh" > "$log" 2>&1 || rc=$?
    if [ "$(awk '{print $1}' "$L/owner" 2>/dev/null)" != "$$" ]; then
        infra=1; fclass=killed; echo "GATE KILLED: another gate took slot $slot over while this one ran (its files are gone): run it again"; return 1
    fi
    local t0=$(cat "$L/t0" 2>/dev/null || echo $t) t1=$(cat "$L/t1" 2>/dev/null || date +%s) t2=$(cat "$L/t2" 2>/dev/null || date +%s)
    echo "GATE QUEUE $name: waited $((t0 - t)) s, build $((t1 - t0)) s, simulations $((t2 - t1)) s"
    grep -E "^error|Finished" "$L/build.log" 2>/dev/null | tail -n 3 || true
    if [ $rc -eq 90 ]; then report_fail $rc "$L/build.log" "$name build"; return 1; fi
    if ! grep -q "^BUILD OK" "$L/build.log" 2>/dev/null; then
        report_fail $rc "$L/build.log" "$name build"; return 1
    fi
    gate_mark build
    if [ $rc -eq 92 ]; then fclass=failed; echo "GATE FAILED: crate tests"; grep -E "^test .*FAILED|^failures:|panicked|test result: FAILED" "$L/crate-tests.log" | head -n 20; return 1; fi
    [ "$sims" = 1 ] || return 0
    i=0
    for js in ${gate_jobs//,/ }; do
        i=$((i + 1)); job=${js%:*}; seed=${js##*:}
        grep -hE "##### job|^error|panicked" "$L/sim$i.log" 2>/dev/null || true
        grep -q "job $job seed $seed: Ok(Delivered)" "$L/sim$i.log" 2>/dev/null && continue
        bad=1
        if [ "$(cat "$L/sim$i.rc" 2>/dev/null)" = 124 ] || [ $rc -eq 124 ]; then
            infra=1; fclass=killed
            echo "GATE KILLED: job simulation $job seed $seed hit its ${GATE_SIM_S} s limit before it finished (starved queue): not a failed delivery. Run just land-self again."
        else
            echo "job simulation did not deliver (job $job seed $seed, no window): fix it or tell the coordinator"
            echo "--- last 20 lines of simulation $i ---"; tail -n 20 "$L/sim$i.log" 2>/dev/null || true
        fi
    done
    [ $rc -eq 0 ] || [ $bad -eq 1 ] || report_fail $rc "$log" "$name"
    [ $bad -eq 0 ] && [ $rc -eq 0 ]
}

# The light checks (no queue: one small std-only crate, seconds).
# One cargo call builds the three tools, then they run directly. Before, three `cargo run -q` calls each took cargo's
# file locks (-q hid any "Blocking waiting for file lock"), and 3 of 70 landings spent 148 to 299 s here instead of 3 s.
gate_lint() {
    ( cd "$S" && t=$SECONDS && t1=$SECONDS && d="$CARGO_TARGET_DIR/land" \
      && cargo build -q --profile land -p wts-lint --bins && t1=$SECONDS \
      && "$d/wts-lint.exe" && "$d/bvcheck.exe"; rc=$?; t2=$SECONDS
      [ $((t2 - t)) -le 10 ] || echo "GATE LINT SLOW: cargo build of the lint tools $((t1 - t)) s, running them $((t2 - t1)) s"
      exit $rc )
}
spec_exe() { echo "$CARGO_TARGET_DIR/land/spec-lint.exe"; }

# A gate job is source@city/cargo/target@city:seed (or the old number:seed); OTS_SIM_JOBS overrides the list.
# The names were 17:34 and 3:1 on the offer list of 2026-12-08. The second backs in at Coastline Mining (-98037, 9790) at about 540 s; before bd71ba8 it gave up there at 55 and 65 mph.
gate_jobs="${OTS_SIM_JOBS:-chm_che_str@barstow/soda_ash/sb_whs@mojave:34,aml_rail_wrk@barstow/scaffolding/cm_brx_pln@barstow:1}"

# The land gate (owner 12-11: quick land, heavy checks batched hourly by just batch-check). Lint and bvcheck, then
# one queue job: `cargo check --all-targets` of the touched crates and every crate that depends on them (dev
# profile, no release build, no ots.exe), then only the tests the branch adds: the names of added #[test] fns per
# touched crate, or all tests of the crate when no name is found. No job simulations and no window check here;
# `just batch-check` runs those on main once an hour. A compile break still fails here (cargo check).
run_gate() {
    gclass=quick; built=0; tcrates=""
    local files; files=$(git diff --name-only "$(git merge-base main HEAD)" HEAD)
    step=slot-checkout; slot_checkout "$(git rev-parse HEAD)" || return 1
    gate_mark slot-checkout
    step=lint; gate_lint || { echo "GATE FAILED: lint or bvcheck"; return 1; }
    gate_mark lint-bvcheck
    if echo "$files" | grep -q "^tools/gate/"; then
        step=gate-test; bash "$S/tools/gate/test.sh" > "$L/gate-test.log" 2>&1 || { tail -n 20 "$L/gate-test.log"; echo "GATE FAILED: tools/gate/test.sh"; return 1; }
        gate_mark gate-test
    fi
    local f code=0; for f in $files; do no_build_path "$f" || { code=1; break; }; done
    if [ $code -eq 0 ]; then gclass=docs; echo "gate class: docs (nothing the build reads changed): lint only"
    else
        step=scope; scope=$(land_scope) || return 1; echo "gate scope: $scope"
        step=check-and-tests; gate_quick land-gate 1 || return 1
    fi
    [ "$mode" = dry ] && { step=identity-scan; identity_scan || return 1; }
    return 0
}

# The test commands of the quick gate, one per crate that owns a changed file: `-p crate [-- name name]`.
quick_tests() {
    local base meta f p d n line crates=" "
    base=$(git merge-base main HEAD); meta=$(land_meta | tr -d '\r')
    for f in $(git diff --name-only "$base" HEAD); do
        no_build_path "$f" && continue
        read -r p d < <(echo "$meta" | awk -v f="$f" '{ if (index(f, $2 "/") == 1 && length($2) > best) { best = length($2); n = $1; d = $2 } } END { print n, d }')
        [ -n "$p" ] || continue
        case "$crates" in *" $p "*) continue ;; esac
        crates="$crates$p "
        n=$(added_tests "$base" "$d" | tr '\n' ' ')
        if [ -n "$n" ]; then echo "-p $p -- $n"; else echo "-p $p"; fi
    done
}

# One queue job for the quick gate: cargo check of $scope, then (tests=1) the quick tests. Same failure reports as gate_job.
GATE_QUICK_S=${OTS_GATE_QUICK_S:-540}
gate_quick() {
    local name=$1 tests=$2 rc=0 log="$L/$1.log" sh="$L/$1.sh" line t=$(date +%s)
    {
        echo "export RUSTC_WRAPPER=  # sccache hangs builds under machine load (12-12); the slot target dirs stay warm without it"
        echo "date +%s > $L/t0; cd $S"
        echo "B=\$(( \$(cat $L/t0) + $GATE_QUICK_S ))"
        echo "lim() { local left=\$(( B - \$(date +%s) )); [ \$left -gt 0 ] || return 124; timeout \$left \"\$@\"; }"
        echo "{ lim cargo check $scope --all-targets --color never; } > $L/build.log 2>&1 || { r=\$?; [ \$r -eq 124 ] && exit 124; exit 90; }"
        echo "echo BUILD OK >> $L/build.log; date +%s > $L/t1; : > $L/crate-tests.log"
        if [ "$tests" = 1 ]; then
            while IFS= read -r line; do [ -n "$line" ] || continue
                echo "echo '--- cargo test $line' >> $L/crate-tests.log; lim cargo test $line --color never >> $L/crate-tests.log 2>&1 || { r=\$?; [ \$r -eq 124 ] && exit 124; exit 92; }"
            done < <(quick_tests)
        fi
        echo "date +%s > $L/t2"
    } > "$sh"
    rm -f "$L/t0" "$L/t1" "$L/t2"
    spira-tool heavy --cpu -n "$name" -t $((GATE_QUICK_S + 60)) -- "$(cygpath -m "$BASH")" "$sh" > "$log" 2>&1 || rc=$?
    if [ "$(awk '{print $1}' "$L/owner" 2>/dev/null)" != "$$" ]; then
        infra=1; fclass=killed; echo "GATE KILLED: another gate took slot $slot over while this one ran: run it again"; return 1
    fi
    local t0=$(cat "$L/t0" 2>/dev/null || echo $t) t1=$(cat "$L/t1" 2>/dev/null || date +%s) t2=$(cat "$L/t2" 2>/dev/null || date +%s)
    echo "GATE QUEUE $name: waited $((t0 - t)) s, check $((t1 - t0)) s, tests $((t2 - t1)) s"
    if ! grep -q "^BUILD OK" "$L/build.log" 2>/dev/null; then report_fail $rc "$L/build.log" "$name cargo check"; return 1; fi
    gate_mark check
    if [ $rc -eq 92 ]; then fclass=failed; echo "GATE FAILED: tests"; grep -E "^--- cargo test|^test .*FAILED|^failures:|panicked|test result: FAILED" "$L/crate-tests.log" | head -n 20; return 1; fi
    [ $rc -eq 0 ] || { report_fail $rc "$log" "$name"; return 1; }
    gate_mark tests
    return 0
}

# Merge main into the branch and re-check the result (cargo check only, no tests) as job $1. When everything main
# changed since the branch last had it is outside the build (no_build_path), or independent of the branch's crates
# (crates_disjoint), the merged code is what was just checked: lint only.
catch_up() {
    local base f code=0 bf mf
    base=$(git merge-base main HEAD)
    bf=$(git diff --name-only "$base" HEAD)   # what the branch changed, before main is merged in
    git merge --no-edit main || { git merge --abort; echo "main conflicts with $b: merge main yourself and run just land-self again"; exit 1; }
    tips=("$(git rev-parse HEAD)")
    mf=$(git diff --name-only "$base" main)
    for f in $mf; do no_build_path "$f" || { code=1; break; }; done
    slot_checkout "$(git rev-parse HEAD)"
    if [ $code -eq 1 ] && crates_disjoint "$(meta_cached)" "$bf" "$mf"; then
        echo "main changed only crates the branch's crates neither use nor are used by: both sides were built already, no rebuild; lint only"
        built=0
    elif [ $code -eq 1 ]; then
        scope=$(SCOPE_FILES="$bf"$'\n'"$mf" land_scope); gate_quick "$1" 0 || fail_exit; built=0
    else
        echo "main changed only files outside the build since this branch last had it: lint only"
    fi
    gate_lint || { echo "GATE FAILED: lint or bvcheck"; exit 1; }
}

# Crate graph (name, dir, path deps of every crate), cached per main hash in run/gate-meta/. Valid for the merged
# tree because catchup_disjoint refuses any change to a Cargo.toml.
meta_cached() {
    local f="$M/run/gate-meta/$(git rev-parse main).txt"
    if [ ! -s "$f" ]; then
        mkdir -p "$M/run/gate-meta"; land_meta | tr -d '\r' > "$f.$$" && mv -f "$f.$$" "$f"
        find "$M/run/gate-meta" -name '*.txt' -mtime +2 -delete 2>/dev/null || true
    fi
    cat "$f"
}

# Is what main changed ($2, file list) independent of what the branch changed ($1)? True only when every changed
# file belongs to a crate, no Cargo.toml or Cargo.lock moved, no crate changed on both sides, and neither side's
# crates are in the other side's dependency closure (dependencies, dev-dependencies, path deps). wts-app depends
# on nearly everything, so a branch touching it, or main touching anything it uses, rebuilds.

# After a landing at $h: the desktop build (the gate already built the land ots.exe of this tree), then the
# main watch. The window drive check runs on main only when what landed since the last watched commit touches
# drawing, streaming or the frame loop (DRAW_PATHS), at most every 30 minutes. A run killed at the cap is
# reported and left for the next landing; it is not recorded as a failure.
after_land() {
    local h=$1 last now lasth drawn shots rc out
    if [ $built -eq 0 ]; then echo "fast gate class ($gclass): no new ots.exe, desktop copy and main watch skipped; the next full landing covers them"; return 0; fi
    step=desktop-copy
    cp "$CARGO_TARGET_DIR/land/ots.exe" A:/dev/ots-play/ots.exe.new && mv -f A:/dev/ots-play/ots.exe.new A:/dev/ots-play/ots.exe && git -C "$M" log -1 --format='%h %s' > A:/dev/ots-play/build.txt || echo "desktop build in use, not refreshed"
    gate_mark desktop-copy
    step=main-watch
    echo "GATE TOTAL before main watch: $((SECONDS - gate_start)) s"
    last=$(cat "$M/run/main-watch.stamp" 2>/dev/null || echo 0); now=$(date +%s)
    lasth=$(awk '{print $4}' "$M/run/main-watch.log" 2>/dev/null | tail -n 1)
    git -C "$M" cat-file -e "${lasth:-none}^{commit}" 2>/dev/null || lasth=""
    drawn=$(git -C "$M" diff --name-only "${lasth:-$h~1}" "$h" | grep -E "$DRAW_PATHS" | head -n 3 || true)
    if [ -z "$drawn" ]; then
        echo "main watch: nothing drawn changed since ${lasth:-the last landing}, no window run"; return 0
    fi
    if [ $((now - last)) -lt 1800 ]; then
        echo "main watch: drawing changed ($(echo $drawn)) but the last watch is under 30 minutes old; the next landing runs it"; return 0
    fi
    echo "$now" > "$M/run/main-watch.stamp"
    echo "main watch is due (drawing changed: $(echo $drawn)): running the window drive check on $h"
    shots="$M/run/watch-shots/$h"; mkdir -p "$shots"; rc=0
    # The watch runs a copy of ots.exe, so the gate slot is free for the next landing while it waits for the GPU
    # (12-10: two finished landings held slots 2 and 3 for 1.5 h in the GPU queue).
    local exe="$G/watch-$h.exe"
    if cp "$CARGO_TARGET_DIR/land/ots.exe" "$exe"; then release_slot; else exe="$CARGO_TARGET_DIR/land/ots.exe"; fi
    spira-tool heavy --gpu -n "wts-drive-run-$h" -t 240 -- "$exe" play --spot barstow --script --hidden --mute --vsync --size 960x540 --deadline 200 --shots "$shots" > "$shots/out.txt" 2> "$shots/err.txt" || rc=$?
    [ "$exe" = "$G/watch-$h.exe" ] && rm -f "$exe"
    out=$(grep -hE "PLAY (PASS|FAIL)|frame time|not in the store" "$shots/out.txt" "$shots/err.txt" || true); echo "$out"
    if [ $rc -eq 124 ] && ! echo "$out" | grep -q "PLAY "; then
        echo "main watch KILLED at the 240 s queue cap before the drive ended: not a failure; the next landing runs it again"; rm -f "$M/run/main-watch.stamp"
    elif echo "$out" | grep -q "PLAY PASS" && echo "$out" | grep -q "models not in the store 0, textures not in the store 0, materials not in the store 0"; then
        echo "$(date '+%F %H:%M') PASS $h" >> "$M/run/main-watch.log"
    else
        echo "$(date '+%F %H:%M') FAIL $h" >> "$M/run/main-watch.log"
        { echo "BLOCKED $h main watch: the window drive check fails on main."; echo "Last pass: $(grep PASS "$M/run/main-watch.log" | tail -1)"; echo "$out"; tail -n 20 "$shots/err.txt"; echo "Landings since the last pass:"; git -C "$M" log --first-parent --format='%h %s' -12; } > "$M/run/done/MAIN-WATCH-FAILED.md"
        echo "MAIN WATCH FAILED on $h. Your landing stays. Message the coordinator now with this line and run/done/MAIN-WATCH-FAILED.md. To re-check, build $h itself in a throwaway worktree (no uncommitted edits) and run the check alone in the GPU queue."
    fi
}

# run/land.lock (tools/gate/lib.sh): one landing at a time; a lock left by a dead holder or a reboot is taken over.
take_land_lock() {
    step=land-lock-wait
    take_lock "$M/run/land.lock" "${b:-batch}" 10 || exit 1
    held_land=1; gate_mark land-lock-wait
}
release_land() { if [ $held_land -eq 1 ]; then rm -rf "$M/run/land.lock"; held_land=0; fi; }

# Every run ends here: clean up, then the last line is LANDED <hash> (exit 0) or FAILED <step> (non-zero);
# a run that leaves a tip off main never returns 0.
on_exit() {
    local rc=$? v=0
    trap - EXIT
    if [ -n "$W" ]; then cd "$M"; git -C "$M" worktree remove --force "$W" >/dev/null 2>&1 || rm -rf "$W"; git -C "$M" worktree prune; fi
    release_land; release_slot
    case "$mode" in dry|batchdry|full) gate_verdict "$M" "$rc" "$step" dry "${tips[@]+"${tips[@]}"}" || v=$? ;;
        *) gate_verdict "$M" "$rc" "$step" land "${tips[@]+"${tips[@]}"}" || v=$? ;; esac
    [ -n "${step:-}" ] && gate_log_final "$M/run/gate-log.jsonl" "$mode" "${b:-batch}" "$rc" "$v" "$fclass" "$step" "$((SECONDS - gate_start))"
    exit $v
}
trap on_exit EXIT

# ---------------------------------------------------------------- full check (just full-check, called by just publish)
# The whole suite on main HEAD in a gate slot: lint, every crate's tests (cargo test --workspace), both job simulations
# and the window drive check. Lands nothing. A pass is stamped in run/full-check.ok with the main hash; a run on a hash
# that is already stamped returns at once. Exit 0 pass, 1 failure, 3 the PC (killed or out of memory: run it again).
if [ "$mode" = full ]; then
    b=full-check; ok="$M/run/full-check.ok"; okname=full-check; step=checks
    [ $bcheck -eq 1 ] && { b=batch-check; ok="$M/run/batch-check.ok"; okname=batch-check; }
    h=$(git -C "$M" rev-parse main)
    gate_log_start "$M/run/gate-log.jsonl" full "$b" $$
    if [ "$(cat "$ok" 2>/dev/null)" = "$h" ]; then echo "${okname^^} already passed on $h"; exit 0; fi
    last=""; drawn=1; SCOPE_FILES=""; scope=--workspace
    if [ $bcheck -eq 0 ]; then
        # Carry forward (docs-only since the last pass): the stamp names an ancestor of this hash and every file changed
        # since is one the build never reads (no_build_path, the land gate's docs class): lint only, then stamp.
        prev=$(cat "$ok" 2>/dev/null || true)
        if [ -n "$prev" ] && git -C "$M" merge-base --is-ancestor "$prev" "$h" 2>/dev/null; then
            cf=$(git -C "$M" diff --name-only "$prev" "$h"); nb=0; for f in $cf; do no_build_path "$f" || { nb=1; break; }; done
            if [ $nb -eq 0 ]; then
                n=$(echo "$cf" | grep -c . || true)
                step=slot-wait; open_slot; step=slot-checkout; slot_checkout "$h" || exit 1
                step=lint; gate_lint || { echo "GATE FAILED: lint or bvcheck"; exit 1; }
                echo "$h" > "$ok"; release_slot
                echo "FULL-CHECK PASS (carried from $(git -C "$M" rev-parse --short "$prev"), docs-only: $n files)"; exit 0
            fi
        fi
    fi
    if [ $bcheck -eq 1 ]; then
        # The hourly batch (owner 12-11): one release build of main and the full tests of the crates changed (and
        # their dependents) since the last good batch; both job simulations; the window drive check only when a
        # drawing path changed. A failure bisects over the landings since the last good batch and reverts the bad one.
        last=$(cat "$ok" 2>/dev/null || true)
        if [ -n "$last" ] && git -C "$M" merge-base --is-ancestor "$last" "$h" 2>/dev/null; then
            SCOPE_FILES=$(git -C "$M" diff --name-only "$last" "$h")
            nb=0; for f in $SCOPE_FILES; do no_build_path "$f" || { nb=1; break; }; done
            [ $nb -eq 1 ] || { echo "$h" > "$ok"; echo "BATCH CHECK PASS on $h: only files outside the build changed since $last"; exit 0; }
            echo "$SCOPE_FILES" | grep -qE "$DRAW_PATHS" || drawn=0
        else last=""; fi
    fi
    # One batch run on commit $1 in a slot: lint, build, tests of the scope, both job simulations. 0 pass, 1 fail, 3 the PC.
    batch_run() {
        local c=$1; infra=0
        step=slot-checkout; slot_checkout "$c" || return 1
        step=lint; gate_lint || { echo "GATE FAILED: lint or bvcheck"; return 1; }
        gate_mark lint-bvcheck
        if [ $bcheck -eq 1 ] && [ -n "$last" ]; then scope=$(cd "$S" && SCOPE_FILES="$SCOPE_FILES" land_scope) || return 1; fi
        echo "batch scope: $scope"
        step=tests-and-simulations
        GATE_RUN_TESTS=1 gate_job "$okname" 1 || { [ $infra -eq 1 ] && return 3; return 1; }
        return 0
    }
    step=slot-wait; open_slot
    rc=0; batch_run "$h" || rc=$?
    if [ $rc -ne 0 ] && [ $bcheck -eq 1 ] && [ -n "$last" ] && [ $rc -eq 1 ]; then
        # first bad landing on main's first-parent line since the last good batch (binary search, each step one release gate run)
        mapfile -t cs < <(git -C "$M" rev-list --first-parent --reverse "$last..$h")
        lo=0; hi=$((${#cs[@]} - 1))
        while [ $lo -lt $hi ]; do
            mid=$(( (lo + hi) / 2 )); r=0; batch_run "${cs[$mid]}" || r=$?
            [ $r -eq 3 ] && { echo "BATCH CHECK STOPPED: the PC failed the gate during the bisect: run just batch-check again"; exit 3; }
            if [ $r -eq 0 ]; then lo=$((mid + 1)); else hi=$mid; fi
        done
        bad=${cs[$lo]}; sub=$(git -C "$M" log -1 --format='%h %s' "$bad")
        echo "BATCH CHECK: first bad landing is $sub"
        step=revert; take_land_lock; main_clean "$M" || exit 1
        pm=""; [ "$(git -C "$M" rev-list --parents -n1 "$bad" | wc -w)" -gt 2 ] && pm="-m 1"
        if git -C "$M" -c user.name=finalpantasy -c user.email=finalpantasy@users.noreply.github.com revert $pm --no-edit "$bad" >/dev/null 2>&1; then
            act="reverted on main as $(git -C "$M" log -1 --format=%h)"
        else git -C "$M" revert --abort >/dev/null 2>&1 || true; act="revert FAILED (conflict): revert it by hand"; fi
        mkdir -p "$M/run/done"
        echo "$(date '+%Y-%m-%d %H:%M') batch-check: $sub broke the batch (see $G/slot$slot/$okname.log); $act" >> "$M/run/done/BATCH-FAILED.md"
        release_land; echo "$act"; exit 1
    fi
    [ $rc -eq 0 ] || { [ $rc -eq 3 ] && exit 3; exit 1; }
    if [ $bcheck -eq 1 ] && [ -f "$CARGO_TARGET_DIR/land/ots.exe" ]; then
        cp "$CARGO_TARGET_DIR/land/ots.exe" A:/dev/ots-play/ots.exe.new 2>/dev/null && mv -f A:/dev/ots-play/ots.exe.new A:/dev/ots-play/ots.exe && git -C "$M" log -1 --format='%h %s' "$h" > A:/dev/ots-play/build.txt || echo "desktop build in use, not refreshed"
    fi
    if [ $drawn -eq 1 ]; then
        step=drive-check; shots="$M/run/watch-shots/full-$h"; mkdir -p "$shots"; rc=0
        exe="$G/full-$h.exe"; cp "$CARGO_TARGET_DIR/land/ots.exe" "$exe" || { echo "no ots.exe to drive"; exit 1; }
        release_slot
        spira-tool heavy --gpu -n "wts-full-check-$h" -t 240 -- "$exe" play --spot barstow --script --hidden --mute --vsync --size 960x540 --deadline 200 --shots "$shots" > "$shots/out.txt" 2> "$shots/err.txt" || rc=$?
        rm -f "$exe"
        out=$(grep -hE "PLAY (PASS|FAIL)|frame time|not in the store" "$shots/out.txt" "$shots/err.txt" || true); echo "$out"
        if [ $rc -eq 124 ] && ! echo "$out" | grep -q "PLAY "; then infra=1; echo "GATE KILLED: drive check hit the 240 s queue cap: run it again"; exit 3; fi
        echo "$out" | grep -q "PLAY PASS" && echo "$out" | grep -q "models not in the store 0, textures not in the store 0, materials not in the store 0" || { echo "GATE FAILED: window drive check"; tail -n 20 "$shots/err.txt"; exit 1; }
    else
        echo "no drawing path changed since the last good batch: window drive check skipped"
    fi
    [ "$(git -C "$M" rev-parse main)" = "$h" ] || echo "note: main moved to $(git -C "$M" rev-parse --short main) during the check; $h is what passed"
    echo "$h" > "$ok"
    echo "${okname^^} PASS on $h: $((SECONDS - gate_start)) s"
    exit 0
fi

# ---------------------------------------------------------------- one branch (land-self, land-gate)
if [ "$mode" = land ] || [ "$mode" = dry ]; then
    step=checks
    msg=""; nospec=""; specs=()
    usage='usage: just land-self ["<one line: what this adds>"] --spec <file> | --no-spec "<why>"'
    while [ $# -gt 0 ]; do
        case "$1" in
            --spec) [ -n "${2:-}" ] || { echo "$usage"; exit 1; }; specs+=("$2"); shift 2 ;;
            --no-spec) [ -n "${2:-}" ] || { echo "--no-spec needs a reason"; echo "$usage"; exit 1; }; nospec=$2; shift 2 ;;
            -*) echo "unknown option $1"; echo "$usage"; exit 1 ;;
            *) [ -z "$msg" ] || { echo "$usage"; exit 1; }; msg=$1; shift ;;
        esac
    done
    b=$(git branch --show-current)
    test -n "$b" && test "$b" != main || { echo "run from a worker branch"; exit 1; }
    test -z "$(git status --porcelain --untracked-files=no)" || { echo "commit your work first"; exit 1; }
    gate_log_start "$M/run/gate-log.jsonl" "$mode" "$b" $$
    git merge-base --is-ancestor main HEAD || { echo "merge main into $b first"; exit 1; }
    [ -n "$msg" ] || msg=$(git log -1 --no-merges --format=%s main..HEAD)
    if [ "$mode" = land ]; then step=spec; spec_gate - . main..HEAD "$nospec" "${specs[@]+"${specs[@]}"}" || exit 1; step=checks; fi
    tips=("$(git rev-parse HEAD)")
    echo "gate jobs: $gate_jobs"
    step=slot-wait; open_slot
    run_gate || fail_exit
    if [ "$mode" = dry ]; then drops_check . main HEAD "$msg" || exit 1; echo "GATE PASS (dry run, nothing landed): $((SECONDS - gate_start)) s"; exit 0; fi
    # Catch up with main before the lock (gate-speed 12-10: the locked recheck held run/land.lock for its queue
    # wait and build, so every landing waited on everyone else's rebuild). Up to 3 rounds outside the lock; the
    # locked recheck below then only runs when main moved again in the last round's few minutes.
    rounds=0
    while [ $rounds -lt 3 ] && ! git merge-base --is-ancestor main HEAD; do
        rounds=$((rounds + 1)); step=catch-up
        echo "main moved while you checked: merging it and re-running the build check (round $rounds, no lock held)"
        catch_up land-catchup; gate_mark catch-up
    done
    take_land_lock
    # Main moved under the lock (a direct commit to main, or a gate that predates the lock): merge it and run the
    # small checks for the newly merged range, once more by itself if it moved again; a real conflict fails at once.
    retries=0
    while ! git merge-base --is-ancestor main HEAD; do
        [ $retries -lt 2 ] || { echo "main keeps moving under the lock (2 retries): run just land-self again"; exit 1; }
        retries=$((retries + 1)); step=recheck
        echo "main moved again: merging it under the lock and re-running the checks for the newly merged range only (retry $retries)"
        catch_up land-recheck; gate_mark recheck
    done
    step=drops
    drops_check . main HEAD "$msg" || exit 1
    step=identity-scan
    identity_scan || exit 1
    step=spec
    spec_gate "$(spec_exe)" . main..HEAD "$nospec" "${specs[@]+"${specs[@]}"}" || exit 1
    if ! git merge-base --is-ancestor main HEAD; then
        step=recheck; echo "main moved during the scans: merging it and re-running the checks for the new range (retry)"
        catch_up land-recheck; gate_mark recheck; identity_scan || exit 1
        git merge-base --is-ancestor main HEAD || { echo "main moved again during the retry: run just land-self again"; exit 1; }
    fi
    step=merge
    main_clean "$M" || exit 1
    git -C "$M" merge --no-ff "$b" -m "$msg" -m "Co-Authored-By: Claude <noreply@anthropic.com>"
    land_log "$M/run/land.log" "$(git -C "$M" log -1 --format=%h)" "$b" "$SPEC_NOTE"
    git -C "$M" log --oneline -1
    release_land; gate_mark merge
    after_land "$(git -C "$M" log -1 --format=%h)"
    exit 0
fi

# ---------------------------------------------------------------- several branches (land-batch, coordinator)
step=checks
[ $# -ge 1 ] || { echo "usage: just land-batch <branch>[=message] <branch>[=message] ..."; exit 1; }
test "$(git -C "$M" branch --show-current)" = main || { echo "the main checkout is not on main: tell the coordinator"; exit 1; }
main_clean "$M" || exit 1
gate_log_start "$M/run/gate-log.jsonl" "$mode" batch $$
names=(); msgs=(); dropped=()
for a in "$@"; do
    n=${a%%=*}; m=""; [ "$n" = "$a" ] || m=${a#*=}
    git -C "$M" rev-parse -q --verify "refs/heads/$n" >/dev/null || { dropped+=("$n: no such branch"); continue; }
    if git -C "$M" log --format='%an %ae %cn %ce' "main..$n" | grep -Ev "$IDENT" >/dev/null || git -C "$M" diff "main...$n" | grep '^+' | grep -qEf "$M/.git/info/pii-patterns"; then
        dropped+=("$n: identity scan failed"); continue
    fi
    [ -n "$m" ] || m="Land $n: $(git -C "$M" log -1 --format=%s "$n")"
    names+=("$n"); msgs+=("$m")
done
echo "gate jobs: $gate_jobs"
[ "$mode" = batchdry ] || take_land_lock
step=slot-wait; open_slot
base=$(git -C "$M" rev-parse main)
slot_checkout "$base"; ( cd "$S" && cargo build -q --profile land -p wts-lint --bin spec-lint ) || { echo "spec-lint does not build on main"; exit 1; }
ok_names=(); ok_msgs=()
for i in "${!names[@]}"; do
    if out=$(spec_gate "$(spec_exe)" "$M" "main..${names[$i]}" ""); then ok_names+=("${names[$i]}"); ok_msgs+=("${msgs[$i]}"); else dropped+=("${names[$i]}: $(echo "$out" | grep REFUSED | head -n 1)"); fi
done
names=("${ok_names[@]+"${ok_names[@]}"}"); msgs=("${ok_msgs[@]+"${ok_msgs[@]}"}")
W="$G/batch-$$"
git -C "$M" worktree add -q --detach "$W" "$base"
cd "$W"
# Merge the listed branches (indices into names) onto main in the throwaway worktree. A branch that conflicts
# with main or the ones before it is dropped from names (and the merge starts over without it).
conflicted=""
merge_set() {
    local i
    conflicted=""
    git checkout -q -f --detach "$base"; git clean -fdq
    for i in "$@"; do
        if ! git merge -q --no-ff --no-edit -m "${msgs[$i]}" -m "Co-Authored-By: Claude <noreply@anthropic.com>" "${names[$i]}" >/dev/null 2>&1; then
            git merge --abort 2>/dev/null || git reset -q --hard
            conflicted=$i; return 1
        fi
    done
}
# Gate the given set; 0 pass, 1 fails, 3 the PC failed (stop everything).
gate_set() {
    local rc=0
    echo "--- batch gate on: $(for i in "$@"; do printf '%s ' "${names[$i]}"; done)"
    merge_set "$@" || return 2
    infra=0; run_gate || rc=1
    [ $infra -eq 1 ] && return 3
    return $rc
}
keep=(); for i in "${!names[@]}"; do keep+=("$i"); done
while [ ${#keep[@]} -gt 0 ]; do
    rc=0; gate_set "${keep[@]}" || rc=$?
    if [ $rc -eq 2 ]; then
        dropped+=("${names[$conflicted]}: conflicts with main or the branches before it"); echo "dropped ${names[$conflicted]}: merge conflict"
        nk=(); for i in "${keep[@]}"; do [ "$i" = "$conflicted" ] || nk+=("$i"); done; keep=("${nk[@]}"); continue
    fi
    [ $rc -eq 3 ] && { echo "BATCH STOPPED: the PC failed the gate (killed or out of memory), nothing landed; run just land-batch again"; exit 3; }
    [ $rc -eq 0 ] && break
    # Bisect over the branches: the shortest failing prefix ends in the branch that broke the gate.
    lo=1; hi=${#keep[@]}
    while [ $lo -lt $hi ]; do
        mid=$(( (lo + hi) / 2 )); r=0; gate_set "${keep[@]:0:$mid}" || r=$?
        [ $r -eq 3 ] && { echo "BATCH STOPPED: the PC failed the gate during the bisect, nothing landed; run just land-batch again"; exit 3; }
        if [ $r -eq 0 ]; then lo=$((mid + 1)); else hi=$mid; fi
    done
    bad=${keep[$((lo - 1))]}
    echo "BATCH: ${names[$bad]} breaks the gate (the branches before it pass together)"
    dropped+=("${names[$bad]}: breaks the gate (lint, build or a job simulation); rerun land-self on it to see why")
    keep=("${keep[@]:0:$((lo - 1))}" "${keep[@]:$lo}")
done
echo "=== batch result"
for d in "${dropped[@]+"${dropped[@]}"}"; do echo "NOT LANDED $d"; done
[ ${#keep[@]} -gt 0 ] || { step="batch (no branch passes)"; exit 1; }
for i in "${keep[@]}"; do echo "PASSES ${names[$i]}"; tips+=("$(git -C "$M" rev-parse "${names[$i]}")"); done
if [ "$mode" = batchdry ]; then echo "BATCH PASS (dry run, nothing landed): $((SECONDS - gate_start)) s"; exit 0; fi
step=merge
test "$(git -C "$M" rev-parse main)" = "$base" || { echo "main moved while the batch held the land lock: tell the coordinator"; exit 1; }
step=spec; notes=()
for i in "${keep[@]}"; do
    spec_gate "$(spec_exe)" "$M" "main..${names[$i]}" "" || { echo "${names[$i]}: its spec changed while the batch gated; run land-batch without it"; exit 1; }
    notes+=("$SPEC_NOTE")
done
step=merge
git -C "$M" merge -q --ff-only "$(git rev-parse HEAD)"
n=0; for i in "${keep[@]}"; do land_log "$M/run/land.log" "$(git -C "$M" log -1 --format=%h)" "${names[$i]}" "${notes[$n]}"; n=$((n + 1)); done
git -C "$M" log --oneline -1
cd "$M"; git -C "$M" worktree remove --force "$W" >/dev/null 2>&1 || true; W=""
release_land; gate_mark merge
after_land "$(git -C "$M" log -1 --format=%h)"
exit 0
