#!/usr/bin/env bash
# Tests of the gate: stale locks are taken over and logged, live ones are not; the verdict line; the spec check; spec-lint.
# Usage: bash tools/gate/test.sh   (just gate-test). Prints PASS or the failed case; exit 0 or 1.
set -uo pipefail
. "$(dirname "$0")/lib.sh"
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
export LOCK_LOG="$T/takeover.log"
fails=0
check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi; }
boot=$(boot_time)
bash -c 'exit 0' & dead=$!; wait $dead

# 1. holder PID gone
mkdir "$T/a.lock"; echo "$dead $(date +%s) $boot gone-lane" > "$T/a.lock/owner"
timeout 20 bash -c ". '$(dirname "$0")/lib.sh'; take_lock '$T/a.lock' tester 1" >/dev/null
check "dead PID: lock taken over" '[ "$(awk "{print \$4}" "$T/a.lock/owner")" = tester ]'
check "dead PID: takeover logged" 'grep -q "took over $T/a.lock: holder PID $dead is gone" "$LOCK_LOG"'

# 2. taken before a reboot (live PID: ours, which a reboot could have reused)
mkdir "$T/b.lock"; echo "$$ $((boot - 3600)) $((boot - 3600)) pre-reboot-lane" > "$T/b.lock/owner"
timeout 20 bash -c ". '$(dirname "$0")/lib.sh'; take_lock '$T/b.lock' tester 1" >/dev/null
check "older boot: lock taken over" '[ "$(awk "{print \$4}" "$T/b.lock/owner")" = tester ]'
check "older boot: takeover logged" 'grep -q "took over $T/b.lock: taken before the PC restarted" "$LOCK_LOG"'

# 3. old-style lock (no owner file) made before this boot
mkdir "$T/c.lock"; touch -d "@$((boot - 600))" "$T/c.lock"
timeout 20 bash -c ". '$(dirname "$0")/lib.sh'; take_lock '$T/c.lock' tester 1" >/dev/null
check "no owner, before boot: taken over" '[ -f "$T/c.lock/owner" ]'

# 4. live holder in this boot: the waiter keeps waiting
mkdir "$T/d.lock"; echo "$$ $(date +%s) $boot live-lane" > "$T/d.lock/owner"
timeout 4 bash -c ". '$(dirname "$0")/lib.sh'; take_lock '$T/d.lock' tester 1" >/dev/null; rc=$?
check "live holder: still waiting after 4 s" '[ $rc -eq 124 ] && grep -q live-lane "$T/d.lock/owner"'

# 5. old-style lock made now (an old recipe landing in progress): not taken
mkdir "$T/e.lock"
timeout 4 bash -c ". '$(dirname "$0")/lib.sh'; take_lock '$T/e.lock' tester 1" >/dev/null; rc=$?
check "no owner, this boot: still waiting" '[ $rc -eq 124 ] && [ ! -f "$T/e.lock/owner" ]'

# 6. slots: slot 1 live, slot 2 stale -> slot 2
mkdir "$T/s1.lock" "$T/s2.lock"; echo "$$ $(date +%s) $boot live" > "$T/s1.lock/owner"; echo "$dead $(date +%s) $boot gone" > "$T/s2.lock/owner"
got=$(timeout 20 bash -c ". '$(dirname "$0")/lib.sh'; take_any_lock '$T/s' 2 tester" 2>/dev/null)
check "slots: the stale slot 2 is taken" '[ "$got" = 2 ] && grep -q live "$T/s1.lock/owner"'

# 6b. slots are served in arrival order: an older live waiter's ticket blocks a free slot; a dead waiter's does not
rm -rf "$T"/q*; mkdir -p "$T/q.queue/0000000000000000001-1"; echo "$$ $(date +%s) $boot older" > "$T/q.queue/0000000000000000001-1/owner"
timeout 5 bash -c ". '$(dirname "$0")/lib.sh'; take_any_lock '$T/q' 1 tester" >/dev/null 2>&1; rc=$?
check "slot queue: an older live waiter goes first" '[ $rc -eq 124 ] && [ ! -d "$T/q1.lock" ]'
echo "$dead $(date +%s) $boot older" > "$T/q.queue/0000000000000000001-1/owner"
got=$(timeout 20 bash -c ". '$(dirname "$0")/lib.sh'; take_any_lock '$T/q' 1 tester" 2>/dev/null)
check "slot queue: a dead waiter's ticket is dropped, the slot taken" '[ "$got" = 1 ] && [ -z "$(ls "$T/q.queue")" ]'

# 7. verdict: a run that "succeeded" but left the tip off main must fail (the GPS lane's silent exit 0)
R="$T/repo"; git init -q -b main "$R"; git -C "$R" -c user.name=t -c user.email=t@t commit -q --allow-empty -m base
git -C "$R" checkout -q -b lane; git -C "$R" -c user.name=t -c user.email=t@t commit -q --allow-empty -m work; tip=$(git -C "$R" rev-parse HEAD); git -C "$R" checkout -q main
out=$(gate_verdict "$R" 0 merge land "$tip"); rc=$?
check "verdict: rc 0 but tip not on main -> FAILED, non-zero" '[ $rc -ne 0 ] && echo "$out" | grep -q "^FAILED merge (not on main: $tip)"'
out=$(gate_verdict "$R" 3 build land "$tip"); rc=$?
check "verdict: keeps a killed run's exit 3" '[ $rc -eq 3 ] && echo "$out" | grep -q "^FAILED build"'
git -C "$R" merge -q --no-ff -m land lane
out=$(gate_verdict "$R" 0 main-watch land "$tip"); rc=$?
check "verdict: tip on main -> LANDED <hash>, 0" '[ $rc -eq 0 ] && [ "$out" = "LANDED $(git -C "$R" rev-parse --short main)" ]'
out=$(gate_verdict "$R" 0 merge land); rc=$?
check "verdict: nothing to land -> non-zero" '[ $rc -ne 0 ] && echo "$out" | grep -q "^FAILED"'

# 8. the first gate's owner format "<pid> <taken> <who>": a live one is kept, one taken before this boot is not
mkdir "$T/f.lock"; echo "$$ $(date +%s) v1-live" > "$T/f.lock/owner"
timeout 4 bash -c ". '$(dirname "$0")/lib.sh'; take_lock '$T/f.lock' tester 1" >/dev/null; rc=$?
check "first-gate owner, live: still waiting" '[ $rc -eq 124 ] && grep -q v1-live "$T/f.lock/owner"'
mkdir "$T/g.lock"; echo "$$ $((boot - 900)) v1-old" > "$T/g.lock/owner"
timeout 20 bash -c ". '$(dirname "$0")/lib.sh'; take_lock '$T/g.lock' tester 1" >/dev/null
check "first-gate owner, before boot: taken over" '[ "$(awk "{print \$4}" "$T/g.lock/owner")" = tester ]'
# 9. the first gate reads field 2 as the time taken (takes over past 2700 s): a new owner must look fresh to it
( . "$(dirname "$0")/lib.sh"; take_lock "$T/h.lock" tester 1 )
t2=$(awk '{print $2}' "$T/h.lock/owner")
check "new owner: field 2 is the time taken" '[ $(( $(date +%s) - t2 )) -lt 60 ]'

# 10. the spec check: land only on a COMPLETE spec, read at land time (the real spec-lint, throwaway specs)
here=$(cd "$(dirname "$0")" && pwd)
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-A:/dev/wts-targets/gate-test}
if ! (cd "$here/../.." && cargo build -q --profile land -p wts-lint --bin spec-lint); then echo "FAIL spec-lint does not build"; exit 1; fi
lint="$CARGO_TARGET_DIR/land/spec-lint.exe"
mkdir "$T/specs"; export OTS_SPEC_DIR=$(cygpath -m "$T/specs")
header='- **Coverage:** 1/1\n- **Open checks:** none\n- **Acceptance:** 3 m\n'
printf -- "# a\n- **Status: COMPLETE (12-08).**\n$header" > "$T/specs/done.md"
printf -- "# b\n- **Status: INCOMPLETE (reopened).** Before that: COMPLETE\n$header" > "$T/specs/open.md"
g() { git -C "$R" -c user.name=t -c user.email=t@t "$@"; }
branch() { g checkout -q main; g checkout -q -b "$1"; g commit -q --allow-empty -m "$2"; }
branch plain "work"
branch says-open "$(printf 'work\n\nSpec: open.md\n\nCo-Authored-By: t <t@t>')"
branch says-done "$(printf 'work\n\nSpec: done.md')"
branch says-two "$(printf 'work\n\nSpec: done.md, open.md (R1-R4)')"
g checkout -q main
sg() { spec_gate "$lint" "$R" "main..$1" "${@:2}"; }
out=$(sg says-open ""); rc=$?
check "spec: INCOMPLETE trailer refused with the reason" '[ $rc -ne 0 ] && echo "$out" | grep -q "REFUSED: spec open.md:2 is not COMPLETE"'
check "spec: a comma list names every file" 'out=$(sg says-two ""); [ $? -ne 0 ] && echo "$out" | grep -q "spec open.md" && echo "$out" | grep -q "done.md"'
check "spec: COMPLETE trailer passes" 'sg says-done "" >/dev/null && [ "$SPEC_NOTE" = "spec: done.md COMPLETE" ]'
check "spec: --spec COMPLETE passes" 'sg plain "" done.md >/dev/null'
check "spec: --spec INCOMPLETE refused" '! sg plain "" open.md >/dev/null'
check "spec: one open spec among two refuses" '! sg says-done "" open.md >/dev/null'
check "spec: --no-spec passes and its reason is the note" 'sg plain "gate tooling" >/dev/null && [ "$SPEC_NOTE" = "no-spec: gate tooling" ]'
land_log "$T/land.log" abc123 plain "$SPEC_NOTE"
check "spec: the reason is in the land log" 'grep -q "abc123 plain no-spec: gate tooling$" "$T/land.log"'
out=$(sg plain ""); rc=$?
check "spec: nothing named is refused" '[ $rc -ne 0 ] && echo "$out" | grep -q "REFUSED: name the spec"'
check "spec: a reason that says inferred or guess is refused" '! sg plain "values INFERRED from the rows" >/dev/null && ! sg plain "a guess for now" >/dev/null && ! sg says-open "partial: open.md guessed" >/dev/null'
check "spec: --no-spec cannot hide a Spec: line" '! sg says-open "tooling" >/dev/null'
check "spec: a partial: reason lands over an INCOMPLETE Spec: line and names it" 'sg says-open "partial: open.md R1 R2" >/dev/null && [ "$SPEC_NOTE" = "no-spec: partial: open.md R1 R2 (specs named: open.md)" ]'
check "spec: a batch: reason lands over Spec: lines" 'sg says-open "batch: a b c" >/dev/null'
check "spec: a missing file is refused" '! sg plain "" nope.md >/dev/null'
printf 'Status: COMPLETE\n' > "$T/outside.md"
check "spec: a file outside the spec folder is refused" '! sg plain "" ../outside.md >/dev/null'
check "spec: start of a run only checks the choice" 'spec_gate - "$R" main..says-open "" >/dev/null'
sed -i 's/Status: COMPLETE/Status: INCOMPLETE/' "$T/specs/done.md"
check "spec: reopened after the start is refused at land time" '! sg says-done "" >/dev/null'

# 11. spec-lint: a clean spec passes, a bad one is named by file and line
printf -- "# c\nStatus: COMPLETE\n$header\n## 1. Rules\n- reach 3 m [code]\n" > "$T/specs/clean.md"
out=$("$lint" "$OTS_SPEC_DIR/clean.md"); rc=$?
check "spec-lint: clean spec, exit 0" '[ $rc -eq 0 ]'
printf -- "# d\nStatus: COMPLETE\n\n## 1. Rules\n- reach 3 m\n- we assume so\n- at 0x1400%s\n" 01000 > "$T/specs/bad.md"
out=$("$lint" "$OTS_SPEC_DIR/bad.md"); rc=$?
check "spec-lint: bad spec, exit 1" '[ $rc -eq 1 ]'
for want in 'bad.md:1: \[header\]' 'bad.md:5: \[untagged\]' 'bad.md:6: \[inferred\]' 'bad.md:7: \[address\]'; do
    check "spec-lint: $want" 'echo "$out" | grep -q "$want"'
done

# 12. one way in: only the gate merges to main, so no justfile recipe may (it would skip the spec check)
check "justfile: no recipe merges or moves main itself" '! grep -qE "^[[:space:]].*git( -C [^ ]+)? (merge|update-ref|branch -f)( |$)" "$here/../../justfile"'

# 13. a dirty main checkout: line endings only are restored and the landing goes on; a real edit stops it, named
C="$T/clean"; git init -q -b main "$C"; git -C "$C" config core.autocrlf false
printf 'a\r\nb\r\n' > "$C/Cargo.lock"; printf 'x\n' > "$C/f.rs"
git -C "$C" add . && git -C "$C" -c user.name=t -c user.email=t@t commit -q -m base
printf 'a\nb\n' > "$C/Cargo.lock"
out=$(main_clean "$C"); rc=$?
check "main_clean: line endings only, restored, exit 0" '[ $rc -eq 0 ] && echo "$out" | grep -q "restored Cargo.lock" && git -C "$C" diff --quiet'
printf 'y\n' > "$C/f.rs"
out=$(main_clean "$C"); rc=$?
check "main_clean: a real edit stops the landing and is named" '[ $rc -eq 1 ] && echo "$out" | grep -q "f.rs  last written"'

# 11. the gate log: one JSON line per run; a lock 2 h old is released only when its PID is dead
. "$(dirname "$0")/lib.sh"
GL="$T/gate-log.jsonl"
gate_log_line "$GL" land claude/x 0 "" lint 125; gate_log_line "$GL" land claude/y 3 killed 'build "q"' 600
check "gate log: pass line" 'sed -n 1p "$GL" | grep -q "\"result\":\"pass\",\"class\":\"pass\",\"step\":\"lint\",\"exit\":0,\"seconds\":125,\"minutes\":2.1"'
check "gate log: fail class and minutes" 'sed -n 2p "$GL" | grep -q "\"result\":\"fail\",\"class\":\"killed\".*\"minutes\":10.0"'
check "gate log: each line is one JSON object" '[ $(wc -l < "$GL") -eq 2 ] && ! grep -v "^{.*}$" "$GL" | grep -q .'
gate_log_final "$T/final.jsonl" land claude/w 0 1 "" slot-wait 5; gate_log_final "$T/final.jsonl" land claude/v 3 3 killed build 9; gate_log_final "$T/final.jsonl" land claude/u 0 0 "" lint 7
check "gate log: exit 0 but tip off main logs died and the verdict code" 'tail -n 3 "$T/final.jsonl" | sed -n 1p | grep -q "\"result\":\"fail\",\"class\":\"died\",\"step\":\"slot-wait\",\"exit\":1"'
check "gate log: a failed step keeps its class and code" 'tail -n 3 "$T/final.jsonl" | sed -n 2p | grep -q "\"class\":\"killed\".*\"exit\":3"'
check "gate log: a landed run still logs pass" 'tail -n 1 "$T/final.jsonl" | grep -q "\"result\":\"pass\",\"class\":\"pass\""'
gate_log_start "$GL" land claude/dead "$dead"; gate_log_start "$GL" land claude/live $$
gate_log_start "$GL" land claude/x $$; gate_log_line "$GL" land claude/x 0 "" main-watch 300
out=$(land_status "$GL" claude/dead); rc=$?
check "land status: start line, PID gone, no verdict = DIED, exit 1" '[ $rc -eq 1 ] && echo "$out" | grep -q "claude/dead: DIED (PID $dead gone"'
check "land status: start line, PID alive = RUNNING" 'land_status "$GL" claude/live | grep -q "claude/live: RUNNING"'
check "land status: a verdict after the start line wins" 'land_status "$GL" claude/x | grep -q "claude/x: pass at main-watch"'
check "land status: all branches, one line each" '[ $(land_status "$GL" | wc -l) -eq 4 ]'
mkdir "$T/i.lock"; echo "$dead $(( $(date +%s) - 7200 )) $boot old-dead" > "$T/i.lock/owner"
timeout 20 bash -c ". '$(dirname "$0")/lib.sh'; take_lock '$T/i.lock' tester 1" >/dev/null
check "2 h old lock, dead PID: released" '[ "$(awk "{print \$4}" "$T/i.lock/owner")" = tester ]'
mkdir "$T/j.lock"; echo "$$ $(( $(date +%s) - 7200 )) $boot old-live" > "$T/j.lock/owner"
timeout 4 bash -c ". '$(dirname "$0")/lib.sh'; take_lock '$T/j.lock' tester 1" >/dev/null; rc=$?
check "2 h old lock, live PID: never deleted" '[ $rc -eq 124 ] && grep -q old-live "$T/j.lock/owner"'

# 14. gate class (fast path): docs-only and tests-only skip the build; any other code, manifest, shader or asset does not
K="$T/class"; mkdir -p "$K/crates/wts-x/src" "$K/crates/wts-x/tests" "$K/docs"
printf '[package]\nname = "wts-x"\n' > "$K/crates/wts-x/Cargo.toml"
printf '#[cfg(test)]\nmod t_tests;\npub fn f() {}\n' > "$K/crates/wts-x/src/lib.rs"
printf '#[test] fn a() {}\n' > "$K/crates/wts-x/src/t_tests.rs"; printf 'x\n' > "$K/crates/wts-x/src/other.rs"
printf '#![cfg(test)]\n' > "$K/crates/wts-x/src/inner.rs"
cls() { (cd "$K" && printf '%s\n' "$@" | gate_classify); }
check "class: docs, root md, AGENTS.md" '[ "$(cls docs/a.md AGENTS.md README.md docs/x.png)" = docs ]'
check "class: a test dir file names its crate" '[ "$(cls docs/a.md crates/wts-x/tests/a.rs)" = "tests wts-x" ]'
check "class: cfg(test) mod file and #![cfg(test)] file" '[ "$(cls crates/wts-x/src/t_tests.rs crates/wts-x/src/inner.rs)" = "tests wts-x" ]'
check "class: a .rs outside tests is full" '[ "$(cls crates/wts-x/src/other.rs)" = full ] && [ "$(cls crates/wts-x/src/lib.rs docs/a.md)" = full ]'
check "class: Cargo.toml, lock, shader, asset, tools, justfile, nothing are full" '[ "$(cls crates/wts-x/Cargo.toml)" = full ] && [ "$(cls Cargo.lock)" = full ] && [ "$(cls crates/wts-x/shaders/a.glsl)" = full ] && [ "$(cls assets/a.png)" = full ] && [ "$(cls tools/gate/lib.sh)" = full ] && [ "$(cls justfile)" = full ] && [ "$(cls)" = full ]'
check "class: a deleted test-looking file is full" '[ "$(cls crates/wts-x/src/gone.rs)" = full ]'

# 15. drops gate: a land that loses lines main added since the fork fails unless a Drops-main line says why
D="$T/drops"; git init -q -b main "$D"; g() { git -C "$D" -c user.name=t -c user.email=t@t "$@"; }
seq 1 30 | sed 's/^/let own_line_/' > "$D/a.rs"; printf 'let keep_me = 1;\n' > "$D/b.rs"; g add -A; g commit -q -m base
g checkout -q -b lane; printf 'let lane_work = 2;\n' >> "$D/b.rs"; g commit -q -am lane1
g checkout -q main; { cat "$D/a.rs"; printf 'fn main_added_one() {}\nlet main_added_two = 7;\n'; } > "$D/a2" && mv "$D/a2" "$D/a.rs"; g commit -q -am main-adds
g checkout -q lane; g merge -q --no-edit main
check "drops: a normal merge (branch edits only its own lines) passes" 'drops_check "$D" main lane >/dev/null'
sed -i '/main_added/d' "$D/a.rs"; g commit -q -am "stale copy of a.rs"
out=$(drops_check "$D" main lane); rc=$?
check "drops: a branch that loses main's lines fails, naming the file" '[ $rc -ne 0 ] && echo "$out" | grep -q "^a.rs: 2 line(s)" && ! echo "$out" | grep -q "b.rs"'
check "drops: a Drops-main line in the land message accepts it" 'drops_check "$D" main lane "Drops-main: replaced by lane code" >/dev/null'
g commit -q --allow-empty -m "why" -m "Drops-main: rewritten in lane"
check "drops: a Drops-main line in a commit accepts it" 'drops_check "$D" main lane >/dev/null'

# catch-up skips the rebuild only for independent crate sets (crates_disjoint)
cm=$'wts-a crates/wts-a \nwts-b crates/wts-b wts-a\nwts-c crates/wts-c\nwts-app crates/wts-app wts-a wts-b wts-c'
check "disjoint: two unrelated crates" 'crates_disjoint "$cm" "crates/wts-c/src/x.rs" "crates/wts-b/src/y.rs docs/z.md"'
check "disjoint: main edits a crate the branch crate depends on: rebuild" '! crates_disjoint "$cm" "crates/wts-b/src/x.rs" "crates/wts-a/src/y.rs"'
check "disjoint: main edits a dependent of the branch crate: rebuild" '! crates_disjoint "$cm" "crates/wts-a/src/x.rs" "crates/wts-b/src/y.rs"'
check "disjoint: same crate on both sides: rebuild" '! crates_disjoint "$cm" "crates/wts-c/src/x.rs" "crates/wts-c/src/y.rs"'
check "disjoint: wts-app on one side, a dependency on the other: rebuild" '! crates_disjoint "$cm" "crates/wts-app/src/x.rs" "crates/wts-c/src/y.rs"'
check "disjoint: Cargo.toml moved: rebuild" '! crates_disjoint "$cm" "crates/wts-c/Cargo.toml" "crates/wts-b/src/y.rs"'
check "disjoint: a path no crate owns: rebuild" '! crates_disjoint "$cm" "crates/wts-c/src/x.rs" "shaders/a.glsl"'
check "disjoint: docs only on the branch side" 'crates_disjoint "$cm" "docs/a.md" "crates/wts-b/src/y.rs"'

# added_tests: names of the #[test] fns a diff adds
A="$T/at"; git init -q -b main "$A"; ga() { git -C "$A" -c user.name=t -c user.email=t@t "$@"; }
mkdir -p "$A/c"; printf '#[test]\nfn old_one() {}\nfn helper() {}\n' > "$A/c/a.rs"; ga add -A; ga commit -q -m base
printf '#[test]\nfn old_one() {}\nfn helper() {}\n#[test]\n#[ignore]\nfn new_two() {}\nfn not_a_test() {}\n#[test]\nfn new_three() {}\n' > "$A/c/a.rs"; ga commit -q -am add
check "added_tests: names the added tests only" '[ "$(cd "$A" && added_tests HEAD~1 c | tr "\n" " ")" = "new_three new_two " ]'

[ $fails -eq 0 ] && { echo "PASS gate tests"; exit 0; }
echo "$fails gate test(s) failed"; exit 1
