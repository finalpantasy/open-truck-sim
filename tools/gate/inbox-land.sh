#!/usr/bin/env bash
# just inbox-land: one line per run/done/*.md note (coordinator, run in the main checkout).
#   landed      first line "DONE <hash>" and the hash is an ancestor of main: the note is deleted when git does not
#               track it, and any backlog line still claimed by that branch is removed.
#   not landed  DONE but the hash is not on main: left alone.   BLOCKED: left alone.
# The branch of a note is its file name with the first dash a slash (claude-gate-fast.md = claude/gate-fast); a
# backlog line matches when its "claimed <branch>" word equals the branch with slashes turned into dashes.
set -u
M=${OTS_MAIN:-A:/dev/world-truck-sim}; cd "$M" || exit 1
bl=run/lanes/backlog.md
for n in run/done/*.md; do
    [ -f "$n" ] || continue
    stem=$(basename "$n" .md); first=$(head -n 1 "$n" | tr -d '\r\357\273\277'); word=${first%% *}; hash=$(echo "$first" | awk '{print $2}')
    case "$word" in
        BLOCKED) echo "BLOCKED     $stem: ${first#BLOCKED }"; continue ;;
        DONE) ;;
        *) echo "not landed  $stem: first line is not DONE or BLOCKED"; continue ;;
    esac
    if [ -z "$hash" ] || ! git cat-file -e "$hash^{commit}" 2>/dev/null || ! git merge-base --is-ancestor "$hash" main; then
        echo "not landed  $stem: ${hash:-no hash} is not on main"; continue
    fi
    msg="landed      $stem ($hash)"
    if git ls-files --error-unmatch "$n" >/dev/null 2>&1; then msg="$msg; note is tracked, left in place"; else rm -f "$n"; msg="$msg; note deleted"; fi
    if [ -f "$bl" ] && grep -q "claimed " "$bl"; then
        tmp=$(mktemp); cnt=0
        while IFS= read -r line || [ -n "$line" ]; do
            c=$(echo "$line" | sed -n 's/.*claimed \([^ ]*\).*/\1/p' | tr -d '\r'); c=${c//\//-}
            if [ -n "$c" ] && [ "$c" = "$stem" ]; then cnt=$((cnt + 1)); else printf '%s\n' "$line" >> "$tmp"; fi
        done < "$bl"
        [ $cnt -gt 0 ] && { cp "$tmp" "$bl"; msg="$msg; $cnt backlog line(s) removed"; }
        rm -f "$tmp"
    fi
    echo "$msg"
done
