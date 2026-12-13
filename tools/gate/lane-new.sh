#!/usr/bin/env bash
# just lane-new <name> [seed-target-dir]: branch claude/<name> and worktree A:/dev/wts-wt/<name> from local main, plus
# a target dir A:/dev/wts-targets/<name> seeded from finished warm targets (vs-stock for release, gate-slot1 for land), so the first
# build is a rebuild of the workspace crates only, not a cold build of every dependency (a cold wts-app build never
# finishes in 580 s under load). Only the `land` and `release` profile dirs are copied (debug is ~20 GB and the lane
# gate uses `land`); an `incremental` dir over INC_MAX_MB is skipped because it is rebuilt per crate in minutes and
# is the part that bloats (gate-slot1: 0 MB today; other targets reach several GB).
set -euo pipefail
# An explicit dir (argument or OTS_LANE_SEED) feeds both profiles; otherwise each profile comes from the first of OTS_LANE_SEEDS
# that has it, so the first release build (vs-stock, ots) and the first land-gate build are both warm.
name=${1:-}; seed=${2:-${OTS_LANE_SEED:-}}; SEEDS=${OTS_LANE_SEEDS:-"A:/dev/wts-targets/vs-stock A:/dev/wts-targets/gate-slot1"}
INC_MAX_MB=${INC_MAX_MB:-1500}
M=${OTS_MAIN:-A:/dev/world-truck-sim}; WT=${OTS_LANE_WT:-A:/dev/wts-wt}; TG=${OTS_LANE_TARGETS:-A:/dev/wts-targets}
case "$name" in ""|*[!A-Za-z0-9._-]*) echo "usage: just lane-new <name>   (letters, digits, . _ - only)"; exit 1 ;; esac
wt="$WT/$name"; tgt="$TG/$name"
git -C "$M" show-ref --verify --quiet "refs/heads/claude/$name" && { echo "branch claude/$name exists: nothing done"; exit 1; }
[ -e "$wt" ] && { echo "worktree $wt exists: nothing done"; exit 1; }
[ -e "$tgt" ] && { echo "target dir $tgt exists: nothing done"; exit 1; }
[ -z "$seed" ] || [ -d "$seed" ] || { echo "seed target $seed missing"; exit 1; }
export MSYS2_ARG_CONV_EXCL="*"
undo() { git -C "$M" worktree remove --force "$wt" 2>/dev/null; git -C "$M" branch -D "claude/$name" >/dev/null 2>&1; rm -rf "$tgt"; echo "lane-new failed: undone"; }
trap 'rc=$?; [ $rc -eq 0 ] || undo' EXIT
git -C "$M" worktree add -q -b "claude/$name" "$wt" main
t0=$SECONDS; mkdir -p "$tgt"; used=""
for p in land release; do
    src=""
    if [ -n "$seed" ]; then [ -d "$seed/$p" ] && src=$seed; else for c in $SEEDS; do [ -d "$c/$p" ] && { src=$c; break; }; done; fi
    [ -n "$src" ] || continue
    [ -f "$tgt/CACHEDIR.TAG" ] || cp "$src/CACHEDIR.TAG" "$tgt/" 2>/dev/null || true
    used="$used $p<-$(basename "$src")"
    xd=()
    if [ -d "$src/$p/incremental" ] && [ "$(du -sm "$src/$p/incremental" | cut -f1)" -gt "$INC_MAX_MB" ]; then
        xd=(/XD "$(cygpath -w "$src/$p/incremental")"); echo "skipping $p/incremental (over $INC_MAX_MB MB)"
    fi
    # robocopy exit codes 0-7 are success
    rc=0; robocopy "$(cygpath -w "$src/$p")" "$(cygpath -w "$tgt/$p")" /E /COPY:DAT /DCOPY:T /MT:16 /R:1 /W:1 /NFL /NDL /NJH /NJS /NP "${xd[@]}" >/dev/null || rc=$?
    [ $rc -lt 8 ] || { echo "copy of $p failed (robocopy $rc)"; exit 1; }
done
[ -n "$used" ] || { echo "no warm target with a land or release dir (seeds: ${seed:-$SEEDS})"; exit 1; }
echo "seeded $tgt (${used# }) in $((SECONDS - t0)) s"
echo "worktree: $wt   branch: claude/$name"
echo "export CARGO_TARGET_DIR=$tgt"
echo "export RUSTC_WRAPPER="
echo "export CARGO_INCREMENTAL=1"
