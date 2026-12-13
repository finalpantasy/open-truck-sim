# Lock folders for the gate (sourced by tools/gate/land-self.sh; tested by tools/gate/test.sh).
# A lock is a folder made with mkdir (atomic); its `owner` file says "<pid> <taken> <boot> <who>": the bash PID
# of the holder, the PC's boot time (epoch seconds) and when it took the lock. A waiter takes a lock over when
# its holder is gone: the boot time is older than this boot (the PC restarted; 2026-12-08 a lock left by a
# reboot stalled 12 landings for 2 h), or the PID is dead, or (no owner file, an old-style lock) the folder is
# older than this boot. Every takeover is logged to $LOCK_LOG.

# This boot's time in epoch seconds, rounded to a minute so two reads agree.
boot_time() { local up; up=$(cut -d. -f1 /proc/uptime); echo $(( ( $(date +%s) - up ) / 60 * 60 )); }

# 0 when the lock folder $1 is stale; prints why.
lock_stale() {
    local dir=$1 o pid taken boot now_boot mt
    now_boot=$(boot_time)
    if [ ! -f "$dir/owner" ]; then
        mt=$(stat -c %Y "$dir" 2>/dev/null) || return 1
        [ "$mt" -lt "$now_boot" ] && { echo "no owner, made before this boot"; return 0; }
        return 1
    fi
    read -r pid taken boot _ < "$dir/owner" || true
    # The first gate (12-08, owner "<pid> <taken> <who>") reads field 2 as the time taken: keep that order.
    case "$boot" in ""|*[!0-9]*) boot=""; case "$taken" in ""|*[!0-9]*) ;; *) if [ "$taken" -lt "$now_boot" ]; then boot=$taken; fi ;; esac ;; esac
    if [ -n "$boot" ] && [ "$boot" -lt $((now_boot - 60)) ]; then echo "taken before the PC restarted (boot $boot, now $now_boot)"; return 0; fi
    if [ -n "$pid" ] && ! kill -0 "$pid" 2>/dev/null; then echo "holder PID $pid is gone"; return 0; fi
    return 1
}

# Take lock folder $1 for "$2" (who); wait while a live holder has it. $3: seconds between tries (default 10).
take_lock() {
    local dir=$1 who=$2 wait=${3:-10} why o
    while :; do
        if mkdir "$dir" 2>/dev/null; then echo "$$ $(date +%s) $(boot_time) $who" > "$dir/owner"; return 0; fi
        test -f "$dir" && { echo "$dir is a file, not a lock folder: tell the coordinator"; return 1; }
        if why=$(lock_stale "$dir"); then
            o=$(cat "$dir/owner" 2>/dev/null || echo "-")
            # Move the stale folder aside (only one waiter's mv succeeds); if what moved is not the lock we judged
            # stale, someone took it meanwhile: put it back.
            if mv "$dir" "$dir.stale.$$" 2>/dev/null; then
                if [ "$(cat "$dir.stale.$$/owner" 2>/dev/null || echo "-")" = "$o" ]; then
                    rm -rf "$dir.stale.$$"
                    echo "$(date '+%F %H:%M:%S') $who took over $dir: $why (owner was: $o)" | tee -a "${LOCK_LOG:-/dev/null}"
                    continue
                fi
                mv "$dir.stale.$$" "$dir" 2>/dev/null || true
            fi
        fi
        sleep "$wait"
    done
}

# Take the first free lock among $1.lock..$N: prints the slot number. Same takeover rules. Waiters are served in
# arrival order (gate-speed 12-10: every waiter polled every 10 s and the luckiest won, so one landing waited
# 35 min for a slot while later ones went first): each waiter leaves a ticket folder in $1.queue (named by its
# start time, owner file as a lock's) and only the oldest live ticket may take a slot; tickets of dead or
# pre-reboot waiters are removed by whoever meets them.
take_any_lock() {
    local base=$1 n=$2 who=$3 i why o q="$1.queue" t f first
    mkdir -p "$q"; t="$q/$(date +%s%N)-$$"
    mkdir "$t"; echo "$$ $(date +%s) $(boot_time) $who" > "$t/owner"
    while :; do
        [ -d "$t" ] || return 1
        first=""
        for f in "$q"/*; do
            [ -d "$f" ] || continue
            if [ "$f" != "$t" ] && lock_stale "$f" >/dev/null; then rm -rf "$f"; continue; fi
            first=$f; break
        done
        if [ "$first" = "$t" ]; then
            for i in $(seq 1 "$n"); do
                if mkdir "$base$i.lock" 2>/dev/null; then echo "$$ $(date +%s) $(boot_time) $who" > "$base$i.lock/owner"; rm -rf "$t"; echo "$i"; return 0; fi
                if why=$(lock_stale "$base$i.lock"); then
                    o=$(cat "$base$i.lock/owner" 2>/dev/null || echo "-")
                    if mv "$base$i.lock" "$base$i.lock.stale.$$" 2>/dev/null; then
                        if [ "$(cat "$base$i.lock.stale.$$/owner" 2>/dev/null || echo "-")" = "$o" ]; then
                            rm -rf "$base$i.lock.stale.$$"
                            echo "$(date '+%F %H:%M:%S') $who took over $base$i.lock: $why (owner was: $o)" >> "${LOCK_LOG:-/dev/null}"
                            echo "gate slot $i: took over a stale lock: $why" >&2
                        else
                            mv "$base$i.lock.stale.$$" "$base$i.lock" 2>/dev/null || true
                        fi
                    fi
                fi
            done
        fi
        sleep 2
    done
}

# One JSON line per gate run in $1 (run/gate-log.jsonl): when, mode, branch, outcome, fail class, step, minutes.
# gate_log_line <file> <mode> <branch> <rc> <class> <step> <seconds>. Class: pass, killed, oom, or failed (the step
# names lint, spec, identity, build ...). Never fails the gate.
gate_log_line() {
    local f=$1 mode=$2 br=$3 rc=$4 cls=$5 step=$6 secs=$7 res=fail
    [ "$rc" -eq 0 ] && { res=pass; cls=pass; }
    [ -n "$cls" ] || cls=failed
    step=${step//\"/\'}; br=${br//\"/\'}
    printf '{"time":"%s","mode":"%s","branch":"%s","result":"%s","class":"%s","step":"%s","exit":%s,"seconds":%s,"minutes":%s}\n' \
        "$(date '+%Y-%m-%dT%H:%M:%S')" "$mode" "$br" "$res" "$cls" "$step" "$rc" "$secs" "$(awk -v s="$secs" 'BEGIN{printf "%.1f", s/60}')" >> "$f" 2>/dev/null || true
    return 0
}

# The line a run logs when it exits (2026-12-10: a land-self killed while waiting for a slot logged "pass ... exit 0"
# from its raw step exit although nothing landed). <v> is the verdict exit code (0 only when the tip is on main):
# a non-zero verdict logs that code, and class "died" when the step itself returned 0.
# gate_log_final <file> <mode> <branch> <rc> <v> <class> <step> <seconds>
gate_log_final() {
    local rc=$4 v=$5 cls=$6
    if [ "$v" -ne 0 ]; then [ "$rc" -eq 0 ] && cls=died; rc=$v; fi
    gate_log_line "$1" "$2" "$3" "$rc" "$cls" "$7" "$8"
}

# The start line of a run (2026-12-10: two land-selfs were killed outright, so no exit trap ran, no verdict was
# printed and no line was logged; their callers saw exit 0 from their own wrapper). A start line with no later
# line for the branch, whose PID is gone, is a run that died. gate_log_start <file> <mode> <branch> <pid>
gate_log_start() {
    local f=$1 mode=$2 br=${3//\"/\'} pid=$4
    printf '{"time":"%s","mode":"%s","branch":"%s","result":"running","pid":%s}\n' "$(date '+%Y-%m-%dT%H:%M:%S')" "$mode" "$br" "$pid" >> "$f" 2>/dev/null || true
    return 0
}

# land_status <file> [branch...]: the last run of each branch (all branches when none given), one line each:
# RUNNING (PID alive), DIED (PID gone, no verdict: nothing landed unless main already has the tip; run it again),
# or the logged result and step. Exit 1 when any of them DIED.
land_status() {
    local f=$1 br line pid died=0
    shift
    [ -f "$f" ] || { echo "no gate log at $f"; return 0; }
    if [ $# -eq 0 ]; then set -- $(sed -n 's/.*"branch":"\([^"]*\)".*/\1/p' "$f" | awk '!s[$0]++'); fi
    for br in "$@"; do
        line=$(grep -F "\"branch\":\"$br\"," "$f" | tail -n 1)
        [ -n "$line" ] || { echo "$br: no gate run logged"; continue; }
        case "$line" in
            *'"result":"running"'*)
                pid=$(echo "$line" | sed -n 's/.*"pid":\([0-9]*\).*/\1/p')
                if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then echo "$br: RUNNING (PID $pid) $line"
                else echo "$br: DIED (PID $pid gone, no verdict; nothing landed unless main has its tip): run just land-self again. $line"; died=1; fi ;;
            *) echo "$br: $(echo "$line" | sed -n 's/.*"result":"\([^"]*\)".*"step":"\([^"]*\)".*/\1 at \2/p') $line" ;;
        esac
    done
    return $died
}

# The last line of every gate run (2026-12-08: a land-self exited 0 with no output and its commit was not on
# main). gate_verdict <repo> <rc> <step> <mode> <tip>...: prints LANDED <main hash> when main in <repo> contains
# every tip, else FAILED <step>; returns 0 only for LANDED (or a dry run that passed). <mode>: land or dry.
gate_verdict() {
    local repo=$1 rc=$2 step=$3 mode=$4 t missing=""
    shift 4
    if [ "$mode" = dry ]; then
        [ "$rc" -eq 0 ] && { echo "PASSED (dry run, nothing landed) $*"; return 0; }
        echo "FAILED $step"; return "$rc"
    fi
    [ $# -gt 0 ] || { echo "FAILED $step (nothing to land)"; [ "$rc" -eq 0 ] && return 1; return "$rc"; }
    for t in "$@"; do git -C "$repo" merge-base --is-ancestor "$t" main 2>/dev/null || missing="$missing $t"; done
    if [ -z "$missing" ]; then echo "LANDED $(git -C "$repo" rev-parse --short main)"; return 0; fi
    echo "FAILED $step (not on main:$missing)"
    [ "$rc" -eq 0 ] && return 1
    return "$rc"
}

# No landing without a COMPLETE spec (docs/reverse-engineering.md section 5).
# spec_line_files: stdin is commit text; prints the spec files named on "Spec:" lines, one per line. The first word
# is always a file; later words (split on commas and spaces) count when they end in .md, so `Spec: a.md, b.md (R1-R4)`
# names a.md and b.md.
spec_line_files() {
    awk '/^Spec:/ { sub(/^Spec:[ \t]*/, ""); n = split($0, w, /[ ,\t]+/); first = 1
        for (i = 1; i <= n; i++) { if (w[i] == "") continue; if (first || w[i] ~ /\.md$/) print w[i]; first = 0 } }'
}

# spec_gate <spec-lint exe|-> <repo> <range> <no-spec reason> [spec...]
# Specs: the ones given plus every "Spec: <file>" line in the range's commit messages. A branch with no system
# spec gives a reason instead (--no-spec, or a "No-Spec: <reason>" line). With "-" for the exe only that
# choice is checked (the start of a run); with the exe each spec's header is read now. Prints why it refuses.
# Sets SPEC_NOTE, the land log's text.
spec_gate() {
    local lint=$1 repo=$2 range=$3 why=$4 body specs s out rc=0
    shift 4
    SPEC_NOTE=""
    body=$(git -C "$repo" log --format=%B "$range" | tr -d '\r') || return 1
    specs=$( { [ $# -gt 0 ] && printf '%s\n' "$@"; printf '%s\n' "$body" | spec_line_files; } | sort -u | sed '/^$/d')
    [ -n "$why" ] || why=$(printf '%s\n' "$body" | sed -n 's/^No-Spec:[[:space:]]*//p' | head -n 1)
    # Owner 12-13: an unread value leaves the feature off; a reason that says the work is inferred or guessed is not a reason.
    if printf "%s\n" "$why" | grep -qiE "inferred|guess"; then echo "REFUSED: the no-spec reason (\"$why\") mentions INFERRED or a guess: read the value from game code, data or a measurement, or leave the feature off"; return 1; fi
    # A batch or partial landing (owner 12-10) names its rule ids in the reason; its commits' Spec: lines are kept
    # as a record and their specs may still be INCOMPLETE (settled rules may land before COMPLETE).
    if [ -n "$specs" ] && [ -n "$why" ]; then
        case "$why" in
            partial:*|batch:*) SPEC_NOTE="no-spec: $why (specs named: $(echo $specs))"; return 0 ;;
        esac
        echo "REFUSED: a no-spec reason (\"$why\") and a spec ($(echo $specs)) together: drop one, or start the reason with \"partial:\" or \"batch:\" and name the rule ids"; return 1
    fi
    if [ -z "$specs" ]; then
        [ -n "${why// /}" ] || { echo "REFUSED: name the spec this implements (--spec <file under A:/dev/wts-re/specs>, or a \"Spec: <file>\" line in a commit), or --no-spec \"<why none applies>\""; return 1; }
        SPEC_NOTE="no-spec: $why"; return 0
    fi
    [ "$lint" != - ] || return 0
    while IFS= read -r s; do
        out=$("$lint" status "$s") || { echo "REFUSED: ${out:-spec $s: the status check did not run}"; rc=1; continue; }
        echo "$out"
    done <<< "$specs"
    SPEC_NOTE="spec: $(echo $specs) COMPLETE"
    return $rc
}

# One line per landing: when, main's hash, the branch, the spec or the reason there is none.
land_log() { mkdir -p "$(dirname "$1")"; echo "$(date '+%F %H:%M:%S') $2 $3 $4" >> "$1"; }

# The main checkout must be clean before a merge. A tracked file whose only change is line endings (cargo rewrites
# Cargo.lock with LF when someone builds in the main folder) is restored and named; any other change stops the
# landing and names each file with its last-write time, so the coordinator can find what touched it.
main_clean() {
    local m=$1 f eol=() other=()
    while IFS= read -r f; do
        [ -n "$f" ] || continue
        if git -C "$m" diff --quiet --ignore-cr-at-eol -- "$f"; then eol+=("$f"); else other+=("$f"); fi
    done < <(git -C "$m" diff --name-only)
    while IFS= read -r f; do [ -n "$f" ] && other+=("$f (staged)"); done < <(git -C "$m" diff --cached --name-only)
    for f in "${eol[@]+"${eol[@]}"}"; do
        git -C "$m" checkout -- "$f" && echo "main checkout: restored $f (line endings only; someone built in the main folder at $(date -r "$m/$f" '+%F %H:%M' 2>/dev/null || echo '?'))"
    done
    [ ${#other[@]} -eq 0 ] && return 0
    echo "main checkout is not clean: tell the coordinator. Changed in A:/dev/world-truck-sim itself (builds and edits belong in a worktree):"
    for f in "${other[@]}"; do echo "  ${f}  last written $(date -r "$m/${f% (staged)}" '+%F %H:%M:%S' 2>/dev/null || echo '?')"; done
    return 1
}

# Gate class (2026-12-10, gate-fast). Reads changed paths on stdin, run in the checked-out tree. Prints
#   docs                      only docs/**, root-level *.md (AGENTS.md too): lint + identity scan
#   tests <crate> <crate>...  only crates/*/tests/** or files that are wholly #[cfg(test)] (named by a
#                             preceding #[cfg(test)] mod line or starting #![cfg(test)]), plus docs: lint,
#                             identity scan and cargo test of those crates only
#   full                      anything else (any other .rs, Cargo.toml/lock, shaders, assets, tools, justfile...)
# Every doubt is "full": a missing file, no changes, a mod line with other attributes between.
gate_classify() {
    local f d stem crate tests=0 n=0 crates=" "
    while IFS= read -r f; do
        [ -n "$f" ] || continue
        n=$((n + 1))
        case "$f" in
            docs/*) continue ;;
            crates/*) ;;
            */*) echo full; return 0 ;;
            *.md) continue ;;
            *) echo full; return 0 ;;
        esac
        case "$f" in crates/*/*.md|crates/*/Cargo.toml) echo full; return 0 ;; esac
        d=${f#crates/}; d=${d%%/*}
        if [[ "$f" == crates/$d/tests/* ]]; then :
        elif [[ "$f" == crates/$d/src/*.rs ]] && [ -f "$f" ]; then
            stem=$(basename "$f" .rs); [ "$stem" = mod ] && stem=$(basename "$(dirname "$f")")
            if head -n 40 "$f" | grep -qE '^#!\[cfg\(test\)\]'; then :
            elif rg -qU --glob '*.rs' "#\[cfg\(test\)\]\s*\n\s*(pub(\([a-z]+\))? )?mod $stem;" "crates/$d/src"; then :
            else echo full; return 0; fi
        else echo full; return 0; fi
        tests=1
        [ -f "crates/$d/Cargo.toml" ] || { echo full; return 0; }
        crate=$(sed -n 's/^name *= *"\(.*\)"/\1/p' "crates/$d/Cargo.toml" | head -n 1 | tr -d '\r')
        [ -n "$crate" ] || { echo full; return 0; }
        case "$crates" in *" $crate "*) ;; *) crates="$crates$crate " ;; esac
    done
    [ $n -gt 0 ] || { echo full; return 0; }
    if [ $tests -eq 1 ]; then echo "tests${crates% }"; else echo docs; fi
}

# Drops gate (owner 12-11, roads-b6 653a184b): a land whose tree lacks lines main added since the branch forked.
# drops_base <repo> <main> <head>: where the branch's first-parent line left main (empty when it has no own commits).
drops_base() {
    local c; c=$(git -C "$1" rev-list --first-parent "$2..$3" | tail -n 1); [ -n "$c" ] || return 0
    git -C "$1" merge-base "$2" "$c^" 2>/dev/null || git -C "$1" merge-base "$2" "$3"
}
# drops_check <repo> <main> <head> [message text]: prints "file: n line(s)" per file and returns 1 when main-added
# lines (not blank/brace-only) are gone from <head>; returns 0
# when a "Drops-main: <reason>" line is in the branch's commit messages or the given text.
drops_check() {
    local repo=$1 mn=$2 hd=$3 extra=${4:-} base out
    base=$(drops_base "$repo" "$mn" "$hd"); [ -n "$base" ] || return 0
    out=$( {
        git -C "$repo" diff --no-renames -U0 --no-color "$base" "$mn" | awk '/^diff --git /{f=substr($3,3);next} /^(\+\+\+|---) /{next} /^\+/{print "A\t" f "\t" substr($0,2)}'
        git -C "$repo" diff --no-renames -U0 --no-color "$mn" "$hd" | awk '/^diff --git /{f=substr($3,3);next} /^(\+\+\+|---) /{next} /^-/{print "R\t" f "\t" substr($0,2)}'
    } | tr -d '\r' | awk -F'\t' '
        { t=$3; for (i=4;i<=NF;i++) t=t "\t" $i; k=$2 SUBSEP t }
        $1=="A"{a[k]=1; next}  $1=="R"{r[k]=1; next} 
        END { for (k in a) if ((k in r)) { split(k, p, SUBSEP); s=p[2]; gsub(/[ \t{}();,]/, "", s); if (length(s) >= 3) n[p[1]]++ }
              for (f in n) print f ": " n[f] " line(s)" }' | sort)
    [ -n "$out" ] || return 0
    if { git -C "$repo" log --format=%B "$mn..$hd"; printf '%s\n' "$extra"; } | tr -d '\r' | grep -q '^Drops-main:[[:space:]]*[^[:space:]]'; then
        echo "drops-main: accepted by a Drops-main line ($(echo "$out" | wc -l) file(s))"; return 0
    fi
    echo "REFUSED: this land drops code main added since the branch forked (files and counts below). Restore it, or put a line 'Drops-main: <reason>' in a commit message:"
    echo "$out"; return 1
}

no_build_path() { case "$1" in docs/*|*.md|justfile|run/*|.claude/*|.gitignore|LICENSE|tools/gate/*) return 0 ;; esac; return 1; }

# crates_disjoint "<meta lines: name dir deps>" "<branch files>" "<main files>": 0 when what main changed cannot affect
# what the branch changed or the reverse (no shared crate, no dependency either way, no Cargo.toml or unowned path).
crates_disjoint() {
    local meta=$1 side f p d x set next deps sa="" sb="" ca cb; shift
    case "$1 $2" in *Cargo.toml*|*Cargo.lock*|*.cargo/*) return 1 ;; esac
    for side in 1 2; do
        set=" "
        for f in $([ "$side" = 1 ] && echo "$1" || echo "$2"); do
            no_build_path "$f" && continue
            p=$(echo "$meta" | awk -v f="$f" '{ if (index(f, $2 "/") == 1 && length($2) > best) { best = length($2); n = $1 } } END { print n }')
            [ -n "$p" ] || return 1
            case "$set" in *" $p "*) ;; *) set="$set$p " ;; esac
        done
        if [ $side = 1 ]; then sa="$set"; else sb="$set"; fi
    done
    for x in $sa; do case "$sb" in *" $x "*) return 1 ;; esac; done
    for side in a b; do
        if [ $side = a ]; then set="$sa"; else set="$sb"; fi
        while :; do
            next="$set"
            while read -r p d deps; do
                case "$set" in *" $p "*) for x in $deps; do case "$next" in *" $x "*) ;; *) next="$next$x " ;; esac; done ;; esac
            done <<< "$meta"
            [ "$next" = "$set" ] && break; set="$next"
        done
        if [ $side = a ]; then ca="$set"; else cb="$set"; fi
    done
    for x in $sb; do case "$ca" in *" $x "*) return 1 ;; esac; done
    for x in $sa; do case "$cb" in *" $x "*) return 1 ;; esac; done
    return 0
}

# Names of the #[test] fns a diff adds under one crate directory ($1 base, $2 dir), one per line.
added_tests() {
    git diff -U0 "$1" HEAD -- "$2" | awk '
        /^\+\+\+/ { next }
        /^\+/ { l = substr($0, 2)
                if (l ~ /^[ \t]*#\[(tokio::)?test/) { t = 1; next }
                if (t && l ~ /^[ \t]*#\[/) next
                if (t && match(l, /fn[ \t]+[A-Za-z0-9_]+/)) { s = substr(l, RSTART, RLENGTH); sub(/fn[ \t]+/, "", s); print s }
                t = 0; next }
        { t = 0 }' | sort -u
}
