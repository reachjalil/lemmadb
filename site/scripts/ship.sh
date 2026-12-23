#!/usr/bin/env bash
# Builds lemmadb.com, puts it live, and reads every page back. Run it with: npm run ship
#
# Only what is on GitHub's main can go live. So it stops in the middle of a rebase, with a change that isn't
# committed, or on another commit. It uses the newest wrangler 4, or the program that WRANGLER names.
set -euo pipefail
cd "$(dirname "$0")/.."

stop() {
  echo "Nothing went live: $1" >&2
  exit 1
}

git=$(git rev-parse --absolute-git-dir)
for unfinished in rebase-merge rebase-apply MERGE_HEAD CHERRY_PICK_HEAD; do
  [[ ! -e $git/$unfinished ]] || stop "a rebase or a merge isn't finished"
done
[[ -z $(git status --porcelain) ]] || stop "there are changes that aren't committed"
git fetch --quiet origin main
[[ $(git rev-parse HEAD) == $(git rev-parse origin/main) ]] || stop "this isn't the newest main"

python3 scripts/parts.py --check || stop "the engine counts disagree with the README or its chart"
rm -rf dist
LEMMADB_REVISION=$(git rev-parse HEAD) npm run --silent build || stop "the build failed"
if grep -rlE '(&lt;|<){7} |(&gt;|>){7} ' dist --include='*.html' --include='*.txt'; then
  stop "these pages have the marks of a merge in them"
fi
if grep -rlE '\{\{|%7B%7B' dist --include='*.html' --include='*.md' --include='*.txt'; then
  stop "these pages have a {{name}} in them that nothing was put in for"
fi
node scripts/pdf.mjs --check || true # It says so if the paper's PDF has older numbers than its page.
node scripts/cards.mjs --check || true # And which pictures for links to a page show something older.
${WRANGLER:-npx --yes wrangler@4} deploy

# For a minute or two some of Cloudflare's machines still answer with the old pages.
same() {
  local file path wrong=0
  while IFS= read -r file; do
    path=${file#dist/}
    path=${path%.html}
    curl --silent --max-time 20 "https://lemmadb.com/${path/#index/}" | cmp -s - "$file" ||
      { echo "  /$path isn't the new one yet"; wrong=1; }
  done < <(find dist -name '*.html' ! -name 404.html -o -name '*.txt' -o -name '*.pdf')
  return $wrong
}
for try in {1..20}; do
  if same; then
    echo "Live, and every page is the one built from $(git rev-parse --short HEAD)."
    exit 0
  fi
  sleep 15
done
echo "It went live, but the pages above aren't the new ones after five minutes." >&2
exit 1
