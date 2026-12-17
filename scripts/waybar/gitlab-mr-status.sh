#!/usr/bin/env bash
# Waybar module: GitLab MR status for ni_group
# Output: JSON with text, tooltip, class for waybar return-type=json
#
# Shows 4 metrics (assignee = ball in my court):
#   1.  MRs waiting for my review (I'm reviewer + assigned to me, haven't approved)
#   2.  My authored MRs that are fully approved but not merged
#   3.  My authored MRs with unresolved threads (assigned back to me)
#   4.  My authored MRs pending approval (not assigned to me = ball in reviewer's court)
#
# Uses Nerd Font icons
#
# Also leaves the same MRs, with their URLs, in $TMPDIR_BASE/menu.tsv for the
# rofi picker gitlab-mr-menu.sh (waybar click, $mod+m), and $TMPDIR_BASE/unreachable
# while the last try failed, with the reason in it (VPN down, token expired), so
# the picker can say so.

set -euo pipefail

GITLAB_USER="mi077548"
GITLAB_HOST="devops.cetin"
GROUP="it%2Fni_group"
TMPDIR_BASE="${XDG_RUNTIME_DIR:-/tmp}/waybar-gitlab-mrs"

# ============================================
# Helpers
# ============================================

cleanup() {
    rm -rf "$WORK_DIR"
}

# An HTTP status in glab's stderr means GitLab did answer, so it is not the VPN.
output_error() {
    local status reason
    status=$(cat "$WORK_DIR"/*.err 2>/dev/null | grep -oE -m1 'HTTP [0-9]{3}' | head -n1 || true)
    case "$status" in
        "")         reason="GitLab unreachable (VPN down?)" ;;
        "HTTP 401") reason="GitLab token expired or invalid (glab auth login --hostname $GITLAB_HOST)" ;;
        *)          reason="GitLab error ($status)" ;;
    esac
    printf '%s\n' "$reason" > "$UNREACHABLE_FILE"
    printf '{"text":" N/A","tooltip":"%s","class":"error"}\n' "$reason"
    exit 0
}

# Every glab call gets a deadline: on a hung VPN it would otherwise block the bar.
gl_api() {
    timeout 10 glab api --hostname "$GITLAB_HOST" "$@"
}

# Waits for every given PID; returns 1 if any of them failed.
wait_all() {
    local p rc=0
    for p in "$@"; do
        wait "$p" || rc=1
    done
    return "$rc"
}

# Waits for the per-MR fetches in pids[]/files[]. A fetch GitLab answered with
# a 4xx (no access to one project's approvals, MR merged meanwhile) counts as
# before: that MR is just shown without the data. Any other failure (timeout,
# network drop, broken JSON) fails the run, so a half result is never published.
wait_fetches() {
    local i f rc=0
    for i in "${!pids[@]}"; do
        f=${files[$i]}
        if wait "${pids[$i]}"; then
            all_json "$f" 2>/dev/null || rc=1
        elif grep -qE 'HTTP 4[0-9]{2}' "${f%.json}.err" 2>/dev/null; then
            # Answered: keep its status out of output_error's reason.
            rm -f "$f" "${f%.json}.err"
        else
            rc=1
        fi
    done
    return "$rc"
}

# Fails unless every given file parses as JSON. A fetch that broke halfway
# (network drop) must not be counted as "not approved yet".
all_json() {
    python3 -c '
import json, sys
for path in sys.argv[1:]:
    with open(path) as fh:
        json.load(fh)
' "$@"
}

# Create a unique working directory
mkdir -p "$TMPDIR_BASE"
export MENU_FILE="$TMPDIR_BASE/menu.tsv"
export UNREACHABLE_FILE="$TMPDIR_BASE/unreachable"
export WORK_DIR
WORK_DIR=$(mktemp -d "$TMPDIR_BASE/run.XXXXXX")
trap cleanup EXIT

# ============================================
# Fetch data from GitLab API
# ============================================

# Fetch reviewer MRs and my authored MRs in parallel
gl_api "groups/${GROUP}/merge_requests?state=opened&reviewer_username=${GITLAB_USER}&per_page=100" \
    > "$WORK_DIR/reviewer_mrs.json" 2> "$WORK_DIR/reviewer_mrs.err" &
pid_reviewer=$!

gl_api "groups/${GROUP}/merge_requests?state=opened&author_username=${GITLAB_USER}&per_page=100" \
    > "$WORK_DIR/author_mrs.json" 2> "$WORK_DIR/author_mrs.err" &
pid_author=$!

# `wait a b` would report only b's status, so wait for each.
wait_all "$pid_reviewer" "$pid_author" || output_error

# ============================================
# Parse MR lists and fetch approvals
# ============================================

# Parse both lists, build approval pairs, fetch approvals in parallel - all in one python step
python3 -c "
import json

def parse_mrs(path):
    data = json.load(open(path))
    return [{'pid': m['project_id'], 'iid': m['iid'],
             'ref': m['references']['full'].replace('it/ni_group/', ''),
             'title': m['title'][:70],
             'url': m['web_url'],
             'author': m['author']['name'],
             'reviewers': [r['name'] for r in m.get('reviewers', [])],
             'assignees': [a['username'] for a in m.get('assignees', [])]}
            for m in data if not m.get('draft', False)]

reviewer = parse_mrs('$WORK_DIR/reviewer_mrs.json')
author = parse_mrs('$WORK_DIR/author_mrs.json')
json.dump(reviewer, open('$WORK_DIR/reviewer_parsed.json', 'w'))
json.dump(author, open('$WORK_DIR/author_parsed.json', 'w'))

# Collect unique (pid, iid) pairs
seen = set()
for m in reviewer + author:
    seen.add((m['pid'], m['iid']))
for pid, iid in sorted(seen):
    print(f'{pid} {iid}')
" > "$WORK_DIR/approval_pairs.txt" || output_error

# Fetch approvals in parallel using a read loop from file (not pipe)
pids=()
files=()
while read -r pid iid; do
    gl_api "projects/${pid}/merge_requests/${iid}/approvals" \
        > "$WORK_DIR/approval_${pid}_${iid}.json" 2> "$WORK_DIR/approval_${pid}_${iid}.err" &
    pids+=($!)
    files+=("$WORK_DIR/approval_${pid}_${iid}.json")
done < "$WORK_DIR/approval_pairs.txt"

# Wait for all approval fetches; one lost to the network would show its MR as unapproved
wait_fetches || output_error

# ============================================
# Fetch discussions for non-approved authored MRs
# ============================================

python3 -c "
import json, os

GITLAB_USER = '$GITLAB_USER'
author = json.load(open('$WORK_DIR/author_parsed.json'))
for m in author:
    pid, iid = m['pid'], m['iid']
    if GITLAB_USER not in m.get('assignees', []):
        continue
    path = '$WORK_DIR/approval_' + str(pid) + '_' + str(iid) + '.json'
    if os.path.exists(path):
        try:
            approval = json.load(open(path))
            if not approval.get('approved', False):
                print(f'{pid} {iid}')
        except (json.JSONDecodeError, KeyError):
            pass
" > "$WORK_DIR/need_discussions.txt" || output_error

pids=()
files=()
while read -r pid iid; do
    [[ -z "$pid" ]] && continue
    gl_api "projects/${pid}/merge_requests/${iid}/discussions?per_page=100" \
        > "$WORK_DIR/discussions_${pid}_${iid}.json" 2> "$WORK_DIR/discussions_${pid}_${iid}.err" &
    pids+=($!)
    files+=("$WORK_DIR/discussions_${pid}_${iid}.json")
done < "$WORK_DIR/need_discussions.txt"

wait_fetches || output_error

# ============================================
# Compute all 3 metrics and build output
# ============================================

python3 << 'PYEOF'
import html, json, os

WORK_DIR = os.environ["WORK_DIR"]
GITLAB_USER = "mi077548"

reviewer_mrs = json.load(open(f"{WORK_DIR}/reviewer_parsed.json"))
author_mrs = json.load(open(f"{WORK_DIR}/author_parsed.json"))

def load_approval(pid, iid):
    path = f"{WORK_DIR}/approval_{pid}_{iid}.json"
    if os.path.exists(path):
        try:
            return json.load(open(path))
        except (json.JSONDecodeError, KeyError):
            pass
    return {}

def count_unresolved(pid, iid):
    path = f"{WORK_DIR}/discussions_{pid}_{iid}.json"
    if not os.path.exists(path):
        return 0
    try:
        discussions = json.load(open(path))
    except (json.JSONDecodeError, KeyError):
        return 0
    count = 0
    for d in discussions:
        for note in d.get("notes", []):
            if note.get("resolvable") and not note.get("resolved"):
                count += 1
                break  # count per discussion thread, not per note
    return count

# --- Metric 1: MRs waiting for my review (I haven't approved yet, and I'm assigned) ---
waiting_review = []
for m in reviewer_mrs:
    if GITLAB_USER not in m.get("assignees", []):
        continue
    approval = load_approval(m["pid"], m["iid"])
    approved_by = [u["user"]["username"] for u in approval.get("approved_by", [])]
    if GITLAB_USER not in approved_by:
        waiting_review.append(m)

# --- Metric 2: My MRs fully approved, not merged ---
my_approved = []
for m in author_mrs:
    approval = load_approval(m["pid"], m["iid"])
    if approval.get("approved", False):
        my_approved.append(m)

# --- Metric 3: My MRs not approved, with unresolved threads (assigned to me) ---
my_unresolved = []
# --- Metric 4: My MRs not yet approved (waiting for review, not assigned to me) ---
my_pending_approval = []
for m in author_mrs:
    approval = load_approval(m["pid"], m["iid"])
    if not approval.get("approved", False):
        is_assignee = GITLAB_USER in m.get("assignees", [])
        if is_assignee:
            unresolved = count_unresolved(m["pid"], m["iid"])
            if unresolved > 0:
                my_unresolved.append({**m, "unresolved": unresolved})
        else:
            my_pending_approval.append(m)

# --- Build output ---
n1 = len(waiting_review)
n2 = len(my_approved)
n3 = len(my_unresolved)
n4 = len(my_pending_approval)

text = f"\ue725 {n1} | \uf00c {n2} | \uf075 {n3} | \uf417 {n4}"

tooltip_parts = []

if waiting_review:
    lines = [f"\ue725 Waiting for my review ({n1}):"]
    for m in waiting_review:
        lines.append(f"  {m['ref']} - {m['title']}")
    tooltip_parts.append("\n".join(lines))
else:
    tooltip_parts.append("\ue725 Waiting for my review: none")

if my_approved:
    lines = [f"\uf00c My approved, unmerged ({n2}):"]
    for m in my_approved:
        lines.append(f"  {m['ref']} - {m['title']}")
    tooltip_parts.append("\n".join(lines))
else:
    tooltip_parts.append("\uf00c My approved, unmerged: none")

if my_unresolved:
    lines = [f"\uf075 My MRs with unresolved threads ({n3}):"]
    for m in my_unresolved:
        lines.append(f"  {m['ref']} ({m['unresolved']} unresolved) - {m['title']}")
    tooltip_parts.append("\n".join(lines))
else:
    tooltip_parts.append("\uf075 My MRs with unresolved threads: none")

if my_pending_approval:
    lines = [f"\uf417 My MRs pending approval ({n4}):"]
    for m in my_pending_approval:
        lines.append(f"  {m['ref']} - {m['title']}")
    tooltip_parts.append("\n".join(lines))
else:
    tooltip_parts.append("\uf417 My MRs pending approval: none")

tooltip = "\n\n".join(tooltip_parts)

css_class = "has-mrs" if (n1 + n2 + n3) > 0 else "no-mrs"

# --- Rofi menu: one "pango row<TAB>url" line per MR, ball-in-my-court first ---
entries = (
    [("\ue725", "review", m, m["author"]) for m in waiting_review]
    + [("\uf075", "threads", m, f"{m['unresolved']} unresolved") for m in my_unresolved]
    + [("\uf00c", "approved", m, "") for m in my_approved]
    + [("\uf417", "pending", m, ", ".join(m["reviewers"])) for m in my_pending_approval]
)
ref_w = max((len(m["ref"]) for _, _, m, _ in entries), default=0)
MENU_FILE = os.environ["MENU_FILE"]
# Temp file in this run's own WORK_DIR (same filesystem), so parallel runs don't share it.
menu_tmp = f"{WORK_DIR}/menu.tsv"
with open(menu_tmp, "w") as fh:
    for icon, label, m, note in entries:
        row = html.escape(f"{icon}  {label:<9}{m['ref']:<{ref_w}}  {m['title']}".replace("\t", " "))
        if note:
            row += f'<span alpha="55%">  · {html.escape(note)}</span>'
        fh.write(f"{row}\t{m['url']}\n")
os.replace(menu_tmp, MENU_FILE)
try:
    os.remove(os.environ["UNREACHABLE_FILE"])
except FileNotFoundError:
    pass

output = json.dumps({"text": text, "tooltip": tooltip, "class": css_class}, ensure_ascii=False)
print(output)
PYEOF
