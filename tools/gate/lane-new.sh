#!/usr/bin/env bash
# just lane-new <name> [seed-target-dir]: branch claude/<name> and worktree A:/dev/wts-wt/<name> from local main, plus
# a target dir A:/dev/wts-targets/<name> seeded from a finished warm target (default gate-slot1), so the first
# build is a rebuild of the workspace crates only, not a cold build of every dependency (a cold wts-app build never
# finishes in 580 s under load). Only the `land` and `release` profile dirs are copied (debug is ~20 GB and the lane
# gate uses `land`); an `incremental` dir over INC_MAX_MB is skipped because it is rebuilt per crate in minutes and
# is the part that bloats (gate-slot1: 0 MB today; other targets reach several GB).
set -euo pipefail
name=${1:-}; seed=${2:-${OTS_LANE_SEED:-A:/dev/wts-targets/gate-slot1}}
INC_MAX_MB=${INC_MAX_MB:-1500}
M=${OTS_MAIN:-A:/dev/world-truck-sim}; WT=${OTS_LANE_WT:-A:/dev/wts-wt}; TG=${OTS_LANE_TARGETS:-A:/dev/wts-targets}
case "$name" in ""|*[!A-Za-z0-9._-]*) echo "usage: just lane-new <name>   (letters, digits, . _ - only)"; exit 1 ;; esac
wt="$WT/$name"; tgt="$TG/$name"
git -C "$M" show-ref --verify --quiet "refs/heads/claude/$name" && { echo "branch claude/$name exists: nothing done"; exit 1; }
[ -e "$wt" ] && { echo "worktree $wt exists: nothing done"; exit 1; }
[ -e "$tgt" ] && { echo "target dir $tgt exists: nothing done"; exit 1; }
[ -d "$seed" ] || { echo "seed target $seed missing"; exit 1; }
export MSYS2_ARG_CONV_EXCL="*"
undo() { git -C "$M" worktree remove --force "$wt" 2>/dev/null; git -C "$M" branch -D "claude/$name" >/dev/null 2>&1; rm -rf "$tgt"; echo "lane-new failed: undone"; }
trap 'rc=$?; [ $rc -eq 0 ] || undo' EXIT
git -C "$M" worktree add -q -b "claude/$name" "$wt" main
t0=$SECONDS; mkdir -p "$tgt"; cp "$seed/CACHEDIR.TAG" "$tgt/" 2>/dev/null || true
for p in land release; do
    [ -d "$seed/$p" ] || continue
    xd=()
    if [ -d "$seed/$p/incremental" ] && [ "$(du -sm "$seed/$p/incremental" | cut -f1)" -gt "$INC_MAX_MB" ]; then
        xd=(/XD "$(cygpath -w "$seed/$p/incremental")"); echo "skipping $p/incremental (over $INC_MAX_MB MB)"
    fi
    # robocopy exit codes 0-7 are success
    rc=0; robocopy "$(cygpath -w "$seed/$p")" "$(cygpath -w "$tgt/$p")" /E /COPY:DAT /DCOPY:T /MT:16 /R:1 /W:1 /NFL /NDL /NJH /NJS /NP "${xd[@]}" >/dev/null || rc=$?
    [ $rc -lt 8 ] || { echo "copy of $p failed (robocopy $rc)"; exit 1; }
done
echo "seeded $tgt from $seed in $((SECONDS - t0)) s"
echo "worktree: $wt   branch: claude/$name"
echo "export CARGO_TARGET_DIR=$tgt"
echo "export RUSTC_WRAPPER="
echo "export CARGO_INCREMENTAL=1"
