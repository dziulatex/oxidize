#!/usr/bin/env bash
# Checks the Markdown documentation without Docker or network (CI job `docs`, `make docs-check`):
#   1. every relative link and image in *.md (Markdown `[..](..)` and HTML href/src)
#      points to a file or directory that exists;
#   2. every `#anchor` matches a heading of the target file (GitHub's slug rules,
#      including the -1, -2 suffixes of repeated headings) or an HTML id/name;
#   3. "Getting started" shows oxidize/templates/php-fpm.Dockerfile word for word
#      (the same check as oxidize/tests/onboarding_e2e.sh, which runs it in Docker).
# Files: every *.md that git tracks or would track (new files count before they are committed).
# External links (http, https, mailto) are not fetched.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

status=0
git ls-files -z --cached --others --exclude-standard -- '*.md' | python3 -I -c '
import os, re, sys
from urllib.parse import unquote

files = sorted({f for f in sys.stdin.read().split("\0") if f and os.path.isfile(f)})
FENCE = re.compile(r"^\s{0,3}(```|~~~)")
LINK = re.compile(r"!?\[(?:[^\[\]]|\[[^\]]*\])*\]\(\s*<?([^)\s>]+)>?(?:\s+\"[^\"]*\")?\s*\)")
HTML = re.compile(r"""(?:href|src)\s*=\s*["\x27]([^"\x27]+)["\x27]""", re.I)
HTML_ID = re.compile(r"""<[^>]+\b(?:id|name)\s*=\s*["\x27]([^"\x27]+)["\x27]""", re.I)
HEADING = re.compile(r"^\s{0,3}(#{1,6})\s+(.*?)\s*#*\s*$")

def lines_outside_code(path):
    """(line number, text) of the lines outside fenced code blocks, inline code removed."""
    fence = None
    with open(path, encoding="utf-8") as fh:
        for no, line in enumerate(fh, 1):
            m = FENCE.match(line)
            if m:
                if fence is None:
                    fence = m.group(1)
                elif m.group(1) == fence:
                    fence = None
                continue
            if fence is None:
                yield no, line

def slug(text):
    text = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", text)   # links and images -> their text
    text = re.sub(r"<[^>]+>", "", text)                       # inline HTML tags
    text = text.replace("`", "").lower()
    text = re.sub(r"[^\w\- ]", "", text)                      # GitHub keeps letters, digits, _, -, space
    return text.replace(" ", "-")

anchor_cache = {}
def anchors(path):
    if path not in anchor_cache:
        seen, found = {}, set()
        fence = None
        with open(path, encoding="utf-8") as fh:
            for line in fh:
                m = FENCE.match(line)
                if m:
                    fence = m.group(1) if fence is None else (None if m.group(1) == fence else fence)
                    continue
                if fence is not None:
                    continue
                for a in HTML_ID.findall(line):
                    found.add(a)
                h = HEADING.match(line)
                if h:
                    s = slug(h.group(2))
                    n = seen.get(s, 0)
                    found.add(s if n == 0 else f"{s}-{n}")
                    seen[s] = n + 1
        anchor_cache[path] = found
    return anchor_cache[path]

errors, checked = [], 0
for f in files:
    for no, line in lines_outside_code(f):
        code_free = re.sub(r"`[^`]*`", "", line)
        for target in LINK.findall(code_free) + HTML.findall(code_free):
            if re.match(r"^[a-z][a-z0-9+.-]*:", target, re.I) or target.startswith("//"):
                continue                                  # http:, https:, mailto: ...
            checked += 1
            path_part, _, anchor = target.partition("#")
            if path_part.startswith("/"):
                errors.append(f"{f}:{no}: root-relative link {target!r} (use a relative path)")
                continue
            dest = os.path.normpath(os.path.join(os.path.dirname(f), unquote(path_part))) if path_part else f
            if not os.path.exists(dest):
                errors.append(f"{f}:{no}: {target!r}: {dest} does not exist")
                continue
            if anchor:
                if os.path.isdir(dest) or not dest.endswith(".md"):
                    errors.append(f"{f}:{no}: {target!r}: anchor on a non-Markdown target")
                elif unquote(anchor) not in anchors(dest):
                    errors.append(f"{f}:{no}: {target!r}: no heading #{anchor} in {dest}")

for e in errors:
    print(e)
print(f"docs-check: {len(files)} Markdown files, {checked} relative links, {len(errors)} broken")
sys.exit(1 if errors else 0)
' || status=1

# The Dockerfile stage in "Getting started" is the template, word for word.
if awk '/^```dockerfile$/{f=1;next} /^```$/{if(f)exit} f' docs/oxidize/getting-started.md \
    | diff - oxidize/templates/php-fpm.Dockerfile; then
  echo "docs-check: Getting started shows oxidize/templates/php-fpm.Dockerfile verbatim"
else
  echo "docs-check: docs/oxidize/getting-started.md and oxidize/templates/php-fpm.Dockerfile differ" >&2
  status=1
fi
exit $status
