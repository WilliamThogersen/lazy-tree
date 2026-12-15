#!/usr/bin/env bash
# test.sh — self-test for the ddev-worktree optimizer.
#
# Builds a throwaway git repo with two linked worktrees under $TMPDIR, then
# checks the parts that do not need Docker: target-directory resolution, name
# isolation, and the shared dependency store.
set -uo pipefail

WTO_HOME="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
. "$WTO_HOME/lib.sh"

pass=0; fail=0
ok()   { pass=$((pass+1)); printf '  ok   %s\n' "$1"; }
bad()  { fail=$((fail+1)); printf '  FAIL %s\n     expected: %s\n     actual:   %s\n' "$1" "$2" "$3"; }
is()   { [ "$2" = "$3" ] && ok "$1" || bad "$1" "$2" "$3"; }

tmp="$(cd "$(mktemp -d)" && pwd -P)"   # resolve /var -> /private/var up front
trap 'rm -rf "$tmp"' EXIT
export WTO_STORE_ROOT="$tmp/store"
export WTO_QUIET=1
export WTO_DDEV_PROJECT_LIST="$tmp/project_list.yaml"
# The developer's global git hooks (core.hooksPath) must not run on the test repos' commits.
export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.hooksPath GIT_CONFIG_VALUE_0=/dev/null
# A fake ddev, so apply.sh's own-name check never reaches the developer's real
# ddev project list (or unlists anything in it).
mkdir -p "$tmp/fakeddev"
cat > "$tmp/fakeddev/ddev" <<'SH'
#!/bin/sh
case "$1" in list) echo '{"raw":[]}' ;; esac
exit 0
SH
chmod +x "$tmp/fakeddev/ddev"
export PATH="$tmp/fakeddev:$PATH"

# ---- fixture ----------------------------------------------------------------
repo="$tmp/myapp"
mkdir -p "$repo/.ddev"
printf 'name: myapp\ntype: laravel\n' > "$repo/.ddev/config.yaml"
mkdir -p "$repo/.ddev/mutagen"
cat > "$repo/.ddev/mutagen/mutagen.yml" <<'EOF'
sync:
  defaults:
    mode: "two-way-resolved"
    ignore:
      paths:
        - "/.git"
        - "/.idea"
EOF
git -C "$repo" init -q 2>/dev/null || { mkdir -p "$repo"; git init -q "$repo"; }
git -C "$repo" config user.email t@t.dk
git -C "$repo" config user.name t
printf '{"a":1}\n' > "$repo/composer.lock"
printf '{"b":1}\n' > "$repo/package-lock.json"
git -C "$repo" add -A >/dev/null
git -C "$repo" commit -qm init

# Two worktrees whose leaf folder names collide — the case the older sibling
# hooks get wrong.
mkdir -p "$repo/wt/a" "$repo/wt/b"
git -C "$repo" worktree add -q --detach "$repo/wt/a/feature" >/dev/null 2>&1
git -C "$repo" worktree add -q --detach "$repo/wt/b/feature" >/dev/null 2>&1
wa="$repo/wt/a/feature"; wb="$repo/wt/b/feature"

echo "== worktree detection =="
wto_is_linked_worktree "$repo" && bad "primary is not a linked worktree" "false" "true" || ok "primary is not a linked worktree"
wto_is_linked_worktree "$wa" && ok "worktree a is linked" || bad "worktree a is linked" "true" "false"

echo "== colliding leaf names get distinct slugs =="
sa="$(wto_worktree_slug "$wa")"; sb="$(wto_worktree_slug "$wb")"
[ "$sa" != "$sb" ] && ok "slugs differ ($sa vs $sb)" || bad "slugs differ" "different" "$sa == $sb"

echo "== target-directory resolution (the cwd bug) =="
mk() { printf '{"cwd":"%s","tool_input":{"command":"%s"}}' "$1" "$2"; }
is "plain ddev start uses cwd" "$wa" "$(wto_resolve_target_dir "$(mk "$wa" 'ddev start')")"
is "leading cd is followed" "$wa" "$(wto_resolve_target_dir "$(mk "$repo" "cd $wa && ddev start")")"
is "relative cd is followed" "$wa" "$(wto_resolve_target_dir "$(mk "$repo" 'cd wt/a/feature && ddev start')")"
is "quoted cd is followed" "$wa" "$(wto_resolve_target_dir "$(mk "$repo" "cd \\\"$wa\\\" && ddev start")")"
is "ddev -d beats cd" "$wb" "$(wto_resolve_target_dir "$(mk "$repo" "cd $wa && ddev -d $wb start")")"
is "no cd falls back to cwd" "$repo" "$(wto_resolve_target_dir "$(mk "$repo" 'ddev restart')")"

echo "== command gating (real invocation vs. text that only mentions one) =="
# mk_raw builds the JSON payload with jq --arg so the command's own quotes,
# newlines, and backslashes reach wto_resolve_target_dir exactly as written —
# a hand-rolled printf %s substitution here would need to double-escape
# everything these tests are specifically about breaking.
mk_raw() { jq -n --arg c "$1" --arg d "$2" '{cwd:$d, tool_input:{command:$c}}'; }
targets() { wto_resolve_target_dir "$(mk_raw "$1" "$repo")" >/dev/null 2>&1 && echo true || echo false; }

is "ddev start matches" "true" "$(targets 'ddev start')"
is "trailing ddev restart matches" "true" "$(targets 'cd /tmp && ddev restart')"
is "ddev -d PATH start matches" "true" "$(targets "ddev -d $wb start")"
is "unrelated ddev subcommand does not match" "false" "$(targets 'ddev describe')"
is "commit message mentioning ddev -d does not match" "false" \
  "$(targets 'git commit -m "improve ddev -d parsing"')"
is "echo mentioning ddev --directory does not match" "false" \
  "$(targets 'echo "ddev --directory /tmp start"')"

echo "== the actual regression: prose inside a heredoc, quoted text =="
# The real bug report: drafting a file through a heredoc whose CONTENT
# discusses "cd <path> && ddev start" as prose must not be read as a real
# command — the whole point of a heredoc is that bash never re-parses its
# body as commands.
heredoc_cmd=$'cat > /tmp/wto-test-notes.md <<\'EOF\'\nThe hook fires before a `cd <path> && ddev start` command actually runs.\nSee also `ddev start`, `ddev restart`, `ddev config`.\nEOF\necho wrote it'
is "heredoc body mentioning ddev/cd is inert" "false" "$(targets "$heredoc_cmd")"

# A real command AFTER an inert heredoc body must still be detected — the
# fix must not become "never look past a heredoc at all".
heredoc_then_real=$'cat > /tmp/wto-test-notes.md <<\'EOF\'\nddev start\nEOF\ncd '"$wa"$' && ddev start'
is "a real command after an inert heredoc still matches" "true" "$(targets "$heredoc_then_real")"
is "a real command after an inert heredoc resolves the right dir" "$wa" \
  "$(wto_resolve_target_dir "$(mk_raw "$heredoc_then_real" "$repo")")"

is "single-quoted mention does not match" "false" "$(targets "echo 'run ddev start now'")"
is "double-quoted mention does not match" "false" "$(targets 'echo "run ddev start now"')"

# A quoted && must not be treated as a real command separator: everything
# before the closing quote is one argument to echo, not two commands.
is "&& inside a quoted argument is not a separator" "false" \
  "$(targets 'echo "before && ddev start after"')"

echo "== name isolation without opt-in =="
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
is "worktree a got a unique name" "myapp-$sa" "$(awk -F': ' '/^name:/{print $2}' "$wa/.ddev/config.local.yaml")"
is "additional_fqdns cleared" "additional_fqdns: []" "$(grep '^additional_fqdns' "$wa/.ddev/config.local.yaml")"
"$WTO_HOME/apply.sh" "$repo" >/dev/null 2>&1
[ -f "$repo/.ddev/config.local.yaml" ] && bad "primary untouched without opt-in" "no file" "file exists" || ok "primary untouched without opt-in"

echo "== checkouts wexo-cli worktree manages are left alone =="
# `wexo-cli wt new` gives a worktree its own name, database and services.
# Applied on top, primary-ddev omitted its db and rewrote .env.local: a 500.
git -C "$repo" worktree add -q --detach "$repo/wt/wexo" >/dev/null 2>&1
wx="$repo/wt/wexo"
printf 'override_config: true\nname: myapp-wexo\n' > "$wx/.ddev/config.wexo-worktree.local.yaml"
printf 'WTO_ENABLED=1\nWTO_DB_MODE=primary-ddev\n' > "$wx/.ddev/worktree-optimizer.env"
printf 'DATABASE_URL=mysql://db:db@db:3306/db\n' > "$wx/.env.local"
wxout="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" "$wx" 2>&1)"; wxrc=$?
is "wexo-cli worktree: apply.sh succeeds, so the ddev command runs" "0" "$wxrc"
[ -f "$wx/.ddev/config.local.yaml" ] && bad "wexo-cli worktree: no config.local.yaml" "no file" "file exists" || ok "wexo-cli worktree: no config.local.yaml"
is "wexo-cli worktree: .env.local untouched" "DATABASE_URL=mysql://db:db@db:3306/db" "$(cat "$wx/.env.local")"
printf '%s\n' "$wxout" | grep -q "wexo-cli" && ok "wexo-cli worktree: says why" || bad "wexo-cli worktree: says why" "a wexo-cli line" "$wxout"
# hub-db would act on this plugin's idea of the database, and `reclone` would
# report a fresh clone that apply.sh never made.
printf 'WTO_ENABLED=1\nWTO_DB_MODE=clone\n' > "$wx/.ddev/worktree-optimizer.env"
hubout="$(WTO_QUIET=0 "$WTO_HOME/hub-db" -C "$wx" reclone 2>&1)"; hubrc=$?
[ "$hubrc" -ne 0 ] && ok "wexo-cli worktree: hub-db refuses" || bad "wexo-cli worktree: hub-db refuses" "non-zero exit" "$hubrc: $hubout"
printf '%s\n' "$hubout" | grep -q "fresh clone" && bad "wexo-cli worktree: no fresh-clone claim" "no claim" "$hubout" || ok "wexo-cli worktree: no fresh-clone claim"
printf '%s\n' "$hubout" | grep -q "wexo-cli" && ok "wexo-cli worktree: hub-db says why" || bad "wexo-cli worktree: hub-db says why" "a wexo-cli line" "$hubout"
git -C "$repo" worktree remove --force "$wx" >/dev/null 2>&1

echo "== per-checkout clones of the dependency store =="
cat > "$repo/.ddev/worktree-optimizer.env" <<'EOF'
WTO_ENABLED=1
WTO_SHARE_DEPS=1
WTO_DEPS="vendor:composer.lock node_modules:package-lock.json"
WTO_SHARED_DB=0
EOF
# Give the primary a real vendor/ to seed the store from.
mkdir -p "$repo/vendor/pkg1" "$repo/vendor/pkg2" "$repo/vendor/pkg3" "$repo/vendor/pkg4" "$repo/vendor/pkg5" "$repo/vendor/bin"
printf 'x\n' > "$repo/vendor/autoload.php"
ln -s ../pkg1/tool "$repo/vendor/bin/tool"
printf 'tool\n' > "$repo/vendor/pkg1/tool"
mkdir -p "$repo/node_modules/m1" "$repo/node_modules/m2" "$repo/node_modules/m3" "$repo/node_modules/m4" "$repo/node_modules/m5"

"$WTO_HOME/apply.sh" "$repo" >/dev/null 2>&1
ch="$(wto_lock_hash "$repo" composer.lock)"
store="$WTO_STORE_ROOT/myapp/vendor-$ch/vendor"
[ -d "$store" ] && ok "store seeded from the primary (nested — real path holds a literal 'vendor')" \
  || bad "store seeded" "$store" "missing"
[ -d "$repo/vendor" ] && [ ! -L "$repo/vendor" ] && ok "primary vendor stays a real directory" \
  || bad "primary vendor stays real" "real dir" "$(ls -ld "$repo/vendor" | cut -c1)"
[ -f "$store/autoload.php" ] && ok "store holds the primary's content" || bad "store content" "autoload.php" "missing"

"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
"$WTO_HOME/apply.sh" "$wb" >/dev/null 2>&1
[ -d "$wa/vendor" ] && [ ! -L "$wa/vendor" ] && ok "worktree a got its own real vendor" \
  || bad "worktree a real vendor" "real dir" "$(ls -ld "$wa/vendor" | cut -c1)"
is "worktree a's clone has the content" "x" "$(cat "$wa/vendor/autoload.php" 2>/dev/null)"
is "a relative bin link survives the clone" "tool" "$(cat "$wa/vendor/bin/tool" 2>/dev/null)"

echo "== one checkout's install cannot change another's tree =="
mkdir -p "$wa/vendor/added-by-a"; printf 'a\n' > "$wa/vendor/autoload.php"
[ -e "$wb/vendor/added-by-a" ] && bad "b does not see a's new package" "absent" "present" || ok "b does not see a's new package"
[ -e "$store/added-by-a" ] && bad "the store does not see it either" "absent" "present" || ok "the store does not see it either"
is "b's autoload.php untouched" "x" "$(cat "$wb/vendor/autoload.php")"
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
is "re-apply keeps a's own edits (never re-clones over them)" "a" "$(cat "$wa/vendor/autoload.php")"

echo "== a symlinked checkout (old layout) converts to its own clone =="
rm -rf "$wb/node_modules"
nstore="$WTO_STORE_ROOT/myapp/node_modules-$(wto_lock_hash "$repo" package-lock.json)/node_modules"
ln -s "$nstore" "$wb/node_modules"
"$WTO_HOME/apply.sh" "$wb" >/dev/null 2>&1
[ -d "$wb/node_modules" ] && [ ! -L "$wb/node_modules" ] && ok "symlink replaced by a real dir" \
  || bad "symlink converted" "real dir" "$(ls -ld "$wb/node_modules" | cut -c1)"
[ -d "$wb/node_modules/m1" ] && ok "converted dir kept the content" || bad "converted content" "m1" "missing"
grep -q '"/node_modules"' "$wb/.ddev/mutagen/mutagen.yml" \
  && ok "converted dir is still Mutagen-ignored" || bad "still ignored" "present" "absent"

echo "== no checkout keeps a store symlink, whatever its spelling =="
oldroot="$tmp/oldstore/myapp/node_modules-$(wto_lock_hash "$repo" package-lock.json)/node_modules"
mkdir -p "$oldroot/m1" "$oldroot/m2" "$oldroot/m3" "$oldroot/m4" "$oldroot/m5"
printf 'keep\n' > "$oldroot/m1/index.js"
rm -rf "$wb/node_modules" "$wb/vendor"
ln -s "$oldroot" "$wb/node_modules"
ln -s "../../../../store/myapp/vendor-$(wto_lock_hash "$repo" composer.lock)/vendor" "$wb/vendor"
sibling_before="$(find "$wa/node_modules" "$wa/vendor" | LC_ALL=C sort | cksum)"
"$WTO_HOME/apply.sh" "$wb" >/dev/null 2>&1
[ -d "$wb/node_modules" ] && [ ! -L "$wb/node_modules" ] && ok "a link into another store root becomes a real dir" \
  || bad "other-root link converted" "real dir" "$(ls -ld "$wb/node_modules" | cut -c1)"
[ -d "$wb/vendor" ] && [ ! -L "$wb/vendor" ] && ok "a relative store link becomes a real dir" \
  || bad "relative link converted" "real dir" "$(ls -ld "$wb/vendor" | cut -c1)"
rm -f "$wb/node_modules/m1/index.js"
is "deleting a file in one checkout leaves the old store entry intact" "keep" "$(cat "$oldroot/m1/index.js" 2>/dev/null)"
is "a sibling's tree is unchanged" "$sibling_before" "$(find "$wa/node_modules" "$wa/vendor" | LC_ALL=C sort | cksum)"
wto_is_store_link app/vendor "$tmp/oldstore/myapp/app/vendor-0123456789ab/app/vendor" \
  && ok "a nested dir linked under another store root is a store link" \
  || bad "nested other-root link" "store link" "not recognised"
wto_is_store_link app/vendor "$tmp/not-a-store/app/vendor" \
  && bad "a nested foreign link is left alone" "not a store link" "store link" \
  || ok "a nested foreign link is left alone"

echo "== pruned store reseeds from a sibling checkout =="
rm -rf "$WTO_STORE_ROOT/myapp/node_modules-$(wto_lock_hash "$repo" package-lock.json)"
git -C "$repo" worktree add -q --detach "$repo/wt/c" >/dev/null 2>&1
wc_="$repo/wt/c"
"$WTO_HOME/apply.sh" "$wc_" >/dev/null 2>&1
[ -d "$wc_/node_modules/m1" ] && ok "fresh worktree got node_modules from a sibling" \
  || bad "reseed from sibling" "m1" "missing"
[ -d "$nstore/m1" ] && ok "the store entry was reseeded too" || bad "store reseeded" "m1" "missing"

echo "== mutagen ignores a shared dir, but only in THIS checkout =="
grep -q '"/vendor"' "$wa/.ddev/mutagen/mutagen.yml" \
  && ok "vendor added to the worktree's own mutagen.yml" \
  || bad "vendor added" "present" "absent"
grep -q '"/node_modules"' "$wa/.ddev/mutagen/mutagen.yml" \
  && ok "node_modules added too" || bad "node_modules added" "present" "absent"
[ -z "$(git -C "$wa" status --porcelain -- .ddev/mutagen/mutagen.yml)" ] \
  && ok "the edit never shows in git status (skip-worktree)" \
  || bad "hidden from git status" "no output" "$(git -C "$wa" status --porcelain -- .ddev/mutagen/mutagen.yml)"
git -C "$wa" show HEAD:.ddev/mutagen/mutagen.yml | grep -q '"/vendor"' \
  && bad "the change never reaches the committed blob" "no /vendor entry" "/vendor present" \
  || ok "the change never reaches the committed blob"
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
is "idempotent — no duplicate ignore entry" "1" "$(grep -c '"/vendor"' "$wa/.ddev/mutagen/mutagen.yml")"

echo "== a decoy paths: key elsewhere is not mistaken for ignore.paths =="
decoy="$tmp/decoy-mutagen"
mkdir -p "$decoy/.ddev"
git -C "$decoy" init -q
git -C "$decoy" config user.email t@t.dk; git -C "$decoy" config user.name t
mkdir -p "$decoy/.ddev/mutagen"
cat > "$decoy/.ddev/mutagen/mutagen.yml" <<'EOF'
some:
  unrelated:
    paths:
      - "/decoy-not-the-real-list"
sync:
  defaults:
    ignore:
      paths:
        - "/.git"
EOF
git -C "$decoy" add -A >/dev/null; git -C "$decoy" commit -qm init >/dev/null
wto_ensure_mutagen_ignore "$decoy" "vendor"
is "decoy list is untouched" "1" "$(grep -c '"/decoy-not-the-real-list"' "$decoy/.ddev/mutagen/mutagen.yml")"
grep -A2 '^    ignore:' "$decoy/.ddev/mutagen/mutagen.yml" | grep -q '"/vendor"' \
  && ok "the real ignore.paths list got the entry" \
  || bad "real ignore.paths got the entry" "present" "absent"

echo "== no mutagen.yml at all -> silent no-op =="
noyml="$tmp/no-mutagen-yml"
mkdir -p "$noyml/.ddev"
( wto_ensure_mutagen_ignore "$noyml" "vendor" ) \
  && ok "returns success (nothing to do) when the file is absent" \
  || bad "no error without mutagen.yml" "success" "failure"
[ -f "$noyml/.ddev/mutagen/mutagen.yml" ] \
  && bad "no file created out of nothing" "absent" "created" \
  || ok "no file created out of nothing"

echo "== bind mounts are rendered =="
grep -q "\"$wa/vendor:/var/www/html/vendor\"" "$wa/.ddev/docker-compose.deps.yaml" \
  && ok "vendor bind mount is the checkout's own dir" || bad "vendor bind mount" "$wa/vendor" "$(cat "$wa/.ddev/docker-compose.deps.yaml")"
grep -q "$WTO_STORE_ROOT" "$wa/.ddev/docker-compose.deps.yaml" \
  && bad "no store path is ever mounted" "absent" "present" || ok "no store path is ever mounted"
grep -q "upload_dirs: \[\]" "$wa/.ddev/config.local.yaml" \
  && ok "upload_dirs cleared when deps are shared" || bad "upload_dirs cleared" "present" "absent"

echo "== a changed lockfile never caches the old tree under the new hash =="
# wb's vendor was cloned for $ch. A pull changes its lockfile; the tree is
# stale until composer runs, so it must not seed the new entry.
printf '{"a":2}\n' > "$wb/composer.lock"
"$WTO_HOME/apply.sh" "$wb" >/dev/null 2>&1
ch2="$(wto_lock_hash "$wb" composer.lock)"
[ -n "$(find "$WTO_STORE_ROOT/myapp/vendor-$ch2/vendor" -mindepth 1 -maxdepth 1 -print -quit 2>/dev/null)" ] \
  && bad "stale tree not seeded under vendor-$ch2" "no content" "$(ls "$WTO_STORE_ROOT/myapp/vendor-$ch2/vendor")" \
  || ok "stale tree not seeded under vendor-$ch2"
is "b keeps its own tree to install over" "x" "$(cat "$wb/vendor/autoload.php")"
is "the old entry is untouched" "x" "$(cat "$store/autoload.php")"
# A fresh dir for the new hash (what an install produces) does seed it.
rm -rf "$wb/vendor"
"$WTO_HOME/apply.sh" "$wb" >/dev/null 2>&1
mkdir -p "$wb/vendor/new-pkg"
"$WTO_HOME/apply.sh" "$wb" >/dev/null 2>&1
[ -d "$WTO_STORE_ROOT/myapp/vendor-$ch2/vendor/new-pkg" ] && ok "a tree made for vendor-$ch2 seeds it" \
  || bad "fresh tree seeds new hash" "new-pkg" "missing"

echo "== no lockfile keeps the checkout's own dir mounted =="
rm -f "$wb/composer.lock"
"$WTO_HOME/apply.sh" "$wb" >/dev/null 2>&1
grep -q "\"$wb/vendor:/var/www/html/vendor\"" "$wb/.ddev/docker-compose.deps.yaml" \
  && ok "own vendor still mounted without a lockfile" || bad "own vendor mounted" "present" "absent"
git -C "$wb" checkout -q -- composer.lock

echo "== legacy flat store migrates in place, no reinstall =="
legacy_repo="$tmp/legacyapp"
mkdir -p "$legacy_repo/.ddev"
printf 'name: legacyapp\ntype: laravel\n' > "$legacy_repo/.ddev/config.yaml"
git -C "$legacy_repo" init -q
git -C "$legacy_repo" config user.email t@t.dk; git -C "$legacy_repo" config user.name t
printf '{"a":1}\n' > "$legacy_repo/composer.lock"
git -C "$legacy_repo" add -A >/dev/null; git -C "$legacy_repo" commit -qm init >/dev/null
cat > "$legacy_repo/.ddev/worktree-optimizer.env" <<'EOF'
WTO_ENABLED=1
WTO_SHARE_DEPS=1
WTO_DEPS="vendor:composer.lock"
WTO_SHARED_DB=0
EOF
lch="$(wto_lock_hash "$legacy_repo" composer.lock)"
legacy_store="$WTO_STORE_ROOT/legacyapp/vendor-$lch"
# Simulate a store from before nesting existed: the leaf holds the packages
# directly, not under a further "vendor" subdirectory.
mkdir -p "$legacy_store/pkg1"
printf 'marker\n' > "$legacy_store/autoload.php"
"$WTO_HOME/apply.sh" "$legacy_repo" >/dev/null 2>&1
new_store="$legacy_store/vendor"
[ -d "$new_store" ] && ok "legacy flat store migrated to nested layout" \
  || bad "legacy store migrated" "$new_store" "missing"
[ -f "$new_store/autoload.php" ] && ok "migrated content preserved (no reinstall)" \
  || bad "migrated content preserved" "autoload.php" "missing"
[ -d "$new_store/pkg1" ] && ok "migrated package dir preserved" \
  || bad "migrated package dir preserved" "pkg1" "missing"
[ -d "$legacy_repo/vendor" ] && [ ! -L "$legacy_repo/vendor" ] \
  && ok "primary vendor is its own clone of the migrated store" \
  || bad "primary vendor is a clone" "real dir" "$(ls -ld "$legacy_repo/vendor" | cut -c1)"

echo "== wto_clone_tree =="
ct="$tmp/clone-tree"
mkdir -p "$ct/src/pkg/bin" "$ct/src/.bin"
printf 'cli\n' > "$ct/src/pkg/bin/cli.js"
ln -s ../pkg/bin/cli.js "$ct/src/.bin/cli"
wto_clone_tree "$ct/src" "$ct/dst" && ok "clone succeeds" || bad "clone succeeds" "rc 0" "rc $?"
is "content cloned" "cli" "$(cat "$ct/dst/pkg/bin/cli.js" 2>/dev/null)"
is "relative symlink kept relative" "../pkg/bin/cli.js" "$(readlink "$ct/dst/.bin/cli")"
is "relative symlink resolves in the clone" "cli" "$(cat "$ct/dst/.bin/cli" 2>/dev/null)"
printf 'mine\n' > "$ct/dst/pkg/bin/cli.js"
is "writing the clone leaves the source alone" "cli" "$(cat "$ct/src/pkg/bin/cli.js")"
wto_clone_tree "$ct/src" "$ct/dst" && bad "refuses an existing destination" "rc 1" "rc 0" \
  || ok "refuses an existing destination"
is "existing destination untouched" "mine" "$(cat "$ct/dst/pkg/bin/cli.js")"
wto_clone_tree "$ct/nope" "$ct/dst2" && bad "missing source fails" "rc 1" "rc 0" || ok "missing source fails"
[ -e "$ct/dst2" ] || [ -n "$(find "$ct" -maxdepth 1 -name 'dst2.tmp.*' -print -quit)" ] \
  && bad "failed clone leaves nothing" "nothing" "leftovers" || ok "failed clone leaves nothing"

echo "== dropping an ignore never removes a committed entry =="
ci="$tmp/committed-ignore"
mkdir -p "$ci/.ddev/mutagen"
git -C "$ci" init -q; git -C "$ci" config user.email t@t.dk; git -C "$ci" config user.name t
cat > "$ci/.ddev/mutagen/mutagen.yml" <<'EOF'
sync:
  defaults:
    ignore:
      paths:
        - "/node_modules"
EOF
git -C "$ci" add -A >/dev/null; git -C "$ci" commit -qm init >/dev/null
wto_drop_mutagen_ignore "$ci" "node_modules"
is "committed /node_modules survives" "1" "$(grep -c '"/node_modules"' "$ci/.ddev/mutagen/mutagen.yml")"
wto_ensure_mutagen_ignore "$ci" "vendor"
wto_drop_mutagen_ignore "$ci" "vendor"
is "plugin-added /vendor is dropped" "0" "$(grep -c '"/vendor"' "$ci/.ddev/mutagen/mutagen.yml")"
# The plugin added /vendor, then a later commit added it to the repo too.
wto_ensure_mutagen_ignore "$ci" "vendor"
cp "$ci/.ddev/mutagen/mutagen.yml" "$tmp/ci-mutagen.yml"
git -C "$ci" update-index --no-skip-worktree .ddev/mutagen/mutagen.yml
git -C "$ci" add -A >/dev/null; git -C "$ci" commit -qm "commit /vendor" >/dev/null
git -C "$ci" update-index --skip-worktree .ddev/mutagen/mutagen.yml
wto_drop_mutagen_ignore "$ci" "vendor"
is "a now-committed entry survives" "1" "$(grep -c '"/vendor"' "$ci/.ddev/mutagen/mutagen.yml")"
is "skip-worktree cleared once the file matches HEAD" "" \
  "$(git -C "$ci" ls-files -v .ddev/mutagen/mutagen.yml | grep '^S' || true)"

echo "== dependency-hash records =="
mkdir -p "$wa/vendor" "$wb/vendor"
# Under Task 2 the store section above already recorded real hashes for both;
# start from none so each assertion below tests exactly one state.
wto_record_dep_hash "$wa" vendor ""; wto_record_dep_hash "$wb" vendor ""
wto_dep_can_seed "$wa" vendor aaaaaaaaaaaa && ok "no record: trusted (pre-1.3 dir)" || bad "no record trusted" "0" "1"
wto_record_dep_hash "$wa" vendor aaaaaaaaaaaa
wto_dep_can_seed "$wa" vendor aaaaaaaaaaaa && ok "matching record may seed" || bad "matching record" "0" "1"
wto_dep_can_seed "$wa" vendor bbbbbbbbbbbb && bad "a stale tree may not seed a new hash" "1" "0" || ok "a stale tree may not seed a new hash"
wto_dep_can_seed "$wb" vendor bbbbbbbbbbbb && ok "records are per worktree" || bad "records per worktree" "0" "1"
git -C "$wa" status --porcelain | grep -q wto-deps \
  && bad "the record never shows in git status" "absent" "present" || ok "the record never shows in git status"
mv "$wa/vendor" "$wa/vendor.old"; mkdir "$wa/vendor"
wto_dep_can_seed "$wa" vendor bbbbbbbbbbbb && ok "a recreated dir voids its record" || bad "recreated dir trusted" "0" "1"
rm -rf "$wa/vendor"; mv "$wa/vendor.old" "$wa/vendor"
wto_record_dep_hash "$wa" vendor ""
is "wto_entry_hash reads the entry name" "0123456789ab" "$(wto_entry_hash /s/p/vendor-0123456789ab)"
is "wto_entry_hash ignores anything else" "" "$(wto_entry_hash /s/p/vendor)"

echo "== copy-from-primary / link-to-primary (worktree bootstrap) =="
cat > "$repo/.ddev/worktree-optimizer.env" <<'EOF'
WTO_ENABLED=1
WTO_SHARE_DEPS=0
WTO_COPY_FROM_PRIMARY=".env.local"
WTO_LINK_TO_PRIMARY="public/media"
WTO_DB_MODE=off
EOF
printf 'SECRET=from-primary\n' > "$repo/.env.local"
mkdir -p "$repo/public/media"
printf 'a real upload\n' > "$repo/public/media/photo.jpg"
mkdir -p "$wa/public/media"
: > "$wa/public/media/.gitkeep"

"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1

echo "== opt-out after cloning =="
[ -d "$wa/vendor" ] && [ ! -L "$wa/vendor" ] && ok "opt-out leaves the real vendor in place" \
  || bad "opt-out keeps vendor" "real dir" "missing"
grep -q '"/vendor"' "$wa/.ddev/mutagen/mutagen.yml" \
  && bad "opt-out drops the plugin's /vendor ignore" "absent" "present" || ok "opt-out drops the plugin's /vendor ignore"
[ -f "$wa/.ddev/docker-compose.deps.yaml" ] \
  && bad "opt-out removes the deps compose file" "absent" "present" || ok "opt-out removes the deps compose file"

is "gitignored .env.local copied into the worktree" "SECRET=from-primary" "$(cat "$wa/.env.local" 2>/dev/null)"
[ -L "$wa/public/media" ] && ok "public/media became a symlink" || bad "public/media symlink" "symlink" "not a symlink"
is "it points at the primary" "$repo/public/media" "$(readlink "$wa/public/media")"
[ -f "$wa/public/media/photo.jpg" ] && ok "the primary's uploads are visible" || bad "uploads visible" "photo.jpg" "missing"

# A copy must never overwrite a file the worktree already has.
printf 'SECRET=mine\n' > "$wa/.env.local"
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
is "an existing .env.local is left alone" "SECRET=mine" "$(cat "$wa/.env.local")"

# A directory holding real files is this worktree's own data, not a stand-in.
mkdir -p "$wb/public/media"; printf 'x\n' > "$wb/public/media/own-upload.jpg"
"$WTO_HOME/apply.sh" "$wb" >/dev/null 2>&1
[ -L "$wb/public/media" ] && bad "real files protected from linking" "left alone" "clobbered into a symlink" \
  || ok "a media dir holding real files is not clobbered"

echo "== clone-from-primary (build output) =="
cat > "$repo/.ddev/worktree-optimizer.env" <<'EOF'
WTO_ENABLED=1
WTO_SHARE_DEPS=0
WTO_CLONE_FROM_PRIMARY="public/theme public/bundles public/nope"
WTO_DB_MODE=off
EOF
mkdir -p "$repo/public/theme/abc" "$repo/public/bundles"
printf 'css\n' > "$repo/public/theme/abc/all.css"
printf 'js\n' > "$repo/public/bundles/app.js"
# wa: dirs missing. wb: theme holds real files, bundles holds only a placeholder.
rm -rf "$wa/public/theme" "$wa/public/bundles"
mkdir -p "$wb/public/theme" "$wb/public/bundles"
printf 'mine\n' > "$wb/public/theme/own.css"
: > "$wb/public/bundles/.gitkeep"
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
"$WTO_HOME/apply.sh" "$wb" >/dev/null 2>&1
is "missing dir is cloned" "css" "$(cat "$wa/public/theme/abc/all.css" 2>/dev/null)"
[ -L "$wa/public/theme" ] && bad "clone is a real dir" "dir" "symlink" || ok "clone is a real dir, not a symlink"
printf 'changed\n' > "$wa/public/theme/abc/all.css"
is "editing the clone leaves the primary alone" "css" "$(cat "$repo/public/theme/abc/all.css")"
is "placeholder-only dir is filled" "js" "$(cat "$wb/public/bundles/app.js" 2>/dev/null)"
[ -f "$wb/public/bundles/.gitkeep" ] && ok "placeholder is kept" || bad "placeholder kept" "present" "missing"
is "a dir with real files is left alone" "mine" "$(cat "$wb/public/theme/own.css")"
[ -e "$wb/public/theme/abc" ] && bad "real-files dir not merged" "absent" "present" || ok "real-files dir is not merged into"
[ -e "$wa/public/nope" ] && bad "missing primary dir skipped" "absent" "created" || ok "a dir missing in the primary is skipped"

echo "== clone-from-primary defaults =="
clonecfg() { # <root>: the WTO_CLONE_FROM_PRIMARY wto_load_config resolves
  ( wto_load_config "$1" >/dev/null 2>&1; printf '%s' "${WTO_CLONE_FROM_PRIMARY-UNSET}" )
}
shop_default="public/theme public/bundles public/css public/js public/fonts"
printf 'WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=off\n' > "$repo/.ddev/worktree-optimizer.env"
is "non-Shopware project: default is empty" "" "$(clonecfg "$repo")"
printf '{"require":{"shopware/core":"6.6.*"}}\n' > "$repo/composer.json"
is "Shopware detected from composer.json: default list" "$shop_default" "$(clonecfg "$repo")"
rm -f "$repo/composer.json"
printf 'name: myapp\ntype: shopware6\n' > "$repo/.ddev/config.yaml"
is "Shopware detected from the ddev type: default list" "$shop_default" "$(clonecfg "$repo")"
case " $(clonecfg "$repo") " in
  *" public/media "*|*" public/thumbnail "*) bad "default excludes media/thumbnail" "absent" "present" ;;
  *) ok "default excludes public/media and public/thumbnail" ;;
esac
printf 'WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=off\nWTO_CLONE_FROM_PRIMARY=""\n' > "$repo/.ddev/worktree-optimizer.env"
is "explicit empty value turns the Shopware default off" "" "$(clonecfg "$repo")"
printf 'WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=off\nWTO_CLONE_FROM_PRIMARY="public/theme"\n' > "$repo/.ddev/worktree-optimizer.env"
is "explicit list overrides the Shopware default" "public/theme" "$(clonecfg "$repo")"
printf 'name: myapp\ntype: laravel\n' > "$repo/.ddev/config.yaml"

echo "== clone-from-primary (link list, retry, placeholders) =="
cat > "$repo/.ddev/worktree-optimizer.env" <<'EOF'
WTO_ENABLED=1
WTO_SHARE_DEPS=0
WTO_DB_MODE=off
WTO_CLONE_FROM_PRIMARY="public/theme public/fonts public/css"
WTO_LINK_TO_PRIMARY="public/css"
EOF
mkdir -p "$repo/public/fonts" "$repo/public/css" "$repo/public/theme/abc"
printf 'font\n' > "$repo/public/fonts/a.woff"
printf 'css\n' > "$repo/public/css/x.css"
: > "$repo/public/fonts/.gitkeep"
git -C "$repo" add -f public/fonts/.gitkeep >/dev/null
git -C "$repo" commit -qm "track fonts placeholder"
mkdir -p "$repo/wt/c"
git -C "$repo" worktree add -q --detach "$repo/wt/c/feature" >/dev/null 2>&1
wc="$repo/wt/c/feature"
rm -rf "$wc/public/theme"
# Failed clone: an unreadable file in the primary makes cp fail.
if [ "$(id -u)" != "0" ]; then
  : > "$repo/public/theme/abc/locked.css"; chmod 000 "$repo/public/theme/abc/locked.css"
  "$WTO_HOME/apply.sh" "$wc" >/dev/null 2>&1
  [ -e "$wc/public/theme" ] && bad "failed clone leaves no half-filled dir" "absent" "present" || ok "failed clone leaves no half-filled dir"
  ls -A "$wc/public" | grep -q 'wto-tmp' && bad "failed clone cleans its staging dir" "none" "left" || ok "failed clone cleans its staging dir"
  chmod 644 "$repo/public/theme/abc/locked.css"
  "$WTO_HOME/apply.sh" "$wc" >/dev/null 2>&1
  [ -f "$wc/public/theme/abc/locked.css" ] && ok "failed clone is retried on the next run" || bad "failed clone retried" "cloned" "missing"
  rm -f "$repo/public/theme/abc/locked.css"
fi
"$WTO_HOME/apply.sh" "$wc" >/dev/null 2>&1
is "listed dir is cloned" "font" "$(cat "$wc/public/fonts/a.woff" 2>/dev/null)"
[ -L "$wc/public/css" ] && ok "a dir in WTO_LINK_TO_PRIMARY is not cloned" || bad "link-listed dir is not cloned" "symlink" "cloned"
is "the link step still shares it" "$repo/public/css" "$(readlink "$wc/public/css")"
is "committed placeholder is untouched" "" "$(git -C "$wc" status --porcelain -- public/fonts | grep -v "^??" || true)"
warn="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" "$wc" 2>&1 >/dev/null | grep 'holds real files' || true)"
is "no 'holds real files' warning on an already cloned dir" "" "$warn"

if php -r 'exit(in_array("xxh128", hash_algos()) ? 0 : 1);' >/dev/null 2>&1; then
echo "== shopware: only the live theme folders are cloned =="
swr="$tmp/swrepo"
mkdir -p "$swr/.ddev"
printf 'name: swapp\ntype: shopware6\n' > "$swr/.ddev/config.yaml"
printf 'WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=off\nWTO_CLONE_FROM_PRIMARY="public/theme"\n' > "$swr/.ddev/worktree-optimizer.env"
git init -q "$swr"; git -C "$swr" config user.email t@t.dk; git -C "$swr" config user.name t
mkdir -p "$swr/public/theme"; : > "$swr/public/theme/.gitkeep"; printf "public/theme/*\n!public/theme/.gitkeep\n" > "$swr/.gitignore"
git -C "$swr" add -f -A >/dev/null; git -C "$swr" commit -qm init
th="0123456789abcdef0123456789abcdef"; ch="fedcba9876543210fedcba9876543210"
live="$(php -r 'echo hash("xxh128", $argv[1].$argv[2]."seed1");' $th $ch)"
mkdir -p "$swr/public/theme/$live/css" "$swr/public/theme/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" "$swr/public/theme/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
printf 'a\n' > "$swr/public/theme/$live/css/all.css"
mkdir -p "$swr/wt"
git -C "$swr" worktree add -q --detach "$swr/wt/live" >/dev/null 2>&1
export WTO_THEME_ROWS_CMD="printf '%s\\t%s\\t%s\\n' $th $ch seed1"
log="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" "$swr/wt/live" 2>&1 >/dev/null)"
[ -f "$swr/wt/live/public/theme/$live/css/all.css" ] && ok "the live theme folder is cloned" || bad "live folder cloned" "present" "missing"
[ -e "$swr/wt/live/public/theme/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" ] && bad "stale folder skipped" "absent" "present" || ok "stale folders are not cloned"
case "$log" in *"only the live theme folders (2 stale skipped)"*) ok "the skip count is logged" ;; *) bad "skip count logged" "2 stale skipped" "$log" ;; esac
is "worktree git status stays clean" "" "$(git -C "$swr/wt/live" status --porcelain)"
git -C "$swr" worktree add -q --detach "$swr/wt/down" >/dev/null 2>&1
export WTO_THEME_ROWS_CMD="false"
log="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" "$swr/wt/down" 2>&1 >/dev/null)"
[ -d "$swr/wt/down/public/theme/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" ] && ok "unknown live set falls back to cloning everything" || bad "fallback full clone" "present" "missing"
case "$log" in *"live theme folders unknown"*) ok "the fallback is logged" ;; *) bad "fallback logged" "unknown" "$log" ;; esac
unset WTO_THEME_ROWS_CMD
else
  echo "== shopware: live theme folders: skipped, needs php with xxh128 =="
fi

echo "== database modes =="
dbmode() { awk -F': ' '/^omit_containers:/{print "omitted"}' "$1/.ddev/config.local.yaml" 2>/dev/null; }
"$WTO_HOME/apply.sh" --db-mode off "$wa" >/dev/null 2>&1
is "mode off leaves ddev's own db container" "" "$(dbmode "$wa")"

# wto_db_name is the piece that decides WHICH database a checkout talks to.
( set -a; WTO_DB_MODE=isolated; set +a
  is "isolated -> the worktree's own database" "myapp_$sa" "$(wto_db_name "$wa")" )
( set -a; WTO_DB_MODE=primary; set +a
  is "primary  -> the PRIMARY checkout's database" "myapp" "$(wto_db_name "$wa")" )

echo "== phpmyadmin repoint override (add-ons never need removing) =="
# A repo's own phpmyadmin add-on, shaped like DDEV's official one.
mkdir -p "$wa/.ddev"
cat > "$wa/.ddev/docker-compose.phpmyadmin.yaml" <<'EOF'
services:
  phpmyadmin:
    image: phpmyadmin:5
    environment:
      - PMA_HOST=db
    depends_on:
      - db
EOF
wto_write_pma_override "$wa" "myapp-shared-db" \
  && ok "returns success when a local add-on exists" \
  || bad "returns success when a local add-on exists" "0 (success)" "1 (failure)"
override="$(wto_pma_override_path "$wa")"
[ -f "$override" ] && ok "override file written" || bad "override file written" "exists" "missing"
is "override points at the shared container, not local db" \
  "      - PMA_HOST=myapp-shared-db" "$(grep 'PMA_HOST' "$override" 2>/dev/null)"
grep -q 'depends_on:' "$wa/.ddev/docker-compose.phpmyadmin.yaml" \
  && ok "the add-on's own depends_on: db is untouched" \
  || bad "add-on's depends_on: db untouched" "present" "missing"

echo "== no local phpmyadmin add-on -> no override, signals fallback =="
rm -f "$wb/.ddev/docker-compose.phpmyadmin.yaml"
wto_write_pma_override "$wb" "myapp-shared-db" \
  && bad "returns failure when no add-on present" "1 (failure)" "0 (success)" \
  || ok "returns failure when no add-on present"
[ -f "$(wto_pma_override_path "$wb")" ] \
  && bad "no override left behind" "absent" "present" \
  || ok "no override left behind"

echo "== db mode off never needs the override =="
wto_write_pma_override "$wa" "" \
  && bad "empty container name -> failure" "1 (failure)" "0 (success)" \
  || ok "empty container name -> failure (mode off)"

echo "== idempotent =="
before="$(cat "$wa/.ddev/config.local.yaml")"
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
is "second run changes nothing" "$before" "$(cat "$wa/.ddev/config.local.yaml")"

echo "== a worktree's own opt-in beats the primary's =="
# The primary says "share deps"; this worktree's own file says "don't".
# Regression guard: the primary's file used to win unconditionally, so a
# checkout that had deliberately switched sharing OFF still got its vendor/
# and node_modules/ symlinked into the shared store.
cat > "$repo/.ddev/worktree-optimizer.env" <<'EOF'
WTO_ENABLED=1
WTO_SHARE_DEPS=1
WTO_DEPS="vendor:composer.lock node_modules:package-lock.json"
WTO_UPLOAD_DIRS="../storage/app/public"
WTO_DB_MODE=off
EOF
cat > "$wb/.ddev/worktree-optimizer.env" <<'EOF'
WTO_ENABLED=1
WTO_SHARE_DEPS=0
WTO_DB_MODE=off
EOF
rm -rf "$wb/vendor" "$wb/node_modules"
mkdir -p "$wb/vendor/pkg1" "$wb/node_modules/m1"
"$WTO_HOME/apply.sh" "$wb" >/dev/null 2>&1
[ -L "$wb/vendor" ]   && bad "worktree opting out keeps a real vendor/" "real directory" "symlink into the store"   || ok "worktree opting out keeps a real vendor/"
[ -L "$wb/node_modules" ]   && bad "worktree opting out keeps a real node_modules/" "real directory" "symlink into the store"   || ok "worktree opting out keeps a real node_modules/"
grep -q '^upload_dirs' "$wb/.ddev/config.local.yaml"   && bad "upload_dirs untouched when this checkout shares nothing" "absent" "present"   || ok "upload_dirs untouched when this checkout shares nothing"

echo "== an opted-out worktree still sheds store symlinks =="
rm -rf "$wb/vendor" "$wb/node_modules"
ln -s "$WTO_STORE_ROOT/myapp/vendor-$(wto_lock_hash "$repo" composer.lock)/vendor" "$wb/vendor"
ln -s "$oldroot" "$wb/node_modules"
"$WTO_HOME/apply.sh" "$wb" >/dev/null 2>&1
[ -d "$wb/vendor" ] && [ ! -L "$wb/vendor" ] && ok "opted-out worktree: vendor symlink becomes a real dir" \
  || bad "opted-out vendor converted" "real dir" "$(ls -ld "$wb/vendor" | cut -c1)"
[ -d "$wb/node_modules" ] && [ ! -L "$wb/node_modules" ] && ok "opted-out worktree: node_modules symlink becomes a real dir" \
  || bad "opted-out node_modules converted" "real dir" "$(ls -ld "$wb/node_modules" | cut -c1)"

# shared <checkout> <dir> — this plugin bind-mounts the checkout's own <dir>.
shared() { grep -qF "\"$1/$2:/var/www/html/$2\"" "$1/.ddev/docker-compose.deps.yaml" 2>/dev/null; }

echo "== the primary's opt-in is still the fallback =="
# A worktree with NO file of its own must still inherit the primary's policy,
# which is why the fallback exists at all.
rm -f "$wb/.ddev/worktree-optimizer.env"
rm -rf "$wb/vendor" "$wb/node_modules"
mkdir -p "$wb/vendor/pkg1" "$wb/node_modules/m1"
# A lockfile hash with no store yet, so apply.sh seeds the store from this
# checkout's real vendor/ and keeps that dir as the checkout's own.
printf '{"a":3}\n' > "$wb/composer.lock"
printf '{"n":3}\n' > "$wb/package-lock.json"
"$WTO_HOME/apply.sh" "$wb" >/dev/null 2>&1
shared "$wb" vendor && ok "no local file -> the primary's share-deps policy still applies" || bad "no local file -> primary policy applies" "mounted" "not mounted"


echo "== opting out reclaims directories that were already shared =="
# The transition itself, with NOTHING deleted first: a checkout that is already
# sharing flips its own policy to off and must get real directories back. Left
# unreconciled, the symlink survived while the dependency mount was dropped, so
# the container saw no vendor/ or node_modules/ at all.
cat > "$repo/.ddev/worktree-optimizer.env" <<'EOF'
WTO_ENABLED=1
WTO_SHARE_DEPS=1
WTO_DEPS="vendor:composer.lock node_modules:package-lock.json"
WTO_DB_MODE=off
EOF
rm -f "$wa/.ddev/worktree-optimizer.env"
rm -rf "$wa/vendor" "$wa/node_modules"
mkdir -p "$wa/vendor/pkg1" "$wa/node_modules/m1"
printf '{"a":9}\n' > "$wa/composer.lock"
printf '{"n":9}\n' > "$wa/package-lock.json"
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
shared "$wa" vendor && ok "precondition: vendor is shared" || bad "precondition: vendor shared" "mounted" "not mounted"

# Now this checkout opts out — and nothing is cleaned up by hand first.
cat > "$wa/.ddev/worktree-optimizer.env" <<'EOF'
WTO_ENABLED=1
WTO_SHARE_DEPS=0
WTO_DB_MODE=off
EOF
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
[ -L "$wa/vendor" ] \
  && bad "vendor reclaimed on opt-out" "real directory" "still a symlink into the store" \
  || ok "vendor reclaimed on opt-out"
[ -L "$wa/node_modules" ] \
  && bad "node_modules reclaimed on opt-out" "real directory" "still a symlink into the store" \
  || ok "node_modules reclaimed on opt-out"
[ -d "$wa/vendor/pkg1" ] && ok "the shared content came back with it" || bad "content preserved" "pkg1" "missing"
[ -f "$wa/.ddev/docker-compose.deps.yaml" ] \
  && bad "dependency mount removed" "absent" "present" \
  || ok "dependency mount removed"
# The store still belongs to whoever else is on that hash.
ch9="$(wto_lock_hash "$wa" composer.lock)"
[ -d "$WTO_STORE_ROOT/myapp/vendor-$ch9" ] && ok "the store is left intact for other checkouts" \
  || bad "store intact" "present" "deleted"

echo "== reconcile reclaims a custom WTO_DEPS dir dropped from the list, not just vendor/node_modules =="
mkdir -p "$wa/assets/img"
printf '{"y":1}\n' > "$wa/yarn.lock"
cat > "$wa/.ddev/worktree-optimizer.env" <<'EOF'
WTO_ENABLED=1
WTO_SHARE_DEPS=1
WTO_DEPS="vendor:composer.lock node_modules:package-lock.json assets:yarn.lock"
WTO_DB_MODE=off
EOF
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
shared "$wa" assets && [ -d "$wa/assets/img" ] && ok "custom dir gets shared like vendor/node_modules" || bad "custom dir shared" "mounted, content kept" "$(ls "$wa/assets" 2>&1)"

# Drop it from WTO_DEPS without touching the symlink by hand.
cat > "$wa/.ddev/worktree-optimizer.env" <<'EOF'
WTO_ENABLED=1
WTO_SHARE_DEPS=1
WTO_DEPS="vendor:composer.lock node_modules:package-lock.json"
WTO_DB_MODE=off
EOF
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
[ -L "$wa/assets" ] \
  && bad "custom dir reclaimed once dropped from WTO_DEPS" "real directory" "still a symlink into the store" \
  || ok "custom dir reclaimed once dropped from WTO_DEPS"
[ -d "$wa/assets/img" ] && ok "its content came back with it" || bad "content preserved" "img" "missing"
shared "$wa" vendor && ok "vendor, still configured, stays shared" || bad "vendor stays shared" "mounted" "not mounted"
grep -q "assets" "$wa/.ddev/docker-compose.deps.yaml" 2>/dev/null \
  && bad "assets mount removed" "absent" "present" \
  || ok "assets mount removed"

echo "== dropping the last mutagen ignore clears skip-worktree; another entry keeps it set =="
# Reset this checkout's mutagen.yml to the committed content and start with no
# skip-worktree bit, then add two plugin-managed ignores the way apply.sh does.
mfile="$wa/.ddev/mutagen/mutagen.yml"
git -C "$wa" show HEAD:.ddev/mutagen/mutagen.yml > "$mfile" 2>/dev/null
git -C "$wa" update-index --no-skip-worktree .ddev/mutagen/mutagen.yml 2>/dev/null || true
wto_ensure_mutagen_ignore "$wa" "vendor"
wto_ensure_mutagen_ignore "$wa" "node_modules"

wto_drop_mutagen_ignore "$wa" "vendor"
skip="$(git -C "$wa" ls-files -v .ddev/mutagen/mutagen.yml | cut -c1)"
is "node_modules still ignored -> skip-worktree stays set" "S" "$skip"

wto_drop_mutagen_ignore "$wa" "node_modules"
skip="$(git -C "$wa" ls-files -v .ddev/mutagen/mutagen.yml | cut -c1)"
is "last ignore dropped -> skip-worktree cleared" "H" "$skip"

echo "== primary-ddev: hosts, DATABASE_URL, domains and hooks (fake docker) =="
# A fake docker: containers in $FAKE_RUNNING are running, every mysql exec logs
# its SQL, the column query answers two columns and the COUNT query 1.
mkdir -p "$tmp/bin"
cat > "$tmp/bin/docker" <<'SH'
#!/usr/bin/env bash
case "$1 $2" in
  "container inspect")
    last="${@: -1}"
    # clone mode: the image and the datadir volume of a container
    case "$*" in *Config.Image*) echo "dbimage"; exit 0 ;; *Config.User*) echo "501:20"; exit 0 ;;
      *ddev_config*) echo "/fake/ddev-config"; exit 0 ;; *Mounts*) echo "${last}-vol"; exit 0 ;; esac
    case "$*" in *State.ExitCode*)
      case "$last" in *-wto-db-seed-build) echo "${FAKE_BUILDER_EXIT:-0}"; exit 0 ;; esac ;; esac
    case "$*" in *State.Paused*)
      for c in $FAKE_PAUSED; do [ "$c" = "$last" ] && { echo true; exit 0; }; done
      echo false; exit 0 ;; esac
    for c in $FAKE_RUNNING; do [ "$c" = "$last" ] && { echo true; exit 0; }; done
    for c in $FAKE_STOPPED; do [ "$c" = "$last" ] && { case "$*" in *State.Running*) echo false ;; esac; exit 0; }; done
    exit 1 ;;
  "start "*) echo "$2" >> "$FAKE_STARTED"; exit 0 ;;
  # Volumes are files under $FAKE_VOLS holding their state: empty, data or
  # incomplete. `run` is the clone's copy: it logs and fills the volume.
  "volume inspect") [ -f "$FAKE_VOLS/$3" ] ;;
  "volume create") v="${@: -1}"; [ -f "$FAKE_VOLS/$v" ] || echo empty > "$FAKE_VOLS/$v"; echo "volume create $*" >> "$FAKE_ARGS" ;;
  "volume rm") rm -f "$FAKE_VOLS/${@: -1}"; echo "volume rm ${@: -1}" >> "$FAKE_ARGS" ;;
  # the seed's throwaway db server (lib-clonedb.sh)
  "run -d") echo "rund $*" >> "$FAKE_ARGS"; exit 0 ;;
  # Like real docker: the shutdown stops the container under the exec (137).
  "exec "*-wto-db-seed-build) echo "builder $*" >> "$FAKE_ARGS"; case "$*" in *shutdown*) exit 137 ;; esac; exit 0 ;;
  "pause "*|"unpause "*) echo "$1 $2" >> "$FAKE_ARGS"; [ "$1" = pause ] && [ "${FAKE_PAUSE_FAILS:-0}" = 1 ] && exit 1; exit 0 ;;
  "rm -f") echo "rm $3" >> "$FAKE_ARGS" ;;
  "run --rm")
    echo "run $*" >> "$FAKE_ARGS"
    vol="$(printf '%s\n' "$@" | sed -n 's#^\(.*\):/v$#\1#p')"
    [ -n "$vol" ] && { cat "$FAKE_VOLS/$vol"; exit 0; }
    dst="$(printf '%s\n' "$@" | sed -n 's#^\(.*\):/dst$#\1#p')"
    case "$*" in *--reflink=always*) [ "${FAKE_NO_REFLINK:-0}" = 1 ] && exit 1 ;; esac
    echo data > "$FAKE_VOLS/$dst" ;;
  "exec ddev-"*|"exec custom-db"*)
    # the seed's dump: exec <c> sh -c <script> sh <dump args...>
    if [ "$3" = sh ] && case "$5" in *mysqldump*) true ;; *) false ;; esac; then
      echo "dump $2 ${*:7}" >> "$FAKE_ARGS"
      [ "${FAKE_DUMP_FAILS:-0}" = 1 ] && exit 1
      echo "-- dump of ${*:7}"; exit 0
    fi
    # mysqladmin ping: fail FAKE_PING_FAILS times first, like a booting mysqld
    echo "ping $*" >> "$FAKE_ARGS"
    if [ "${FAKE_PING_FAILS:-0}" -gt 0 ] && [ -f "$FAKE_PINGS" ]; then
      n="$(cat "$FAKE_PINGS")"; [ "$n" -ge "$FAKE_PING_FAILS" ] || { echo $((n+1)) > "$FAKE_PINGS"; exit 1; }
    fi
    exit 0 ;;
  "exec -i")
    sql="$(cat)"; printf '%s\n' "$sql" >> "$FAKE_LOG"; echo "$*" >> "$FAKE_ARGS"
    case "$sql" in
      *information_schema.TABLES*) cat "$FAKE_TABLES" ;;
      *information_schema.SCHEMATA*) echo "utf8mb4 COLLATE utf8mb4_unicode_ci" ;;
      *"catalog/search/%"*) cat "$FAKE_MAGENTO_SEARCH" 2>/dev/null ;;
      *information_schema*) echo "sales_channel_id,language_id" ;;
      *"SELECT COUNT"*) echo 1 ;;
    esac ;;
esac
SH
chmod +x "$tmp/bin/docker"
export FAKE_LOG="$tmp/docker.log" FAKE_RUNNING="" FAKE_STOPPED="" FAKE_STARTED="$tmp/started.log" FAKE_ARGS="$tmp/args.log" FAKE_PINGS="$tmp/pings"

shop="$tmp/shop"
mkdir -p "$shop/.ddev"
cat > "$shop/.ddev/config.yaml" <<'YAML'
name: shop
type: shopware6
additional_hostnames: [admin, "*.wild"]
additional_fqdns:
    - Shop.localhost   # the one the data uses
database:
    type: mysql
hooks:
    post-start:
        - exec-host: echo own-hook
YAML
printf 'APP_URL=https://shop.ddev.site\n' > "$shop/.env.local"
git -C "$shop" init -q && git -C "$shop" config user.email t@t.dk && git -C "$shop" config user.name t
git -C "$shop" add -A >/dev/null && git -C "$shop" commit -qm init
printf 'x\n' > "$shop/install.lock"
mkdir -p "$shop/public/theme/abc"
git -C "$shop" worktree add -q --detach "$shop/wt/one" >/dev/null 2>&1
git -C "$shop" worktree add -q --detach "$shop/wt/two" >/dev/null 2>&1
s1="$shop/wt/one"; s2="$shop/wt/two"
cp "$shop/.env.local" "$s1/.env.local"

is "yaml flow list" "admin *.wild" "$(wto_yaml_list "$shop/.ddev/config.yaml" additional_hostnames | tr '\n' ' ' | sed 's/ $//')"
is "yaml block list, comment stripped" "Shop.localhost" "$(wto_yaml_list "$shop/.ddev/config.yaml" additional_fqdns)"
is "primary hosts: name, hostnames, fqdns; wildcards dropped" "shop.ddev.site admin.ddev.site shop.localhost" \
  "$(wto_primary_hosts "$shop" | tr '\n' ' ' | sed 's/ $//')"
printf 'project_tld: test\n' >> "$s2/.ddev/config.yaml"
is "project_tld is honoured" "shop-two.test" "$(wto_worktree_host "$s2")"
git -C "$s2" checkout -q -- .ddev/config.yaml
is "worktree host" "shop-one.ddev.site" "$(wto_worktree_host "$s1")"
is "primary db container" "ddev-shop-db" "$(wto_primary_container "$s1" db)"
( WTO_DB_MODE=primary-ddev; is "primary-ddev -> DDEV's own db" "db" "$(wto_db_name "$s1")" )

PATH="$tmp/bin:$PATH"
out="$("$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" 2>&1)"; rc=$?
[ "$rc" -ne 0 ] && ok "no primary db container -> apply fails" || bad "no primary db container -> apply fails" "non-zero" "$rc"
case "$out" in *"run ddev start in $shop first"*) ok "and says to run ddev start in the primary" ;;
  *) bad "missing primary message" "run ddev start in $shop first" "$out" ;; esac
is "nothing written while the primary is down" "APP_URL=https://shop.ddev.site" "$(cat "$s1/.env.local")"

# A stopped (but existing) primary db container is started, never created.
FAKE_STOPPED="ddev-shop-db"; : > "$FAKE_STARTED"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1; rc=$?
is "stopped primary db container -> apply succeeds" "0" "$rc"
is "and starts exactly that container" "ddev-shop-db" "$(cat "$FAKE_STARTED")"
grep -q '^ping exec ddev-shop-db mysqladmin ping' "$FAKE_ARGS" \
  && ok "it waits for mysqld after starting it" || bad "waits for mysqld" "a mysqladmin ping" "none"
# mysqld still booting: two failed pings, then ready; domain SQL must still run.
FAKE_STOPPED="ddev-shop-db"; FAKE_RUNNING=""; echo 0 > "$FAKE_PINGS"; : > "$FAKE_LOG"
FAKE_PING_FAILS=2 "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1; rc=$?
is "apply rides out a db that is not ready yet" "0" "$rc"
is "after the failed pings the ping count is 2" "2" "$(cat "$FAKE_PINGS")"
grep -q '^INSERT INTO sales_channel_domain' "$FAKE_LOG" && ok "domain SQL ran after the wait" || bad "domain SQL ran" "INSERT" "none"
rm -f "$FAKE_PINGS"
FAKE_STOPPED=""

FAKE_RUNNING="ddev-shop-db ddev-shop-opensearch"
: > "$FAKE_LOG"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1; rc=$?
is "apply succeeds with the primary up" "0" "$rc"
is "DATABASE_URL -> the primary's DDEV db" "DATABASE_URL=mysql://db:db@ddev-shop-db:3306/db" "$(grep '^DATABASE_URL=' "$s1/.env.local")"
is "APP_URL -> the worktree host" "APP_URL=https://shop-one.ddev.site" "$(grep '^APP_URL=' "$s1/.env.local")"
is "search -> the primary's container" "OPENSEARCH_URL=http://ddev-shop-opensearch:9200" "$(grep '^OPENSEARCH_URL=' "$s1/.env.local")"
[ -f "$s1/install.lock" ] && ok "install.lock copied from the primary" || bad "install.lock copied" "present" "missing"
grep -qx 'disable_settings_management: true' "$s1/.ddev/config.local.yaml" \
  && ok "DDEV settings management off (it would reset DATABASE_URL)" || bad "disable_settings_management" "true" "missing"
hooks_cfg="$s1/.ddev/config.worktree-optimizer.local.yaml"
grep -q 'bin/console cache:clear' "$hooks_cfg" 2>/dev/null && ok "shopware worktree gets a cache:clear post-start hook" \
  || bad "cache:clear hook" "present" "$(cat "$hooks_cfg" 2>&1)"
grep -q override_config "$hooks_cfg" && bad "hook file merges (no override_config)" "absent" "present" \
  || ok "hook file merges with the repo's own hooks (no override_config)"
grep -q 'hooks' "$s1/.ddev/config.local.yaml" && bad "override file carries no hooks" "absent" "present" \
  || ok "the override file carries no hooks, so the repo's own survive"
is "one INSERT per primary host" "3" "$(grep -c '^INSERT INTO sales_channel_domain' "$FAKE_LOG")"
grep '^INSERT' "$FAKE_LOG" | grep -q "'://', 'shop-one.ddev.site'" && ok "rows are copied to the worktree host" \
  || bad "insert targets the worktree host" "shop-one.ddev.site" "$(head -c 300 "$FAKE_LOG")"
is "every insert is guarded by NOT EXISTS (idempotent)" "3" "$(grep '^INSERT' "$FAKE_LOG" | grep -c 'NOT EXISTS')"
grep '^INSERT' "$FAKE_LOG" | grep -q "= 'shop.localhost'" && ok "matches the exact primary host" \
  || bad "host match" "= 'shop.localhost'" "missing"
grep -qE '^(UPDATE|DELETE)' "$FAKE_LOG" && bad "existing rows never rewritten" "no UPDATE/DELETE" "found" \
  || ok "existing rows are never rewritten"
grep -qF "\"$shop/public/theme:/var/www/html/public/theme\"" "$s1/.ddev/docker-compose.deps.yaml" 2>/dev/null \
  && ok "the primary's compiled theme is bind-mounted (seed lives in the shared db)" \
  || bad "public/theme mount" "mounted from the primary" "$(cat "$s1/.ddev/docker-compose.deps.yaml" 2>&1)"
before="$(cat "$s1/.env.local")"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1
is "re-run leaves .env.local as it was" "$before" "$(cat "$s1/.env.local")"

# Drift: something (an agent, a setup step) rewrote the env file to the
# worktree's OWN containers. apply.sh puts it back on every run.
drift() { sed -i.bak -e 's#@ddev-shop-db:#@ddev-shop-one-db:#' -e 's#//ddev-shop-opensearch:#//ddev-shop-one-elasticsearch:#' "$s1/.env.local"; rm -f "$s1/.env.local.bak"; }
drift
grep -q 'ddev-shop-one-db' "$s1/.env.local" && ok "drift set up: .env.local names the worktree's own db" || bad "drift setup" "own db host" "$(cat "$s1/.env.local")"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1; rc=$?
is "drifted .env.local: apply succeeds" "0" "$rc"
is "drifted DATABASE_URL repaired to the primary's db" "DATABASE_URL=mysql://db:db@ddev-shop-db:3306/db" "$(grep '^DATABASE_URL=' "$s1/.env.local")"
is "drifted OPENSEARCH_URL repaired to the primary's search" "OPENSEARCH_URL=http://ddev-shop-opensearch:9200" "$(grep '^OPENSEARCH_URL=' "$s1/.env.local")"

# Drifted search with the primary's search stopped: apply points it at the
# primary's container anyway (a worktree never runs its own) and says to start it.
drift
FAKE_RUNNING="ddev-shop-db"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" 2>&1)"; rc=$?
is "drift with the primary's search stopped: apply succeeds" "0" "$rc"
is "OPENSEARCH_URL still points at the primary's search" "OPENSEARCH_URL=http://ddev-shop-elasticsearch:9200" "$(grep '^OPENSEARCH_URL=' "$s1/.env.local")"
case "$out" in *"ddev-shop-elasticsearch is not running"*"ddev start"*) ok "and logs that the primary's search must be started" ;;
  *) bad "primary search stopped message" "is not running ... ddev start" "$out" ;; esac
FAKE_RUNNING="ddev-shop-db ddev-shop-opensearch"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1

: > "$FAKE_LOG"
cp "$shop/.env.local" "$tmp/primary.env"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$shop" >/dev/null 2>&1
is "primary checkout: .env.local untouched" "$(cat "$tmp/primary.env")" "$(cat "$shop/.env.local")"
[ -f "$shop/.ddev/config.worktree-optimizer.local.yaml" ] && bad "primary gets no hook file" "absent" "present" || ok "primary gets no hook file"
[ -s "$FAKE_LOG" ] && bad "primary adds no domains" "no SQL" "$(head -c 200 "$FAKE_LOG")" || ok "primary adds no domains"

# Container and database can be overridden for repos whose ddev setup differs.
FAKE_RUNNING="custom-db"; : > "$FAKE_STARTED"; : > "$FAKE_ARGS"
printf 'DATABASE_URL=x\n' > "$s2/.env.local"
printf 'WTO_ENABLED=1\nWTO_DB_MODE=primary-ddev\nWTO_SHARED_DB_CONTAINER=custom-db\nWTO_DB_NAME=shopdb\nWTO_DB_ENV_FILE=.env.local\nWTO_DB_ENV_STYLE=url\n' > "$s2/.ddev/worktree-optimizer.env"
"$WTO_HOME/apply.sh" "$s2" >/dev/null 2>&1
is "WTO_SHARED_DB_CONTAINER + WTO_DB_NAME override host and database" \
  "DATABASE_URL=mysql://db:db@custom-db:3306/shopdb" "$(grep '^DATABASE_URL=' "$s2/.env.local")"
is "domain SQL and the live theme query go to the overridden container and database" "3" \
  "$(grep -c 'custom-db.* shopdb$' "$FAKE_ARGS")"
grep -q ' db$' "$FAKE_ARGS" && bad "no SQL hits the default db under the override" "none" "$(cat "$FAKE_ARGS")" \
  || ok "no SQL hits the default db under the override"
rm -f "$s2/.ddev/worktree-optimizer.env"

# Laravel on primary-ddev: DB_* keys, no domain step, no hooks.
FAKE_RUNNING="ddev-myapp-db"
: > "$FAKE_LOG"
printf 'DB_HOST=db\n' > "$wa/.env"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$wa" >/dev/null 2>&1
is "laravel: DB_HOST -> the primary's DDEV db" "DB_HOST=ddev-myapp-db" "$(grep '^DB_HOST=' "$wa/.env")"
is "laravel: DB_DATABASE=db" "DB_DATABASE=db" "$(grep '^DB_DATABASE=' "$wa/.env")"
[ -s "$FAKE_LOG" ] && bad "non-shopware: no domain step" "no SQL" "$(head -c 200 "$FAKE_LOG")" || ok "non-shopware: no domain step"
[ -f "$wa/.ddev/config.worktree-optimizer.local.yaml" ] && bad "non-shopware: no hook file" "absent" "present" || ok "non-shopware: no hook file"
grep -q disable_settings_management "$wa/.ddev/config.local.yaml" && bad "non-shopware keeps settings management" "absent" "present" \
  || ok "non-shopware keeps DDEV settings management"

[ -f "$wa/.ddev/docker-compose.deps.yaml" ] && grep -q public/theme "$wa/.ddev/docker-compose.deps.yaml" \
  && bad "non-shopware: no theme mount" "absent" "present" || ok "non-shopware: no theme mount"
WTO_MOUNT_FROM_PRIMARY="" FAKE_RUNNING="ddev-shop-db" "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1
[ -f "$s1/.ddev/docker-compose.deps.yaml" ] && bad "WTO_MOUNT_FROM_PRIMARY=\"\" mounts nothing" "no compose file" "present" \
  || ok "WTO_MOUNT_FROM_PRIMARY=\"\" mounts nothing"
# Idle services: phpmyadmin, mydumper and the search service go off, the db is
# omitted, rabbitmq stays.
addon() { printf '#ddev-generated\nservices:\n  %s:\n    image: x\n%s' "$2" "${3:-}" > "$1/.ddev/docker-compose.$2.yaml"; }
addon "$s1" phpmyadmin '    environment:
      - HTTPS_EXPOSE=8037:80
    depends_on:
      - db
'
addon "$s1" mydumper '    depends_on:
      db:
        condition: service_started
'
addon "$s1" elasticsearch
addon "$s1" rabbitmq
addon "$shop" phpmyadmin '    environment:
      - HTTPS_EXPOSE=8137:80
'
idle="$s1/.ddev/docker-compose.zz-worktree-idle.yaml"
FAKE_RUNNING="ddev-shop-db ddev-shop-elasticsearch"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" 2>&1)"
for svc in phpmyadmin mydumper elasticsearch; do
  grep -A1 "^  ${svc}:" "$idle" | grep -q 'profiles: \[wto-disabled\]' \
    && ok "$svc is switched off" || bad "$svc switched off" "profile" "$(cat "$idle" 2>&1)"
done
grep -q 'rabbitmq' "$idle" && bad "rabbitmq stays on" "absent" "present" || ok "rabbitmq stays on"
# DDEV validates every service, profile or not: a switched-off add-on that still
# says depends_on: db breaks the project once the db is omitted.
for svc in phpmyadmin mydumper; do
  grep -A2 "^  ${svc}:" "$idle" | grep -q 'depends_on: !reset \[\]' \
    && ok "$svc drops its depends_on: db" || bad "$svc depends_on reset" "depends_on: !reset []" "$(cat "$idle" 2>&1)"
done
grep -A2 '^  elasticsearch:' "$idle" | grep -q depends_on \
  && bad "elasticsearch keeps its depends_on untouched" "no reset" "$(cat "$idle")" || ok "elasticsearch keeps its depends_on untouched"
grep -qx 'omit_containers: \[db\]' "$s1/.ddev/config.local.yaml" && ok "the worktree's own db is omitted" \
  || bad "omit_containers" "[db]" "$(cat "$s1/.ddev/config.local.yaml")"
case "$out" in *"https://shop.ddev.site:8137"*) ok "apply prints the primary's phpmyadmin URL" ;;
  *) bad "phpmyadmin URL" "https://shop.ddev.site:8137" "$out" ;; esac
[ -f "$(wto_pma_override_path "$s1")" ] && bad "no PMA_HOST repoint for a switched-off phpmyadmin" "absent" "present" \
  || ok "no PMA_HOST repoint for a switched-off phpmyadmin"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$shop" >/dev/null 2>&1
[ -f "$shop/.ddev/docker-compose.zz-worktree-idle.yaml" ] && bad "primary checkout switches nothing off" "absent" "present" \
  || ok "primary checkout switches nothing off"
grep -q omit_containers "$shop/.ddev/config.local.yaml" && bad "primary checkout keeps its db" "no omit" "omit" \
  || ok "primary checkout keeps its db"

echo "== a worktree nested in a registered project is registered itself =="
# DDEV 1.25 resolves an unregistered project nested inside a registered one to
# the outer project, so `ddev start` in <primary>/wt/one would start the primary.
printf 'shop:\n    approot: %s\n' "$shop" > "$WTO_DDEV_PROJECT_LIST"
FAKE_RUNNING="ddev-shop-db" "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1
is "nested worktree registered at its own path" "$s1" "$(wto_ddev_approot shop-one)"
is "the primary's entry is kept" "$shop" "$(wto_ddev_approot shop)"
cp "$WTO_DDEV_PROJECT_LIST" "$tmp/list.before"
FAKE_RUNNING="ddev-shop-db" "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1
cmp -s "$tmp/list.before" "$WTO_DDEV_PROJECT_LIST" && ok "a second run adds nothing" \
  || bad "a second run adds nothing" "unchanged" "$(cat "$WTO_DDEV_PROJECT_LIST")"
printf 'shop:\n    approot: %s\n' "$shop" > "$WTO_DDEV_PROJECT_LIST"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$shop" >/dev/null 2>&1
is "the primary checkout registers nothing" "1" "$(grep -c approot "$WTO_DDEV_PROJECT_LIST")"
printf 'other:\n    approot: /nowhere/other\n' > "$WTO_DDEV_PROJECT_LIST"
FAKE_RUNNING="ddev-shop-db" "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1
is "a worktree under no registered project is left to ddev start" "" "$(wto_ddev_approot shop-one)"
printf 'shop:\n    approot: %s' "$shop" > "$WTO_DDEV_PROJECT_LIST"
FAKE_RUNNING="ddev-shop-db" "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1
is "a list without a final newline keeps the primary's entry" "$shop" "$(wto_ddev_approot shop)"
is "and gets the worktree's entry on its own line" "$s1" "$(wto_ddev_approot shop-one)"
# The list is shared by every ddev project on the machine: the read-check-append
# runs under a lock, and a lock held by a live process stops apply.
printf 'shop:\n    approot: %s\n' "$shop" > "$WTO_DDEV_PROJECT_LIST"
mkdir "$WTO_DDEV_PROJECT_LIST.lock" && printf '%s\n' "$$" > "$WTO_DDEV_PROJECT_LIST.lock/pid"
WTO_LOCK_WAIT=0 FAKE_RUNNING="ddev-shop-db" "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1; rc=$?
[ "$rc" -ne 0 ] && ok "a held project-list lock fails apply" || bad "a held project-list lock fails apply" "non-zero" "$rc"
is "and registers nothing while it is held" "" "$(wto_ddev_approot shop-one)"
rm -rf "$WTO_DDEV_PROJECT_LIST.lock"
FAKE_RUNNING="ddev-shop-db" "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1 &
FAKE_RUNNING="ddev-shop-db" "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s2" >/dev/null 2>&1 &
wait
is "two worktrees applied at once: the first is registered" "$s1" "$(wto_ddev_approot shop-one)"
is "two worktrees applied at once: the second is registered" "$s2" "$(wto_ddev_approot shop-two)"
[ -e "$WTO_DDEV_PROJECT_LIST.lock" ] && bad "the project-list lock is released" "absent" "present" || ok "the project-list lock is released"
rm -f "$WTO_DDEV_PROJECT_LIST"
FAKE_RUNNING="ddev-shop-db" "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1
[ -e "$WTO_DDEV_PROJECT_LIST" ] && bad "no project list -> none created" "absent" "present" || ok "no project list -> none created"

# The primary's search is stopped but the project uses it: the worktree still
# never starts its own, and reads the primary's.
FAKE_RUNNING="ddev-shop-db"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1
grep -A1 '^  elasticsearch:' "$idle" | grep -q 'wto-disabled' && ok "enabled search, primary stopped: own search stays off" \
  || bad "own search off with the primary's stopped" "wto-disabled" "$(cat "$idle" 2>&1)"
is "enabled search, primary stopped: OPENSEARCH_URL -> the primary's search" "OPENSEARCH_URL=http://ddev-shop-elasticsearch:9200" "$(grep '^OPENSEARCH_URL=' "$s1/.env.local")"

# The primary has search switched off while this worktree's branch uses it: the
# primary's container can never start, so the worktree keeps its own.
printf 'SHOPWARE_ES_ENABLED=0\n' > "$shop/.env"
printf 'WTO_ENABLED=1\nWTO_DB_MODE=off\n' > "$shop/.ddev/worktree-optimizer.env"
printf 'SHOPWARE_ES_ENABLED=1\n' > "$s1/.env"
FAKE_RUNNING="ddev-shop-db"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" 2>&1)"
grep -q '^  elasticsearch:' "$idle" 2>/dev/null && bad "primary search off: worktree keeps its own search" "not idled" "$(cat "$idle")" \
  || ok "primary search off, worktree search on: the worktree keeps its own search"
grep -q '^OPENSEARCH_URL=' "$s1/.env.local" && bad "no URL to a primary search that cannot start" "absent" "$(cat "$s1/.env.local")" \
  || ok "and no OPENSEARCH_URL to the primary"
case "$out" in *"primary has search switched off"*"WTO_SEARCH=on"*) ok "and says to set WTO_SEARCH=on in the primary" ;; *) bad "primary-off hint" "WTO_SEARCH=on" "$out" ;; esac
rm -f "$shop/.env" "$shop/.ddev/worktree-optimizer.env" "$s1/.env"

# Search switched off in the env: no search container anywhere, whatever the db mode.
printf 'SHOPWARE_ES_ENABLED=0\n' > "$s1/.env"
printf 'SHOPWARE_ES_ENABLED=0\n' > "$shop/.env"
FAKE_RUNNING="ddev-shop-db ddev-shop-elasticsearch"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1
grep -A1 '^  elasticsearch:' "$idle" | grep -q 'wto-disabled' && ok "search off: the worktree's search is switched off" \
  || bad "search off in the worktree" "wto-disabled" "$(cat "$idle" 2>&1)"
grep -q '^OPENSEARCH_URL=' "$s1/.env.local" && bad "search off: OPENSEARCH_URL not written" "absent" "$(cat "$s1/.env.local")" \
  || ok "search off: no OPENSEARCH_URL pointing at a search nobody reads"
addon "$shop" elasticsearch
printf 'WTO_ENABLED=1\nWTO_DB_MODE=off\n' > "$shop/.ddev/worktree-optimizer.env"
"$WTO_HOME/apply.sh" "$shop" >/dev/null 2>&1
grep -A1 '^  elasticsearch:' "$shop/.ddev/docker-compose.zz-worktree-idle.yaml" 2>/dev/null | grep -q 'wto-disabled' \
  && ok "search off: the primary's search is switched off too" || bad "search off in the primary" "wto-disabled" "$(cat "$shop/.ddev/docker-compose.zz-worktree-idle.yaml" 2>&1)"
grep -q phpmyadmin "$shop/.ddev/docker-compose.zz-worktree-idle.yaml" && bad "primary only loses its search" "search only" "$(cat "$shop/.ddev/docker-compose.zz-worktree-idle.yaml")" \
  || ok "the primary loses only its search"
"$WTO_HOME/apply.sh" --db-mode off "$s1" >/dev/null 2>&1
grep -A1 '^  elasticsearch:' "$idle" 2>/dev/null | grep -q 'wto-disabled' \
  && ok "search off applies in db mode off" || bad "search off in mode off" "wto-disabled" "$(cat "$idle" 2>&1)"
# WTO_SEARCH=on keeps it; the env turned back on brings it back.
WTO_SEARCH=on "$WTO_HOME/apply.sh" --db-mode off "$s1" >/dev/null 2>&1
[ -f "$idle" ] && bad "WTO_SEARCH=on keeps search" "no override" "$(cat "$idle")" || ok "WTO_SEARCH=on keeps search"
printf 'SHOPWARE_ES_ENABLED=1\n' > "$s1/.env"
"$WTO_HOME/apply.sh" --db-mode off "$s1" >/dev/null 2>&1
[ -f "$idle" ] && bad "env back to enabled brings search back" "no override" "$(cat "$idle")" || ok "env back to enabled brings search back"
# A real env var from DDEV web_environment beats the dotenv files: search stays on.
printf 'SHOPWARE_ES_ENABLED=0\n' > "$s1/.env"
printf 'web_environment:\n  - SHOPWARE_ES_ENABLED=1\n' > "$s1/.ddev/config.web-env.yaml"
"$WTO_HOME/apply.sh" --db-mode off "$s1" >/dev/null 2>&1
[ -f "$idle" ] && bad "web_environment keeps search on" "no override" "$(cat "$idle")" || ok "web_environment setting the key keeps search on"
rm -f "$s1/.ddev/config.web-env.yaml"
# Real env vars from .ddev/.env or a compose environment block also keep search on.
printf 'SHOPWARE_ES_ENABLED=1\n' > "$s1/.ddev/.env.web"
"$WTO_HOME/apply.sh" --db-mode off "$s1" >/dev/null 2>&1
[ -f "$idle" ] && bad ".ddev/.env.web keeps search on" "no override" "$(cat "$idle")" || ok ".ddev/.env.web setting the key keeps search on"
rm -f "$s1/.ddev/.env.web"
printf 'services:\n  web:\n    environment:\n      - SHOPWARE_ADMIN_ES_ENABLED=1\n' > "$s1/.ddev/docker-compose.extra.yaml"
"$WTO_HOME/apply.sh" --db-mode off "$s1" >/dev/null 2>&1
[ -f "$idle" ] && bad "compose environment keeps search on" "no override" "$(cat "$idle")" || ok "a compose environment setting the key keeps search on"
rm -f "$s1/.ddev/docker-compose.extra.yaml"
# An override in .env.<APP_ENV> wins over .env (elefantprint).
printf 'SHOPWARE_ES_ENABLED=0\n' > "$s1/.env"; printf 'SHOPWARE_ES_ENABLED=1\n' > "$s1/.env.dev"
"$WTO_HOME/apply.sh" --db-mode off "$s1" >/dev/null 2>&1
[ -f "$idle" ] && bad ".env.dev (APP_ENV default dev) keeps search on" "no override" "$(cat "$idle")" || ok ".env.dev override keeps search on"
printf 'APP_ENV=prod\n' >> "$s1/.env"
"$WTO_HOME/apply.sh" --db-mode off "$s1" >/dev/null 2>&1
grep -q wto-disabled "$idle" 2>/dev/null && ok "APP_ENV=prod ignores .env.dev: search off" || bad "APP_ENV picks the env file" "wto-disabled" "none"
printf 'SHOPWARE_ES_ENABLED=0\nSHOPWARE_ADMIN_ES_ENABLED=1\n' > "$s1/.env"; rm -f "$s1/.env.dev"
"$WTO_HOME/apply.sh" --db-mode off "$s1" >/dev/null 2>&1
[ -f "$idle" ] && bad "admin search enabled keeps search on" "no override" "$(cat "$idle")" || ok "SHOPWARE_ADMIN_ES_ENABLED=1 keeps search on"
rm -f "$s1/.env" "$shop/.env"
WTO_SEARCH=off "$WTO_HOME/apply.sh" --db-mode off "$s1" >/dev/null 2>&1
grep -q wto-disabled "$idle" 2>/dev/null && ok "WTO_SEARCH=off forces search off" || bad "WTO_SEARCH=off" "wto-disabled" "none"
rm -f "$shop/.ddev/worktree-optimizer.env" "$shop/.ddev/docker-compose.elasticsearch.yaml" "$shop/.ddev/docker-compose.zz-worktree-idle.yaml"
FAKE_RUNNING="ddev-shop-db"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1

# Another service still needing the db keeps it.
addon "$s1" worker '    depends_on: [db]
'
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" 2>&1)"
grep -q omit_containers "$s1/.ddev/config.local.yaml" && bad "db kept for a remaining dependent" "no omit" "omit" \
  || ok "db is kept when a remaining service depends on it"
case "$out" in *"still needed by worker"*) ok "and says which one" ;; *) bad "dependent message" "still needed by worker" "$out" ;; esac
rm -f "$s1/.ddev/docker-compose.worker.yaml"

# No add-ons at all: nothing to switch off, db still omitted.
mkdir -p "$tmp/held"; mv "$s1"/.ddev/docker-compose.*.yaml "$tmp/held/"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1
[ -f "$idle" ] && bad "no add-ons -> no idle override" "absent" "present" || ok "no add-ons -> no idle override"
grep -qx 'omit_containers: \[db\]' "$s1/.ddev/config.local.yaml" && ok "no add-ons -> db still omitted" || bad "omit db" "[db]" "missing"
mv "$tmp/held"/*.yaml "$s1/.ddev/"

FAKE_RUNNING="ddev-shop-db ddev-shop-elasticsearch"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1
"$WTO_HOME/apply.sh" --db-mode off "$s1" >/dev/null 2>&1
[ -f "$idle" ] && bad "mode off removes the idle override" "absent" "present" || ok "mode off removes the idle override"
grep -q omit_containers "$s1/.ddev/config.local.yaml" && bad "mode off brings the db back" "no omit" "omit" \
  || ok "mode off brings the db back"
rm -f "$s1"/.ddev/docker-compose.{phpmyadmin,mydumper,elasticsearch,rabbitmq}.yaml "$shop/.ddev/docker-compose.phpmyadmin.yaml"

"$WTO_HOME/apply.sh" --db-mode off "$s1" >/dev/null 2>&1
grep -q '^OPENSEARCH_URL=' "$s1/.env.local" && bad "mode off drops OPENSEARCH_URL from the env file" "absent" "$(cat "$s1/.env.local")" \
  || ok "mode off drops OPENSEARCH_URL from the env file"
grep -q '^DATABASE_URL=' "$s1/.env.local" && ok "other env keys survive the switch back" || bad "env keys survive" "DATABASE_URL" "$(cat "$s1/.env.local")"
[ -f "$hooks_cfg" ] && bad "mode off removes the hook file" "absent" "present" || ok "mode off removes the hook file"
grep -q disable_settings_management "$s1/.ddev/config.local.yaml" && bad "mode off: settings management back" "absent" "present" \
  || ok "mode off hands settings management back to DDEV"

echo "== primary-ddev: the primary's redis, own db numbers per worktree =="
git -C "$shop" worktree add -q --detach "$shop/wt/three" >/dev/null 2>&1
s3="$shop/wt/three"
redis_env() { printf 'REDIS_CACHE_HOST="redis"\nREDIS_CACHE_PORT="6379"\nREDIS_CACHE_DATABASE="0"\nREDIS_HTTP_CACHE_DATABASE="1"\n'; }
{ printf 'DATABASE_URL=x\n'; redis_env; } > "$s1/.env.local"
cat >> "$s1/.ddev/config.yaml" <<'YAML'
    post-import-db:
        - exec-host: echo imported
        - exec: redis-cli flushall
          service: redis
YAML
sed -i.bak 's#- exec-host: echo own-hook#- exec-host: echo own-hook\n        - exec-host: "ddev exec -s redis redis-cli CONFIG SET maxmemory-policy volatile-lfu"#' "$s1/.ddev/config.yaml"; rm -f "$s1/.ddev/config.yaml.bak"
addon "$s1" redis
addon "$s1" rabbitmq
idle="$s1/.ddev/docker-compose.zz-worktree-idle.yaml"
FAKE_RUNNING="ddev-shop-db ddev-shop-redis"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" 2>&1)"; rc=$?
is "redis: apply succeeds" "0" "$rc"
is "redis: host -> the primary's container" "REDIS_CACHE_HOST=ddev-shop-redis" "$(grep '^REDIS_CACHE_HOST=' "$s1/.env.local")"
is "redis: cache db is the first free pair (0 and 1 are the primary's)" "REDIS_CACHE_DATABASE=2" "$(grep '^REDIS_CACHE_DATABASE=' "$s1/.env.local")"
is "redis: http cache db is the other half" "REDIS_HTTP_CACHE_DATABASE=3" "$(grep '^REDIS_HTTP_CACHE_DATABASE=' "$s1/.env.local")"
is "redis: the port is left as it was" 'REDIS_CACHE_PORT="6379"' "$(grep '^REDIS_CACHE_PORT=' "$s1/.env.local")"
grep -A1 '^  redis:' "$idle" | grep -q 'profiles: \[wto-disabled\]' && ok "redis: the worktree's own redis is switched off" \
  || bad "own redis switched off" "profile" "$(cat "$idle" 2>&1)"
grep -q rabbitmq "$idle" && bad "redis: rabbitmq stays per worktree" "absent" "present" || ok "redis: rabbitmq stays per worktree"
case "$out" in *"using the primary's ddev-shop-redis, db 2"*) ok "redis: apply says what it did" ;; *) bad "redis log line" "using the primary's ddev-shop-redis, db 2" "$out" ;; esac
lc="$s1/.ddev/config.local.yaml"
grep -q 'echo own-hook' "$lc" && grep -q 'echo imported' "$lc" && ok "redis: the repo's other hooks are carried over" \
  || bad "other hooks carried over" "own-hook and imported" "$(cat "$lc")"
grep -qi 'redis' <(sed -n '/^hooks:/,$p' "$lc") && bad "redis: no hook may run in the switched-off redis" "none" "$(cat "$lc")" \
  || ok "redis: hooks that use the switched-off redis are dropped"
grep -q '^override_config: true' "$lc" && ok "redis: override_config replaces the repo's hooks" || bad "override_config" "true" "missing"
before="$(cat "$s1/.env.local")"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1
is "redis: a restart keeps the same pair and env" "$before" "$(cat "$s1/.env.local")"
is "redis: one saved line per worktree" "1" "$(grep -c "^$s1	" "$(wto_redis_registry "$shop")")"
is "redis: the primary checkout has no pair" "0" "$(grep -c "^$shop	" "$(wto_redis_registry "$shop")")"

# A second worktree takes the next pair; when none is left it keeps its own redis.
{ printf 'DATABASE_URL=x\n'; redis_env; } > "$s3/.env.local"
addon "$s3" redis
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s3" >/dev/null 2>&1
is "redis: the next worktree gets the next pair" "REDIS_CACHE_DATABASE=4|REDIS_HTTP_CACHE_DATABASE=5" \
  "$(grep -E '^REDIS_(HTTP_)?CACHE_DATABASE=' "$s3/.env.local" | sort | tr '\n' '|' | sed 's/|$//')"
{ printf 'DATABASE_URL=x\n'; redis_env; } > "$s3/.env.local"
"$WTO_HOME/apply.sh" --db-mode off "$s3" >/dev/null 2>&1
printf 'WTO_ENABLED=1\nWTO_DB_MODE=primary-ddev\nWTO_REDIS_DATABASES=4\nWTO_DB_ENV_FILE=.env.local\nWTO_DB_ENV_STYLE=url\n' > "$s3/.ddev/worktree-optimizer.env"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" --db-mode default "$s3" 2>&1)"; rc=$?
is "redis: no free pair -> apply still succeeds" "0" "$rc"
case "$out" in *"no free db number pair left on ddev-shop-redis"*"keeping this worktree's own redis"*) ok "redis: the fallback is logged" ;;
  *) bad "fallback log line" "no free db number pair ... keeping" "$out" ;; esac
is "redis: the fallback leaves the env values alone" "$(redis_env)" "$(grep '^REDIS_' "$s3/.env.local")"
grep -q '^  redis:' "$s3/.ddev/docker-compose.zz-worktree-idle.yaml" 2>/dev/null \
  && bad "redis: the fallback keeps its own redis service" "not switched off" "switched off" || ok "redis: the fallback keeps its own redis service"
rm -f "$s3/.ddev/worktree-optimizer.env"

# The primary's redis is missing or a repo without these keys: nothing changes.
FAKE_RUNNING="ddev-shop-db"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s3" 2>&1)"
case "$out" in *"container ddev-shop-redis does not exist"*) ok "redis: a missing primary redis is logged" ;; *) bad "missing redis log" "does not exist" "$out" ;; esac
is "redis: and the env stays" "$(redis_env)" "$(grep '^REDIS_' "$s3/.env.local")"
FAKE_RUNNING="ddev-shop-db ddev-shop-redis"
printf 'DATABASE_URL=x\n' > "$s3/.env.local"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s3" >/dev/null 2>&1
grep -q REDIS "$s3/.env.local" && bad "redis: a repo without the keys is unchanged" "no REDIS keys" "$(cat "$s3/.env.local")" \
  || ok "redis: a repo without the keys is unchanged"
FAKE_STOPPED="ddev-shop-redis"; FAKE_RUNNING="ddev-shop-db"; : > "$FAKE_STARTED"
{ printf 'DATABASE_URL=x\n'; redis_env; } > "$s3/.env.local"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s3" >/dev/null 2>&1
grep -qx 'ddev-shop-redis' "$FAKE_STARTED" && ok "redis: a stopped primary redis is started" || bad "redis started" "ddev-shop-redis" "$(cat "$FAKE_STARTED")"
FAKE_STOPPED=""; FAKE_RUNNING="ddev-shop-db ddev-shop-redis"
"$WTO_HOME/apply.sh" --db-mode off "$s3" >/dev/null 2>&1

# Off: the worktree's own redis and its old env values come back, the pair is free.
"$WTO_HOME/apply.sh" --db-mode off "$s1" >/dev/null 2>&1
is "redis: mode off restores the env values" "$(redis_env)" "$(grep '^REDIS_' "$s1/.env.local")"
[ -f "$idle" ] && grep -q '^  redis:' "$idle" && bad "redis: mode off switches its own redis back on" "not switched off" "switched off" \
  || ok "redis: mode off switches its own redis back on"
grep -q '^hooks' "$s1/.ddev/config.local.yaml" && bad "redis: mode off hands the repo's hooks back" "no hooks in the override" "present" \
  || ok "redis: mode off hands the repo's hooks back"
is "redis: mode off frees the pair" "0" "$(grep -c "^$s1	" "$(wto_redis_registry "$shop")")"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1
is "redis: a freed pair is handed out again" "REDIS_CACHE_DATABASE=2" "$(grep '^REDIS_CACHE_DATABASE=' "$s1/.env.local")"

# Registered paths of gone worktrees are stale and never block allocation.
reg="$(wto_redis_registry "$shop")"
printf '%s\t8\t9\t-\t-\t-\t.env.local\n' "$tmp/gone-worktree" >> "$reg"
is "redis: a gone worktree is stale, live ones are not" "$tmp/gone-worktree" "$(wto_redis_stale "$shop")"
is "redis: its numbers are free" "4 5" "$(wto_redis_free_pair "$shop" 16)"
wto_redis_forget "$shop" "$tmp/gone-worktree"
is "redis: forgetting drops only that line" "1" "$(wc -l < "$reg" | tr -d ' ')"
git -C "$shop" checkout -q -- .ddev/config.yaml 2>/dev/null; git -C "$s1" checkout -q -- .ddev/config.yaml
rm -f "$s1"/.ddev/docker-compose.{redis,rabbitmq}.yaml "$s3"/.ddev/docker-compose.redis.yaml

all="$(printf 'hooks:\n    post-start:\n        - exec-host: "ddev exec -s redis redis-cli x"\n    post-import-db:\n        - exec-host: echo imported')"
kept="$(printf 'hooks:\n    post-import-db:\n        - exec-host: echo imported')"
is "hooks: an event left empty gets a no-op, so DDEV replaces it" \
  'hooks:|    post-import-db:|        - exec-host: echo imported|    post-start:|        - exec-host: "true"' \
  "$(wto_hooks_with_noops "$all" "$kept" | tr '\n' '|' | sed 's/|$//')"
is "hooks: 2-space indentation is kept" 'hooks:|  post-start:|    - exec-host: "true"' \
  "$(wto_hooks_with_noops "$(printf 'hooks:\n  post-start: [redis-cli x]\n')" "" | tr '\n' '|' | sed 's/|$//')"
is "hooks: nothing kept at all" 'hooks:|    post-start:|        - exec-host: "true"' \
  "$(wto_hooks_with_noops "$(printf 'hooks:\n    post-start:\n        - exec-host: redis')" "" | tr '\n' '|' | sed 's/|$//')"

echo "== primary-ddev: the primary's rabbitmq, own vhost per worktree =="
is "amqp: host and vhost replaced, exchange and query kept" \
  "amqp://u:p@ddev-shop-rabbitmq:5672/wto_x/messages?heartbeat=100" \
  "$(wto_amqp_rewrite 'amqp://u:p@rabbitmq:5672/%2f/messages?heartbeat=100' ddev-shop-rabbitmq wto_x)"
is "amqp: no port, no path" "amqp://u:p@h:5672/v" "$(wto_amqp_rewrite 'amqp://u:p@rabbitmq' h v)"
is "amqp: no credentials" "amqp://h:5673/v?a=1" "$(wto_amqp_rewrite 'amqp://rabbitmq:5673/%2f?a=1' h v)"
is "amqp: user from the DSN" "rabbitmq" "$(wto_amqp_user 'amqp://rabbitmq:secret@rabbitmq:5672/%2f')"
is "amqp: vhost from the slug" "wto_three" "$(wto_rabbit_vhost "$s3")"
amqp_env() { printf 'DATABASE_URL=x\nMESSENGER_TRANSPORT_DSN="amqp://rabbitmq:rabbitmq@rabbitmq:5672/%%2f?connect_timeout=30"\nMESSENGER_TRANSPORT_FAILURE_DSN=doctrine://default?queue_name=failed\n'; }
amqp_env > "$s3/.env.local"
addon "$s3" rabbitmq
FAKE_RUNNING="ddev-shop-db ddev-shop-rabbitmq"; : > "$FAKE_ARGS"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s3" 2>&1)"; rc=$?
is "rabbitmq: apply succeeds" "0" "$rc"
is "rabbitmq: the amqp DSN points at the primary's container and own vhost" \
  "MESSENGER_TRANSPORT_DSN=amqp://rabbitmq:rabbitmq@ddev-shop-rabbitmq:5672/wto_three?connect_timeout=30" \
  "$(grep '^MESSENGER_TRANSPORT_DSN=' "$s3/.env.local")"
is "rabbitmq: a non-amqp DSN is left alone" "MESSENGER_TRANSPORT_FAILURE_DSN=doctrine://default?queue_name=failed" \
  "$(grep '^MESSENGER_TRANSPORT_FAILURE_DSN=' "$s3/.env.local")"
grep -q "exec ddev-shop-rabbitmq sh -c rabbitmqctl -q add_vhost 'wto_three'.*set_permissions -p 'wto_three' 'rabbitmq'" "$FAKE_ARGS" \
  && ok "rabbitmq: the vhost is created with rights for the DSN's user" || bad "vhost created" "add_vhost wto_three" "$(cat "$FAKE_ARGS")"
grep -A1 '^  rabbitmq:' "$s3/.ddev/docker-compose.zz-worktree-idle.yaml" 2>/dev/null | grep -q 'wto-disabled' \
  && ok "rabbitmq: the worktree's own rabbitmq is switched off" || bad "own rabbitmq off" "profile" "$(cat "$s3/.ddev/docker-compose.zz-worktree-idle.yaml" 2>&1)"
case "$out" in *"rabbitmq: using the primary's ddev-shop-rabbitmq, vhost wto_three"*) ok "rabbitmq: apply says what it did" ;; *) bad "rabbitmq log" "using ... vhost wto_three" "$out" ;; esac
before="$(cat "$s3/.env.local")"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s3" >/dev/null 2>&1
is "rabbitmq: a restart keeps the same env" "$before" "$(cat "$s3/.env.local")"
is "rabbitmq: one saved line per key" "1" "$(grep -c "^$s3	" "$(wto_rabbit_registry "$shop")")"
"$WTO_HOME/apply.sh" --db-mode off "$s3" >/dev/null 2>&1
is "rabbitmq: mode off restores the DSN as written" "$(amqp_env | grep MESSENGER)" "$(grep MESSENGER "$s3/.env.local")"
grep -q '^  rabbitmq:' "$s3/.ddev/docker-compose.zz-worktree-idle.yaml" 2>/dev/null \
  && bad "rabbitmq: mode off switches its own back on" "absent" "present" || ok "rabbitmq: mode off switches its own back on"
is "rabbitmq: mode off forgets the saved lines" "0" "$(grep -c "^$s3	" "$(wto_rabbit_registry "$shop")")"
FAKE_RUNNING="ddev-shop-db"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" --db-mode primary-ddev "$s3" 2>&1)"
case "$out" in *"rabbitmq: the primary's container ddev-shop-rabbitmq does not exist"*) ok "rabbitmq: a missing primary rabbitmq is logged" ;; *) bad "missing rabbitmq log" "does not exist" "$out" ;; esac
is "rabbitmq: and the env stays" "$(amqp_env | grep MESSENGER)" "$(grep MESSENGER "$s3/.env.local")"
FAKE_RUNNING="ddev-shop-db ddev-shop-rabbitmq"
printf 'WTO_ENABLED=1\nWTO_DB_MODE=primary-ddev\nWTO_SHARE_RABBITMQ=0\nWTO_DB_ENV_FILE=.env.local\nWTO_DB_ENV_STYLE=url\n' > "$s3/.ddev/worktree-optimizer.env"
"$WTO_HOME/apply.sh" "$s3" >/dev/null 2>&1
is "rabbitmq: WTO_SHARE_RABBITMQ=0 leaves the env alone" "$(amqp_env | grep MESSENGER)" "$(grep MESSENGER "$s3/.env.local")"
rm -f "$s3/.ddev/worktree-optimizer.env"
printf '%s\twto_gone\t.env.local\tMESSENGER_TRANSPORT_DSN\tx\n' "$tmp/gone-worktree" >> "$(wto_rabbit_registry "$shop")"
: > "$FAKE_ARGS"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s3" >/dev/null 2>&1
grep -q "exec ddev-shop-rabbitmq rabbitmqctl -q delete_vhost wto_gone" "$FAKE_ARGS" && ok "rabbitmq: a removed worktree's vhost is dropped" \
  || bad "stale vhost dropped" "delete_vhost wto_gone" "$(cat "$FAKE_ARGS")"
is "rabbitmq: and its lines forgotten" "" "$(wto_rabbit_stale "$shop")"
"$WTO_HOME/apply.sh" --db-mode off "$s3" >/dev/null 2>&1
rm -f "$s3/.ddev/docker-compose.rabbitmq.yaml"

echo "== a --db-mode is saved per checkout =="
printf 'WTO_ENABLED=1\nWTO_DB_MODE=primary-ddev\nWTO_DB_ENV_FILE=.env.local\nWTO_DB_ENV_STYLE=url\n' > "$s3/.ddev/worktree-optimizer.env"
"$WTO_HOME/apply.sh" --db-mode off "$s3" >/dev/null 2>&1
is "saved: in the worktree's own git dir" "off" "$(cat "$(git -C "$s3" rev-parse --absolute-git-dir)/wto-db-mode")"
is "saved: it beats the repo's WTO_DB_MODE" "off" "$(wto_load_config "$s3"; printf %s "$WTO_DB_MODE")"
"$WTO_HOME/apply.sh" "$s3" >/dev/null 2>&1
is "saved: a plain run (the hook's ddev start) keeps it" "off" "$(wto_load_config "$s3"; printf %s "$WTO_DB_MODE")"
"$WTO_HOME/apply.sh" --db-mode default "$s3" >/dev/null 2>&1
is "saved: --db-mode default goes back to the repo's" "primary-ddev" "$(wto_load_config "$s3"; printf %s "$WTO_DB_MODE")"
out="$("$WTO_HOME/apply.sh" --db-mode bogus "$s3" 2>&1)"; rc=$?
is "saved: an unknown mode is refused" "1" "$rc"
[ -f "$(git -C "$s3" rev-parse --absolute-git-dir)/wto-db-mode" ] && bad "saved: and not saved" "absent" "present" || ok "saved: and not saved"
"$WTO_HOME/apply.sh" --db-mode off "$s3" >/dev/null 2>&1
rm -f "$s3/.ddev/worktree-optimizer.env"

echo "== clone: the worktree's own db, a copy-on-write clone of the primary's =="
export FAKE_VOLS="$tmp/vols"; mkdir -p "$FAKE_VOLS"
git -C "$shop" worktree add -q --detach "$shop/wt/four" >/dev/null 2>&1
s4="$shop/wt/four"
printf 'DATABASE_URL=mysql://db:db@db:3306/db\n' > "$s4/.env.local"
( WTO_DB_MODE=clone; is "clone -> DDEV's own db name" "db" "$(wto_db_name "$s4")" )
is "clone: DDEV's volume name" "shop-four-mariadb" "$(wto_worktree_db_volume "$s4")"
FAKE_RUNNING="ddev-shop-db"; FAKE_STOPPED=""; : > "$FAKE_ARGS"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" --db-mode clone "$s4" 2>&1)"; rc=$?
is "clone: apply succeeds" "0" "$rc"
is "clone: the volume is filled" "data" "$(cat "$FAKE_VOLS/shop-four-mariadb" 2>&1)"
is "clone: pause, reflink copy, unpause, in that order" "pause ddev-shop-db|copy|unpause ddev-shop-db" \
  "$(grep -E '^(pause|unpause) |reflink=always' "$FAKE_ARGS" | sed 's/^run .*/copy/' | tr '\n' '|' | sed 's/|$//')"
grep -q 'ddev-shop-db-vol:/src:ro.*shop-four-mariadb:/dst' "$FAKE_ARGS" && ok "clone: from the primary's datadir volume into the worktree's" \
  || bad "clone source/target" "ddev-shop-db-vol -> shop-four-mariadb" "$(cat "$FAKE_ARGS")"
is "clone: DATABASE_URL is DDEV's own db" "DATABASE_URL=mysql://db:db@db:3306/db" "$(grep '^DATABASE_URL=' "$s4/.env.local")"
addon "$s4" phpmyadmin '    depends_on:
      - db
'
"$WTO_HOME/apply.sh" --db-mode clone "$s4" >/dev/null 2>&1
grep -A1 '^  phpmyadmin:' "$s4/.ddev/docker-compose.zz-worktree-idle.yaml" 2>/dev/null | grep -q wto-disabled \
  && ok "clone: phpmyadmin is switched off too (web and db only)" || bad "clone phpmyadmin off" "profile" "$(cat "$s4/.ddev/docker-compose.zz-worktree-idle.yaml" 2>&1)"
grep -q omit_containers "$s4/.ddev/config.local.yaml" && bad "clone: the worktree keeps its db container" "no omit" "$(cat "$s4/.ddev/config.local.yaml")" \
  || ok "clone: the worktree keeps its db container"
hk="$s4/.ddev/config.worktree-optimizer.local.yaml"
is "clone: domains hook in the db service, before cache:clear" \
  "- exec: mysql -uroot -proot db < /mnt/ddev_config/wto-worktree-domains.sql|service: db|- exec: test ! -f vendor/autoload_runtime.php || bin/console cache:clear" \
  "$(sed -n '/post-start:/,$p' "$hk" | tail -n +2 | sed 's/^ *//' | tr '\n' '|' | sed 's/|$//')"
grep -q "shop-four.ddev.site" "$s4/.ddev/wto-worktree-domains.sql" 2>/dev/null && ok "clone: the domain SQL names the worktree host" \
  || bad "domain SQL" "shop-four.ddev.site" "$(cat "$s4/.ddev/wto-worktree-domains.sql" 2>&1)"
grep -q "shop-four" "$(git -C "$shop" rev-parse --git-common-dir)/wto-worktree-domains" 2>/dev/null \
  && bad "clone: its domains are not registered for pruning" "absent" "present" || ok "clone: its domains are not registered for pruning"
grep -q "INSERT" "$FAKE_LOG" && grep -q "shop-four" "$FAKE_LOG" && bad "clone: no domain row goes into the primary" "none" "inserted" \
  || ok "clone: no domain row goes into the primary"
case "$out" in *"db clone: shop-four-mariadb is a copy-on-write clone"*) ok "clone: apply says what it did" ;; *) bad "clone log" "is a copy-on-write clone" "$out" ;; esac
grep -qxF "shop-four	$s4" "$(wto_projects_registry "$s4")" && ok "apply records the worktree's ddev project for prune.sh" \
  || bad "project recorded" "shop-four	$s4" "$(cat "$(wto_projects_registry "$s4")" 2>&1)"
is "clone: the domain SQL stays out of git status" "" "$(git -C "$s4" status --porcelain --untracked-files=all | grep wto-worktree-domains)"

: > "$FAKE_ARGS"
"$WTO_HOME/apply.sh" --db-mode clone "$s4" >/dev/null 2>&1
grep -q '^pause' "$FAKE_ARGS" && bad "clone: a restart never clones over the worktree's data" "no pause" "$(cat "$FAKE_ARGS")" \
  || ok "clone: a restart never clones over the worktree's data"
: > "$FAKE_ARGS"
"$WTO_HOME/apply.sh" --db-mode clone --reclone-db "$s4" >/dev/null 2>&1
grep -q '^rm ddev-shop-four-db' "$FAKE_ARGS" && grep -q '^pause ddev-shop-db' "$FAKE_ARGS" \
  && ok "clone: --reclone-db removes the worktree's db and clones again" || bad "--reclone-db" "rm + pause" "$(cat "$FAKE_ARGS")"
echo incomplete > "$FAKE_VOLS/shop-four-mariadb"; : > "$FAKE_ARGS"
"$WTO_HOME/apply.sh" --db-mode clone "$s4" >/dev/null 2>&1
is "clone: an interrupted clone is cloned again" "data" "$(cat "$FAKE_VOLS/shop-four-mariadb")"
rm -f "$FAKE_VOLS/shop-four-mariadb"; : > "$FAKE_ARGS"
"$WTO_HOME/apply.sh" --db-mode default "$s4" >/dev/null 2>&1; rm -f "$FAKE_VOLS/shop-four-mariadb"; : > "$FAKE_ARGS"
out="$(FAKE_PAUSE_FAILS=1 "$WTO_HOME/apply.sh" --db-mode clone "$s4" 2>&1)"; rc=$?
is "clone: a failed pause stops the clone, the volume stays empty for the next run" "1 empty" "$rc $( [ -f "$FAKE_VOLS/shop-four-mariadb" ] && cat "$FAKE_VOLS/shop-four-mariadb" || echo missing)"
grep -q 'reflink' "$FAKE_ARGS" && bad "clone: nothing is copied unpaused" "no copy" "copied" || ok "clone: nothing is copied unpaused"
rm -f "$FAKE_VOLS/shop-four-mariadb"; : > "$FAKE_ARGS"
out="$(FAKE_NO_REFLINK=1 "$WTO_HOME/apply.sh" --db-mode clone "$s4" 2>&1)"; rc=$?
is "clone: no reflink -> apply fails" "1" "$rc"
is "clone: a failed run does not save the mode" "clone-not-saved" \
  "$( [ "$(wto_checkout_mode "$s4")" = clone ] && echo saved || echo clone-not-saved)"
case "$out" in *"WTO_DB_CLONE_FULL_COPY=1"*) ok "clone: the failure names the way out" ;; *) bad "no-reflink message" "WTO_DB_CLONE_FULL_COPY=1" "$out" ;; esac
grep -q '^unpause ddev-shop-db' "$FAKE_ARGS" && ok "clone: the primary is unpaused after a failed copy" || bad "unpaused after failure" "unpause" "$(cat "$FAKE_ARGS")"
printf 'WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_DB_CLONE_FULL_COPY=1\nWTO_DB_ENV_FILE=.env.local\nWTO_DB_ENV_STYLE=url\n' > "$s4/.ddev/worktree-optimizer.env"
rm -f "$FAKE_VOLS/shop-four-mariadb"
FAKE_NO_REFLINK=1 "$WTO_HOME/apply.sh" "$s4" >/dev/null 2>&1; rc=$?
is "clone: WTO_DB_CLONE_FULL_COPY=1 falls back to a full copy" "0 data" "$rc $(cat "$FAKE_VOLS/shop-four-mariadb" 2>&1)"
rm -f "$s4/.ddev/worktree-optimizer.env" "$FAKE_VOLS/shop-four-mariadb"
FAKE_RUNNING=""; FAKE_STOPPED="ddev-shop-db"; : > "$FAKE_ARGS"; : > "$FAKE_STARTED"
"$WTO_HOME/apply.sh" --db-mode clone "$s4" >/dev/null 2>&1
grep -q '^pause' "$FAKE_ARGS" && bad "clone: a stopped primary is copied without a pause" "no pause" "paused" \
  || ok "clone: a stopped primary is copied without a pause"
is "clone: and started afterwards" "data|ddev-shop-db" "$(cat "$FAKE_VOLS/shop-four-mariadb")|$(cat "$FAKE_STARTED")"
FAKE_RUNNING="ddev-shop-db"; FAKE_STOPPED=""
# A clone killed with SIGKILL leaves the primary paused; the next run unpauses it.
: > "$FAKE_ARGS"
out="$(FAKE_PAUSED="ddev-shop-db" WTO_QUIET=0 "$WTO_HOME/apply.sh" --db-mode clone "$s4" 2>&1)"
grep -qx 'unpause ddev-shop-db' "$FAKE_ARGS" && ok "clone: a primary left paused by a killed clone is unpaused" \
  || bad "stale pause recovered" "unpause ddev-shop-db" "$(cat "$FAKE_ARGS")"
case "$out" in *"left paused by an interrupted db clone"*) ok "clone: and that is logged" ;; *) bad "stale pause log" "left paused" "$out" ;; esac
"$WTO_HOME/apply.sh" --db-mode off "$s4" >/dev/null 2>&1
[ -e "$s4/.ddev/wto-worktree-domains.sql" ] && bad "clone: mode off drops the domain SQL" "gone" "present" || ok "clone: mode off drops the domain SQL"

echo "== clone with WTO_DB_CLONE_SCHEMA_ONLY: one seed per repo, never pausing the primary =="
export FAKE_TABLES="$tmp/tables"
printf 'sales_order\tBASE TABLE\nsales_order_grid\tBASE TABLE\nquote\tBASE TABLE\nquote_item\tBASE TABLE\ncustomer_entity\tBASE TABLE\ncustomer_visitor\tBASE TABLE\nreport_viewed\tBASE TABLE\nreport_view_v\tVIEW\ncore_config_data\tBASE TABLE\n' > "$FAKE_TABLES"
is "seed: wildcards match base tables, views never" "sales_order sales_order_grid quote quote_item customer_visitor report_viewed" \
  "$(set -f; wto_seed_match_tables 'report_*' customer_visitor 'quote*' 'sales_*' < "$FAKE_TABLES" | paste -sd' ' -)"
is "seed: a name without a wildcard matches only itself" "customer_visitor" \
  "$(wto_seed_match_tables customer_visitor < "$FAKE_TABLES" | paste -sd' ' -)"
is "seed: the list is normalised (sorted, unique, not globbed)" "customer_visitor quote* report_* sales_*" \
  "$(cd "$tmp" && WTO_DB_CLONE_SCHEMA_ONLY="  sales_*  quote* report_* customer_visitor quote*" wto_seed_list)"
is "seed: durations" "86400 259200 0 7200 1800" \
  "$(printf '%s ' "$(wto_duration_seconds 24h)" "$(wto_duration_seconds 3d)" "$(wto_duration_seconds 0)" "$(wto_duration_seconds 2)" "$(wto_duration_seconds 30m)" | sed 's/ $//')"
wto_duration_seconds soon >/dev/null && bad "seed: a bad duration fails" "rc 1" "rc 0" || ok "seed: a bad duration fails"
is "seed: the volume is named after the primary" "shop-wto-db-seed" "$(wto_seed_volume "$s4")"

git -C "$shop" worktree add -q --detach "$shop/wt/five" >/dev/null 2>&1
git -C "$shop" worktree add -q --detach "$shop/wt/six" >/dev/null 2>&1
s5="$shop/wt/five"; s6="$shop/wt/six"
seedenv() { # <checkout> [extra lines]
  printf 'WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_DB_ENV_FILE=.env.local\nWTO_DB_ENV_STYLE=url\nWTO_DB_CLONE_SCHEMA_ONLY="report_* customer_visitor quote* sales_*"\n%s' "${2:-}" > "$1/.ddev/worktree-optimizer.env"
  printf 'DATABASE_URL=mysql://db:db@db:3306/db\n' > "$1/.env.local"
}
seedenv "$s5"; seedenv "$s6"
seedmeta="$(wto_seed_meta_path "$shop")"
builds() { grep -c '^rund ' "$FAKE_ARGS"; }
FAKE_RUNNING="ddev-shop-db"; FAKE_STOPPED=""; FAKE_PAUSED=""; : > "$FAKE_ARGS"; : > "$FAKE_LOG"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" "$s5" 2>&1)"; rc=$?
is "seed: apply succeeds" "0" "$rc"
is "seed: the worktree's volume is filled" "data" "$(cat "$FAKE_VOLS/shop-five-mariadb" 2>&1)"
grep -q '^pause' "$FAKE_ARGS" && bad "seed: the primary is never paused" "no pause" "$(grep pause "$FAKE_ARGS")" || ok "seed: the primary is never paused"
is "seed: built once" "1" "$(builds)"
grep '^rund ' "$FAKE_ARGS" | grep -q -- '--name shop-wto-db-seed-build -v shop-wto-db-seed:/var/lib/mysql --user 501:20 -v /fake/ddev-config:/mnt/ddev_config:ro dbimage' \
  && ok "seed: loaded by a throwaway server from the primary's image, user and config" || bad "seed builder" "run -d ... dbimage" "$(grep '^rund' "$FAKE_ARGS")"
grep '^rund ' "$FAKE_ARGS" | grep -q 'ddev-shop-db-vol' && bad "seed: the primary's volume is never mounted" "not mounted" "mounted" || ok "seed: the primary's volume is never mounted"
grep -q "label com.wexo.wto.db-seed-root=$shop shop-wto-db-seed" "$FAKE_ARGS" && ok "seed: its volume is labelled with the repo" || bad "seed label" "com.wexo.wto.db-seed-root=$shop" "$(grep 'volume create' "$FAKE_ARGS")"
is "seed: the schema-only tables go into a --no-data pass, first" \
  "dump ddev-shop-db --no-data --triggers db sales_order sales_order_grid quote quote_item customer_visitor report_viewed" \
  "$(grep '^dump ' "$FAKE_ARGS" | head -n 1)"
is "seed: every other table keeps its rows; the trimmed ones are ignored there" \
  "dump ddev-shop-db --routines --triggers --events --ignore-table=db.sales_order --ignore-table=db.sales_order_grid --ignore-table=db.quote --ignore-table=db.quote_item --ignore-table=db.customer_visitor --ignore-table=db.report_viewed db" \
  "$(grep '^dump ' "$FAKE_ARGS" | sed -n 2p)"
is "seed: both passes are loaded into the seed's server" "2" "$(grep -c '^exec -i shop-wto-db-seed-build mysql -uroot -proot db$' "$FAKE_ARGS")"
grep -q 'CREATE DATABASE `db` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci' "$FAKE_LOG" && ok "seed: the database keeps the primary's charset" || bad "seed charset" "CREATE DATABASE" "$(head -c 300 "$FAKE_LOG")"
grep -q '^builder exec shop-wto-db-seed-build mysqladmin -uroot -proot shutdown' "$FAKE_ARGS" && ok "seed: its server is shut down cleanly" || bad "seed shutdown" "mysqladmin shutdown" "$(cat "$FAKE_ARGS")"
grep -q 'shop-wto-db-seed:/src:ro.*shop-five-mariadb:/dst' "$FAKE_ARGS" && grep 'shop-five-mariadb:/dst' "$FAKE_ARGS" | grep -q reflink=always \
  && ok "seed: the worktree's volume is a copy-on-write copy of the seed" || bad "seed copy" "seed -> shop-five-mariadb" "$(cat "$FAKE_ARGS")"
is "seed: the record names the list" "customer_visitor quote* report_* sales_*" "$(wto_seed_meta "$seedmeta" list)"
is "seed: the record names the trimmed tables" "sales_order sales_order_grid quote quote_item customer_visitor report_viewed" "$(wto_seed_meta "$seedmeta" tables)"
case "$out" in *"db seed: building shop-wto-db-seed from ddev-shop-db, because there is no seed yet"*) ok "seed: the build and why is logged" ;; *) bad "seed build log" "building ... no seed yet" "$out" ;; esac
case "$out" in *"6 tables get their structure only, no rows: sales_order"*) ok "seed: the trimmed tables are logged" ;; *) bad "seed trimmed log" "6 tables" "$out" ;; esac
case "$out" in *"shop-five-mariadb is a copy-on-write copy of the seed shop-wto-db-seed"*) ok "seed: the copy is logged" ;; *) bad "seed copy log" "copy of the seed" "$out" ;; esac

: > "$FAKE_ARGS"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" "$s6" 2>&1)"; rc=$?
is "seed: a second worktree reuses it (no build, no dump, no pause)" "0 0 0 0" \
  "$rc $(builds) $(grep -c '^dump ' "$FAKE_ARGS") $(grep -c '^pause' "$FAKE_ARGS")"
is "seed: and gets its own copy" "data" "$(cat "$FAKE_VOLS/shop-six-mariadb" 2>&1)"
case "$out" in *"db seed: reusing shop-wto-db-seed, built "*" ago (WTO_DB_SEED_MAX_AGE=7d"*) ok "seed: reuse and age are logged" ;; *) bad "seed reuse log" "reusing ... built" "$out" ;; esac

echo "== seed freshness: max age, a changed list, worktrees keep their data =="
sed -i.bak "s/^built=.*/built=$(( $(date +%s) - 8 * 86400 ))/" "$seedmeta"; rm -f "$seedmeta.bak"
: > "$FAKE_ARGS"
"$WTO_HOME/apply.sh" "$s6" >/dev/null 2>&1
is "seed: a worktree with data keeps it, even with a stale seed" "0 0" "$(builds) $(grep -c ':/dst' "$FAKE_ARGS")"
rm -f "$FAKE_VOLS/shop-six-mariadb"; : > "$FAKE_ARGS"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" "$s6" 2>&1)"
is "seed: older than WTO_DB_SEED_MAX_AGE (default 7d) -> rebuilt first" "1 data" "$(builds) $(cat "$FAKE_VOLS/shop-six-mariadb" 2>&1)"
case "$out" in *"because it is 8d 0h old, older than WTO_DB_SEED_MAX_AGE=7d"*) ok "seed: the age rebuild says why" ;; *) bad "seed age reason" "8d old" "$out" ;; esac
sed -i.bak "s/^built=.*/built=1/" "$seedmeta"; rm -f "$seedmeta.bak"
seedenv "$s6" 'WTO_DB_SEED_MAX_AGE=0
'
rm -f "$FAKE_VOLS/shop-six-mariadb"; : > "$FAKE_ARGS"
"$WTO_HOME/apply.sh" "$s6" >/dev/null 2>&1
is "seed: WTO_DB_SEED_MAX_AGE=0 never expires" "0 data" "$(builds) $(cat "$FAKE_VOLS/shop-six-mariadb" 2>&1)"
seedenv "$s6" 'WTO_DB_SEED_MAX_AGE=2d
'
rm -f "$FAKE_VOLS/shop-six-mariadb"; : > "$FAKE_ARGS"
"$WTO_HOME/apply.sh" "$s6" >/dev/null 2>&1
is "seed: WTO_DB_SEED_MAX_AGE=2d rebuilds an older one" "1" "$(builds)"
seedenv "$s6" 'WTO_DB_SEED_MAX_AGE=soon
'
rm -f "$FAKE_VOLS/shop-six-mariadb"; : > "$FAKE_ARGS"
out="$("$WTO_HOME/apply.sh" "$s6" 2>&1)"; rc=$?
is "seed: a bad WTO_DB_SEED_MAX_AGE is refused" "1 0" "$rc $(builds)"
case "$out" in *"WTO_DB_SEED_MAX_AGE must be like"*) ok "seed: and says so" ;; *) bad "bad max age message" "must be like" "$out" ;; esac
[ -d "$seedmeta.lock" ] && bad "seed: a refused run leaves no lock" "no lock" "lock" || ok "seed: a refused run leaves no lock"
seedenv "$s6"
printf 'WTO_DB_CLONE_SCHEMA_ONLY="report_* customer_visitor quote* sales_* customer_log"\n' >> "$s6/.ddev/worktree-optimizer.env"
rm -f "$FAKE_VOLS/shop-six-mariadb"; : > "$FAKE_ARGS"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" "$s6" 2>&1)"
is "seed: a changed list rebuilds it" "1" "$(builds)"
case "$out" in *"because WTO_DB_CLONE_SCHEMA_ONLY changed"*) ok "seed: the list rebuild says why" ;; *) bad "list change reason" "changed" "$out" ;; esac
seedenv "$s6"

echo "== seed lock =="
rm -f "$FAKE_VOLS/shop-six-mariadb"; mkdir "$seedmeta.lock"; echo $$ > "$seedmeta.lock/pid"; : > "$FAKE_ARGS"
out="$(WTO_QUIET=0 WTO_DB_SEED_LOCK_WAIT=0 "$WTO_HOME/apply.sh" "$s6" 2>&1)"; rc=$?
is "seed: a held lock is waited for, then the run fails without touching anything" "1 0 0" \
  "$rc $(builds) $(grep -c ':/dst' "$FAKE_ARGS")"
case "$out" in *"waiting up to 0s"*"still locked after 0s"*"WTO_DB_SEED_LOCK_WAIT"*) ok "seed: the wait and the way out are logged" ;; *) bad "seed lock log" "waiting ... still locked" "$out" ;; esac
[ -d "$seedmeta.lock" ] && ok "seed: another holder's lock is left alone" || bad "seed: foreign lock kept" "lock" "gone"
rm -rf "$seedmeta.lock"; mkdir "$seedmeta.lock"; echo 999999 > "$seedmeta.lock/pid"
out="$(WTO_DB_SEED_LOCK_WAIT=0 "$WTO_HOME/apply.sh" "$s6" 2>&1)"; rc=$?
is "seed: a lock whose holder died is taken over" "0 data" "$rc $(cat "$FAKE_VOLS/shop-six-mariadb" 2>&1)"
[ -d "$seedmeta.lock" ] && bad "seed: the lock is released" "gone" "held" || ok "seed: the lock is released"
rm -f "$FAKE_VOLS/shop-five-mariadb" "$FAKE_VOLS/shop-six-mariadb" "$seedmeta"; : > "$FAKE_ARGS"
"$WTO_HOME/apply.sh" "$s5" >/dev/null 2>&1 &
p1=$!
"$WTO_HOME/apply.sh" "$s6" >/dev/null 2>&1 &
p2=$!
wait "$p1"; r1=$?; wait "$p2"; r2=$?
is "seed: two worktrees at once build it once and both get a copy" "0 0 1 data data" \
  "$r1 $r2 $(builds) $(cat "$FAKE_VOLS/shop-five-mariadb" 2>&1) $(cat "$FAKE_VOLS/shop-six-mariadb" 2>&1)"

echo "== seed: no full-copy refusal, a failed build, hub-db =="
rm -f "$FAKE_VOLS/shop-six-mariadb"; : > "$FAKE_ARGS"
out="$(WTO_QUIET=0 FAKE_NO_REFLINK=1 "$WTO_HOME/apply.sh" "$s6" 2>&1)"; rc=$?
is "seed: without reflink a plain copy, no WTO_DB_CLONE_FULL_COPY needed" "0 data 0" \
  "$rc $(cat "$FAKE_VOLS/shop-six-mariadb" 2>&1) $(grep -c '^pause' "$FAKE_ARGS")"
case "$out" in *"is a full copy (this Docker disk has no copy-on-write) of the seed"*) ok "seed: the full copy is logged" ;; *) bad "seed full copy log" "a full copy" "$out" ;; esac
rm -f "$FAKE_VOLS/shop-six-mariadb" "$seedmeta"; : > "$FAKE_ARGS"
out="$(FAKE_DUMP_FAILS=1 "$WTO_HOME/apply.sh" "$s6" 2>&1)"; rc=$?
is "seed: a failed dump fails the run and records no seed" "1 absent" "$rc $([ -f "$seedmeta" ] && echo present || echo absent)"
grep -qx 'rm shop-wto-db-seed-build' "$FAKE_ARGS" && ok "seed: and removes its throwaway server" || bad "builder removed" "rm builder" "$(cat "$FAKE_ARGS")"
[ -d "$seedmeta.lock" ] && bad "seed: and releases the lock" "gone" "held" || ok "seed: and releases the lock"
rm -f "$FAKE_VOLS/shop-six-mariadb" "$seedmeta"; : > "$FAKE_ARGS"
out="$(FAKE_BUILDER_EXIT=1 "$WTO_HOME/apply.sh" "$s6" 2>&1)"; rc=$?
is "seed: a server that stops with an error fails the run and records no seed" "1 absent" "$rc $([ -f "$seedmeta" ] && echo present || echo absent)"
case "$out" in *"did not shut down cleanly (exit 1"*) ok "seed: and says how it stopped" ;; *) bad "builder exit message" "did not shut down cleanly (exit 1" "$out" ;; esac
: > "$FAKE_ARGS"
out="$(WTO_QUIET=0 "$WTO_HOME/hub-db" -C "$s5" reseed 2>&1)"; rc=$?
is "hub-db reseed: rebuilds the seed" "0 1" "$rc $(builds)"
case "$out" in *"because asked for (lazy-tree db reseed)"*) ok "hub-db reseed: says why" ;; *) bad "reseed reason" "asked for" "$out" ;; esac
grep -q ':/dst' "$FAKE_ARGS" && bad "hub-db reseed: copies into no worktree" "no copy" "$(grep ':/dst' "$FAKE_ARGS")" || ok "hub-db reseed: copies into no worktree"
: > "$FAKE_ARGS"
"$WTO_HOME/hub-db" -C "$s5" reseed >/dev/null 2>&1
is "hub-db reseed: rebuilds even a fresh seed" "1" "$(builds)"
: > "$FAKE_ARGS"
out="$("$WTO_HOME/hub-db" -C "$s5" reclone 2>&1)"; rc=$?
grep -q '^rm ddev-shop-five-db' "$FAKE_ARGS" && grep -q 'shop-wto-db-seed:/src:ro.*shop-five-mariadb:/dst' "$FAKE_ARGS" && ! grep -q '^pause' "$FAKE_ARGS" \
  && ok "hub-db reclone: a fresh copy of the seed, no pause" || bad "reclone from seed" "rm + seed copy" "$rc $(cat "$FAKE_ARGS")"
printf 'WTO_ENABLED=1\nWTO_DB_MODE=clone\n' > "$s4/.ddev/worktree-optimizer.env"
out="$("$WTO_HOME/hub-db" -C "$s4" reseed 2>&1)"; rc=$?
case "$rc $out" in 1*"reseed needs WTO_DB_CLONE_SCHEMA_ONLY"*) ok "hub-db reseed: refused without the setting" ;; *) bad "reseed without setting" "refused" "$rc $out" ;; esac
rm -f "$s4/.ddev/worktree-optimizer.env"

echo "== worktree domain clean-up =="
# Only hosts the plugin registered are ever candidates. shop-one was added by
# apply.sh above; shop-gone is seeded; shop-dk is real data that merely looks
# like a worktree host, and shop-<long> stands for a trimmed name.
wto_domain_registry_add "$shop" shop-gone.ddev.site
wto_domain_registry_add "$shop" shop-two.ddev.site
live="$(printf 'shop.localhost\nshop-one.ddev.site\nshop-gone.ddev.site\nshop-dk.ddev.site\nadmin.ddev.site\nother.dk\n' | wto_worktree_domain_hosts "$shop")"
is "registered worktree is live, a removed one is stale, look-alikes ignored" \
  "shop-one.ddev.site live|shop-gone.ddev.site stale" "$(printf '%s' "$live" | tr '\n' '|')"
git -C "$shop" worktree remove --force "$s2" >/dev/null 2>&1
is "a worktree removed from git turns stale" "shop-two.ddev.site stale" \
  "$(printf 'shop-two.ddev.site\n' | wto_worktree_domain_hosts "$shop")"
wto_domain_registry_remove "$shop" shop-two.ddev.site
is "a pruned host leaves the registry" "" \
  "$(printf 'shop-two.ddev.site\n' | wto_worktree_domain_hosts "$shop")"
case "$(wto_sql_remove_domains shop-gone.ddev.site)" in
  "DELETE d FROM sales_channel_domain d WHERE SUBSTRING(d.url, LOCATE('://', d.url) + 3, 19) = 'shop-gone.ddev.site'"*) ok "removal deletes only that host's rows" ;;
  *) bad "removal SQL" "exact host match" "$(wto_sql_remove_domains shop-gone.ddev.site)" ;;
esac

echo "== worktree hostnames: <slug>-<host>, capped at 63 characters =="
long70="$(printf 'a%.0s' $(seq 1 70))"
is "a hostname gets the slug in front, so its end still matches store routing" "one-acme-nordic" "$(wto_worktree_hostname one acme-nordic)"
is "a wildcard keeps its *. in front" "*.one-shop" "$(wto_worktree_hostname one '*.shop')"
capped="$(wto_worktree_hostname one "$long70")"
is "a long hostname is trimmed to 63 from its start: the slug and the host's end kept" "63 one- aaaa" "${#capped} ${capped:0:4} ${capped: -4}"
is "trimming never leaves a dangling dot or hyphen" "$(printf 's%.0s' $(seq 1 59))-hij" \
  "$(wto_worktree_hostname "$(printf 's%.0s' $(seq 1 59))" "abcdefg.hij")"
is "a slug of 63 or more is the whole name" "63" "$(n="$(wto_worktree_hostname "$(printf 's%.0s' $(seq 1 70))" x)"; printf %s "${#n}")"

acme="$tmp/acme"
mkdir -p "$acme/.ddev"
cat > "$acme/.ddev/config.yaml" <<YAML
name: acme
type: magento2
docroot: pub
additional_hostnames:
    - acme
    - acme-nordic
    - Acme-baltic
    - $long70
database:
    type: mysql
    version: "8.0"
YAML
addon "$acme" elasticsearch '    ports:
      - "9202:9200"
'
addon "$acme" adminer '    ports: ["9100:8080"]
'
addon "$acme" mailer '    ports:
      - 8025
'
git -C "$acme" init -q && git -C "$acme" config user.email t@t.dk && git -C "$acme" config user.name t
git -C "$acme" add -A >/dev/null && git -C "$acme" commit -qm init
printf 'WTO_ENABLED=1\nWTO_DB_MODE=clone\n' > "$acme/.ddev/worktree-optimizer.env"
git -C "$acme" worktree add -q --detach "$acme/wt/one" >/dev/null 2>&1
m1="$acme/wt/one"
cp "$acme/.ddev/worktree-optimizer.env" "$m1/.ddev/worktree-optimizer.env"
m1cfg="$m1/.ddev/config.local.yaml"
m1sql="$m1/.ddev/wto-worktree-domains.sql"

echo "== the name and hostnames are written before the database step =="
FAKE_RUNNING="ddev-acme-db"; FAKE_STOPPED=""; FAKE_PAUSED=""; : > "$FAKE_ARGS"
out="$(FAKE_NO_REFLINK=1 WTO_QUIET=0 "$WTO_HOME/apply.sh" "$m1" 2>&1)"; rc=$?
is "a failing clone fails the run" "1" "$rc"
is "but the worktree is already on its own name" "name: acme-one" "$(grep '^name:' "$m1cfg" 2>&1)"
is "and on its own hostnames" "additional_hostnames:|    - \"one-acme\"|    - \"one-acme-nordic\"|    - \"one-Acme-baltic\"|    - \"$(wto_worktree_hostname one "$long70")\"" \
  "$(sed -n '/^additional_hostnames:/,$p' "$m1cfg" | tr '\n' '|' | sed 's/|$//')"
is "additional_fqdns cleared there too" "additional_fqdns: []" "$(grep '^additional_fqdns' "$m1cfg")"
case "$out" in *"hostnames: acme.ddev.site -> acme-one.ddev.site, acme-nordic.ddev.site -> one-acme-nordic.ddev.site"*) ok "the host map is logged" ;;
  *) bad "host map log" "hostnames: acme.ddev.site -> acme-one.ddev.site, ..." "$out" ;; esac
is "the host map is recorded in the worktree's git dir" \
  "acme.ddev.site acme-one.ddev.site|acme-nordic.ddev.site one-acme-nordic.ddev.site|acme-baltic.ddev.site one-acme-baltic.ddev.site|$long70.ddev.site $(wto_worktree_hostname one "$long70").ddev.site" \
  "$(tr '\n' '|' < "$(git -C "$m1" rev-parse --absolute-git-dir)/wto-host-map" | sed 's/|$//')"
rm -f "$FAKE_VOLS/acme-one-mariadb"

echo "== magento clone: base URLs, cookie domain and the primary's search =="
export FAKE_MAGENTO_SEARCH="$tmp/magento-search"
printf 'catalog/search/engine\telasticsearch7\ncatalog/search/elasticsearch7_server_hostname\telasticsearch\ncatalog/search/elasticsearch7_server_port\t9200\ncatalog/search/elasticsearch7_index_prefix\tacme-group_local\n' > "$FAKE_MAGENTO_SEARCH"
mkdir -p "$m1/app/etc"; printf "<?php return ['db' => []];\n" > "$m1/app/etc/env.php"
FAKE_RUNNING="ddev-acme-db ddev-acme-elasticsearch"; : > "$FAKE_ARGS"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" "$m1" 2>&1)"; rc=$?
is "magento clone: apply succeeds" "0" "$rc"
is "magento clone: the worktree's volume is a clone" "data" "$(cat "$FAKE_VOLS/acme-one-mariadb" 2>&1)"
urls="$(grep "^UPDATE core_config_data SET value = CONCAT(SUBSTRING_INDEX(value, '://', 1)" "$m1sql")"
for pair in "'acme.ddev.site' THEN 'acme-one.ddev.site'" "'acme-nordic.ddev.site' THEN 'one-acme-nordic.ddev.site'" "'acme-baltic.ddev.site' THEN 'one-acme-baltic.ddev.site'"; do
  case "$urls" in *"WHEN $pair"*) ok "base URLs: $pair" ;; *) bad "base URL map" "WHEN $pair" "$urls" ;; esac
done
case "$urls" in *"path IN"*) bad "URLs: every path whose value names a primary host" "no path filter" "$urls" ;;
  *) ok "URLs: every path whose value names a primary host, base URLs and module settings alike" ;; esac
case "$urls" in *scope*) bad "base URLs: every scope (no scope filter)" "no scope" "$urls" ;; *) ok "base URLs: at every scope (default, website, store)" ;; esac
case "$urls" in *"value LIKE '%://%'"*) ok "base URLs: placeholder values ({{unsecure_base_url}}) are never touched" ;; *) bad "placeholder guard" "LIKE '%://%'" "$urls" ;; esac
case "$urls" in *"CHAR_LENGTH("*) ok "base URLs: the scheme, port and path are kept" ;; *) bad "rest of the URL kept" "CHAR_LENGTH" "$urls" ;; esac
cookie="$(grep "web/cookie/cookie_domain" "$m1sql")"
case "$cookie" in *"IF(LEFT(TRIM(value), 1) = '.', '.', '')"*"WHEN 'acme.ddev.site' THEN 'acme-one.ddev.site'"*"TRIM(value) <> ''"*) ok "cookie domain: a non-empty one naming a primary host is rewritten, its leading dot kept" ;;
  *) bad "cookie domain SQL" "rewrite with the dot kept" "$cookie" ;; esac
is "search: host, port and prefix, at every scope and as a default row" "6" "$(grep -c 'catalog/search/elasticsearch7_' "$m1sql")"
grep -q "SET value = 'ddev-acme-elasticsearch' WHERE path = 'catalog/search/elasticsearch7_server_hostname'" "$m1sql" && ok "search: host is the primary's container" \
  || bad "search host" "ddev-acme-elasticsearch" "$(grep server_hostname "$m1sql")"
grep -q "SET value = '9200' WHERE path = 'catalog/search/elasticsearch7_server_port'" "$m1sql" && ok "search: port 9200 (inside Docker, not the host's 9202)" \
  || bad "search port" "9200" "$(grep server_port "$m1sql")"
grep -q "SET value = 'acme-group_local_wt-one' WHERE path = 'catalog/search/elasticsearch7_index_prefix'" "$m1sql" && ok "search: prefix <primary prefix>_wt-<slug>" \
  || bad "search prefix" "acme-group_local_wt-one" "$(grep index_prefix "$m1sql")"
grep -q "INSERT INTO core_config_data (scope, scope_id, path, value) VALUES ('default', 0, 'catalog/search/elasticsearch7_index_prefix', 'acme-group_local_wt-one') ON DUPLICATE KEY UPDATE" "$m1sql" \
  && ok "search: a missing default row is inserted" || bad "search insert" "INSERT ... ON DUPLICATE KEY UPDATE" "$(grep INSERT "$m1sql")"
is "search: the prefix is recorded in the git common dir" "$m1	acme-group_local_wt-one	ddev-acme-elasticsearch" "$(wto_search_entry "$acme" "$m1")"
grep -q "INSERT\|UPDATE" "$FAKE_LOG" 2>/dev/null && grep -q "acme-one" "$FAKE_LOG" && bad "nothing is written into the primary's database" "no SQL" "$(grep acme-one "$FAKE_LOG")" \
  || ok "nothing is written into the primary's database"
case "$out" in *"index prefix acme-group_local_wt-one (drop this worktree's indices with: lazy-tree db search drop)"*) ok "search: apply says how to drop the indices" ;; *) bad "search log" "hub-db search drop" "$out" ;; esac
idle="$m1/.ddev/docker-compose.zz-worktree-idle.yaml"
grep -A1 '^  elasticsearch:' "$idle" 2>/dev/null | grep -q 'profiles: \[wto-disabled\]' && ok "search: the worktree's own elasticsearch is switched off" \
  || bad "own elasticsearch off" "profile" "$(cat "$idle" 2>&1)"
ports="$m1/.ddev/docker-compose.zz-worktree-ports.yaml"
is "ports: only a kept service with a fixed host port is reset" "  adminer:|    ports: !reset []" \
  "$(grep '^  ' "$ports" 2>&1 | tr '\n' '|' | sed 's/|$//')"
case "$out" in *"host ports: dropped in this worktree, the primary publishes them: adminer (9100)"*) ok "ports: and logged" ;; *) bad "ports log" "adminer (9100)" "$out" ;; esac
hk="$m1/.ddev/config.worktree-optimizer.local.yaml"
is "hook: the SQL in the db service, then composer, cache:flush and the reindex in web" \
  "- exec: mysql -uroot -proot db < /mnt/ddev_config/wto-worktree-domains.sql|service: db|- exec: test -f bin/magento || php /mnt/ddev_config/wto-magento-deploy.php|- exec: test -f bin/magento || composer install --no-interaction|- exec: test ! -f bin/magento || bin/magento cache:flush|- exec: sh /mnt/ddev_config/wto-magento-reindex.sh" \
  "$(sed -n '/post-start:/,$p' "$hk" | tail -n +2 | sed 's/^ *//' | tr '\n' '|' | sed 's/|$//')"
grep -q override_config "$hk" && bad "hook file merges (no override_config)" "absent" "present" || ok "hook: appended to the repo's own hooks (no override_config)"
rx="$m1/.ddev/wto-magento-reindex.sh"
grep -q 'bin/magento indexer:reindex catalogsearch_fulltext; then' "$rx" && ok "reindex: WTO_MAGENTO_REINDEX defaults to catalogsearch_fulltext" || bad "reindex ids" "catalogsearch_fulltext" "$(cat "$rx" 2>&1)"
is "magento files stay out of git status" "" "$(git -C "$m1" status --porcelain --untracked-files=all | grep -E 'wto-|zz-worktree|config\.(local|worktree)')"

# The reindex runs once per fresh database: a fake mysql keeps the flag row.
mk="$tmp/magento-run"; mkdir -p "$mk/bin" "$mk/path"
printf '#!/bin/sh\necho "$*" >> "%s/magento.log"\n' "$mk" > "$mk/bin/magento"; chmod +x "$mk/bin/magento"
cat > "$mk/path/mysql" <<SH
#!/bin/sh
for q; do :; done
case "\$q" in SELECT*) cat "$mk/flag" 2>/dev/null ;; INSERT*) printf '%s' "\$q" | sed -n "s/.*'wto\/worktree\/reindexed', '\([^']*\)'.*/\1/p" > "$mk/flag" ;; esac
SH
chmod +x "$mk/path/mysql"
( cd "$mk" && PATH="$mk/path:$PATH" sh "$rx" >/dev/null 2>&1; PATH="$mk/path:$PATH" sh "$rx" >/dev/null 2>&1 )
is "reindex: once per fresh database, then the flag row stops it" "indexer:reindex catalogsearch_fulltext" "$(cat "$mk/magento.log" 2>&1)"
is "reindex: the flag names the prefix" "acme-group_local_wt-one" "$(cat "$mk/flag" 2>&1)"
rm -f "$mk/flag" "$mk/magento.log"
( cd "$mk" && PATH="$mk/path:$PATH" sh "$rx" >/dev/null 2>&1 )
is "reindex: a fresh clone (no flag) reindexes again" "indexer:reindex catalogsearch_fulltext" "$(cat "$mk/magento.log" 2>&1)"
rm -f "$mk/flag" "$mk/magento.log"; printf '#!/bin/sh\nexit 1\n' > "$mk/bin/magento"
( cd "$mk" && PATH="$mk/path:$PATH" sh "$rx" >/dev/null 2>&1 ); rc=$?
is "reindex: a failed reindex never fails the start, and sets no flag" "0 noflag" "$rc $([ -s "$mk/flag" ] && echo flag || echo noflag)"

: > "$FAKE_ARGS"
"$WTO_HOME/apply.sh" "$m1" >/dev/null 2>&1
grep -q '^pause' "$FAKE_ARGS" && bad "magento clone: a restart never clones over the data" "no pause" "paused" || ok "magento clone: a restart never clones over the data"
cp "$m1sql" "$tmp/m1.sql.1"; "$WTO_HOME/apply.sh" "$m1" >/dev/null 2>&1
is "magento clone: a re-run writes the same SQL (idempotent)" "$(cat "$tmp/m1.sql.1")" "$(cat "$m1sql")"
case "$(cat "$m1sql")" in *"WHEN 'acme-one.ddev.site'"*) bad "the worktree's own hosts are never a source" "absent" "present" ;; *) ok "the worktree's own hosts are never a source, so a second pass changes nothing" ;; esac

printf 'WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_MAGENTO_REINDEX="catalogsearch_fulltext acme_search_order"\n' > "$m1/.ddev/worktree-optimizer.env"
"$WTO_HOME/apply.sh" "$m1" >/dev/null 2>&1
grep -q 'bin/magento indexer:reindex catalogsearch_fulltext acme_search_order; then' "$rx" && ok "reindex: WTO_MAGENTO_REINDEX adds custom search indexers" || bad "custom reindex ids" "acme_search_order" "$(grep indexer "$rx")"
printf 'WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_MAGENTO_REINDEX="x; rm -rf /"\n' > "$m1/.ddev/worktree-optimizer.env"
out="$("$WTO_HOME/apply.sh" "$m1" 2>&1)"; rc=$?
is "reindex: anything but indexer ids is refused" "1" "$rc"

for engine in opensearch elasticsearch8; do
  case "$engine" in opensearch) sc=ddev-acme-opensearch ;; *) sc=ddev-acme-elasticsearch ;; esac
  printf 'catalog/search/engine\t%s\ncatalog/search/%s_index_prefix\tacme\n' "$engine" "$engine" > "$FAKE_MAGENTO_SEARCH"
  printf 'WTO_ENABLED=1\nWTO_DB_MODE=clone\n' > "$m1/.ddev/worktree-optimizer.env"
  FAKE_RUNNING="ddev-acme-db $sc" "$WTO_HOME/apply.sh" "$m1" >/dev/null 2>&1
  is "$engine: host, port and prefix under its own paths" "$sc|9200|acme_wt-one" \
    "$(for k in server_hostname server_port index_prefix; do sed -n "s/^UPDATE core_config_data SET value = '\([^']*\)' WHERE path = 'catalog\/search\/${engine}_${k}';/\1/p" "$m1sql"; done | tr '\n' '|' | sed 's/|$//')"
done
printf 'catalog/search/engine\topensearch\n' > "$FAKE_MAGENTO_SEARCH"
FAKE_RUNNING="ddev-acme-db ddev-acme-opensearch" "$WTO_HOME/apply.sh" "$m1" >/dev/null 2>&1
grep -q "SET value = 'magento2_wt-one' WHERE path = 'catalog/search/opensearch_index_prefix'" "$m1sql" && ok "no prefix in the primary's database: Magento's default magento2" \
  || bad "default prefix" "magento2_wt-one" "$(grep index_prefix "$m1sql")"
printf 'catalog/search/engine\tmysql\n' > "$FAKE_MAGENTO_SEARCH"
out="$(WTO_QUIET=0 "$WTO_HOME/apply.sh" "$m1" 2>&1)"
grep -q 'catalog/search' "$m1sql" && bad "another engine: search settings untouched" "none" "$(grep catalog/search "$m1sql")" || ok "another engine: search settings untouched"
grep -q 'acme.ddev.site' "$m1sql" && ok "another engine: base URLs still rewritten" || bad "base URLs without search" "rewritten" "$(cat "$m1sql")"

echo "== magento: WTO_SEARCH=off keeps the worktree's own search =="
printf 'catalog/search/engine\telasticsearch7\n' > "$FAKE_MAGENTO_SEARCH"
printf 'WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_SEARCH=off\n' > "$m1/.ddev/worktree-optimizer.env"
out="$(FAKE_RUNNING="ddev-acme-db ddev-acme-elasticsearch" WTO_QUIET=0 "$WTO_HOME/apply.sh" "$m1" 2>&1)"; rc=$?
is "WTO_SEARCH=off: apply succeeds" "0" "$rc"
grep -q 'elasticsearch' "$idle" 2>/dev/null && bad "WTO_SEARCH=off: elasticsearch stays on" "not in the idle file" "$(cat "$idle")" || ok "WTO_SEARCH=off: elasticsearch stays on"
grep -q 'catalog/search' "$m1sql" && bad "WTO_SEARCH=off: search settings untouched" "none" "$(grep catalog/search "$m1sql")" || ok "WTO_SEARCH=off: the database's search settings are untouched"
[ -e "$rx" ] && bad "WTO_SEARCH=off: no reindex script" "absent" "present" || ok "WTO_SEARCH=off: no reindex script, no reindex hook"
grep -q reindex "$hk" && bad "WTO_SEARCH=off: no reindex hook" "absent" "$(cat "$hk")" || ok "WTO_SEARCH=off: the hook has no reindex"
is "WTO_SEARCH=off: its elasticsearch gives up the host port instead" "adminer elasticsearch" \
  "$(sed -n 's/^  \([a-z]*\):$/\1/p' "$ports" | sort | paste -sd' ' -)"
[ -f "$acme/.ddev/docker-compose.zz-worktree-idle.yaml" ] && bad "WTO_SEARCH=off never switches the primary's search off" "absent" "present" \
  || ok "WTO_SEARCH=off never switches the primary's search off (magento always needs it)"
printf 'WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_RESET_PORTS=0\nWTO_SEARCH=off\n' > "$m1/.ddev/worktree-optimizer.env"
"$WTO_HOME/apply.sh" "$m1" >/dev/null 2>&1
[ -e "$ports" ] && bad "WTO_RESET_PORTS=0 keeps every port" "no file" "$(cat "$ports")" || ok "WTO_RESET_PORTS=0 keeps every port"

# The last shared run above recorded opensearch with Magento's default prefix.
out="$(FAKE_RUNNING="ddev-acme-opensearch" WTO_QUIET=0 "$WTO_HOME/hub-db" -C "$m1" search drop 2>&1)"; rc=$?
case "$rc $out" in "0 "*"deleted 0 indices named magento2_wt-one_* from ddev-acme-opensearch"*) ok "hub-db search drop: this worktree's prefix in the primary's search" ;; *) bad "hub-db search drop" "deleted 0 ... magento2_wt-one_*" "$rc $out" ;; esac
out="$("$WTO_HOME/hub-db" -C "$m1" search list 2>&1)"; rc=$?
case "$rc $out" in 1*"is not running"*) ok "hub-db search: refused while the primary's search is down" ;; *) bad "hub-db search down" "not running" "$rc $out" ;; esac
printf 'WTO_ENABLED=1\nWTO_DB_MODE=clone\n' > "$s4/.ddev/worktree-optimizer.env"
out="$("$WTO_HOME/hub-db" -C "$s4" search 2>&1)"; rc=$?
case "$rc $out" in 1*"has no index prefix of its own"*) ok "hub-db search: refused in a worktree without a prefix" ;; *) bad "hub-db search without prefix" "refused" "$rc $out" ;; esac
rm -f "$s4/.ddev/worktree-optimizer.env"

echo "== magento: the seed path, primary-ddev, the primary checkout =="
git -C "$acme" worktree add -q --detach "$acme/wt/two" >/dev/null 2>&1
m2="$acme/wt/two"
printf 'catalog/search/engine\telasticsearch7\ncatalog/search/elasticsearch7_index_prefix\tacme\n' > "$FAKE_MAGENTO_SEARCH"
printf 'WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_DB_CLONE_SCHEMA_ONLY="sales_* quote* !sales_sequence_*"\n' > "$m2/.ddev/worktree-optimizer.env"
FAKE_RUNNING="ddev-acme-db ddev-acme-elasticsearch"; : > "$FAKE_ARGS"
"$WTO_HOME/apply.sh" "$m2" >/dev/null 2>&1; rc=$?
is "seed copy: apply succeeds without pausing" "0 0" "$rc $(grep -c '^pause' "$FAKE_ARGS")"
grep -q "THEN 'acme-two.ddev.site'" "$m2/.ddev/wto-worktree-domains.sql" && grep -q "'acme_wt-two'" "$m2/.ddev/wto-worktree-domains.sql" \
  && ok "seed copy: gets the same base URL and search SQL" || bad "seed copy SQL" "acme-two, acme_wt-two" "$(cat "$m2/.ddev/wto-worktree-domains.sql" 2>&1)"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$m2" >/dev/null 2>&1
[ -e "$m2/.ddev/wto-worktree-domains.sql" ] && bad "primary-ddev: no SQL (the rows are the primary's)" "absent" "present" || ok "primary-ddev: no base URL SQL, the database is the primary's"
is "primary-ddev: composer and cache:flush only" "- exec: test -f bin/magento || php /mnt/ddev_config/wto-magento-deploy.php|- exec: test -f bin/magento || composer install --no-interaction|- exec: test ! -f bin/magento || bin/magento cache:flush" \
  "$(sed -n '/post-start:/,$p' "$m2/.ddev/config.worktree-optimizer.local.yaml" | tail -n +2 | sed 's/^ *//' | tr '\n' '|' | sed 's/|$//')"
grep -q '^    - "two-acme-nordic"$' "$m2/.ddev/config.local.yaml" && ok "primary-ddev: still its own hostnames" || bad "primary-ddev hostnames" "two-acme-nordic" "$(cat "$m2/.ddev/config.local.yaml")"
"$WTO_HOME/apply.sh" --db-mode off "$m2" >/dev/null 2>&1
"$WTO_HOME/apply.sh" "$acme" >/dev/null 2>&1
grep -q additional_hostnames "$acme/.ddev/config.local.yaml" && bad "the primary keeps the repo's own hostnames" "no override" "$(cat "$acme/.ddev/config.local.yaml")" \
  || ok "the primary keeps the repo's own hostnames"
for f in docker-compose.zz-worktree-ports.yaml config.worktree-optimizer.local.yaml wto-worktree-domains.sql; do
  [ -e "$acme/.ddev/$f" ] && bad "the primary gets no $f" "absent" "present" || ok "the primary gets no $f"
done

echo "== every project type: worktree hostnames, Shopware domains per hostname =="
is "laravel worktree without hostnames: an empty list" "additional_hostnames: []" "$(grep '^additional_hostnames' "$wa/.ddev/config.local.yaml")"
FAKE_RUNNING="ddev-shop-db"; : > "$FAKE_LOG"
"$WTO_HOME/apply.sh" --db-mode primary-ddev "$s1" >/dev/null 2>&1
is "shopware worktree: its own copy of each hostname, wildcards too" "additional_hostnames:|    - \"one-admin\"|    - \"*.one-wild\"" \
  "$(sed -n '/^additional_hostnames:/,/^[a-z]/p' "$s1/.ddev/config.local.yaml" | grep -E '^additional|^    -' | tr '\n' '|' | sed 's/|$//')"
grep '^INSERT' "$FAKE_LOG" | grep "'://', 'one-admin.ddev.site'" | grep -q "= 'admin.ddev.site'" \
  && ok "shopware: admin.ddev.site rows are copied to one-admin.ddev.site" || bad "shopware per-host domains" "admin -> one-admin" "$(grep admin "$FAKE_LOG" | head -c 400)"
grep '^INSERT' "$FAKE_LOG" | grep "'://', 'shop-one.ddev.site'" | grep -q "= 'shop.localhost'" \
  && ok "shopware: an additional_fqdn's rows go to the worktree's main host" || bad "fqdn domains" "shop.localhost -> shop-one" "$(grep localhost "$FAKE_LOG" | head -c 400)"
grep -qxF one-admin.ddev.site "$(wto_domain_registry "$shop")" && ok "shopware: every worktree host is registered for pruning" \
  || bad "registry" "one-admin.ddev.site" "$(cat "$(wto_domain_registry "$shop")")"
is "shopware: a registered worktree hostname counts as live" "one-admin.ddev.site live" \
  "$(printf 'one-admin.ddev.site\n' | wto_worktree_domain_hosts "$shop")"

echo "== WTO_DB_CLONE_SCHEMA_ONLY: ! removes what it matches =="
printf 'sales_order\tBASE TABLE\nsales_order_status\tBASE TABLE\nsales_order_status_label\tBASE TABLE\nsales_sequence_meta\tBASE TABLE\nsales_sequence_profile\tBASE TABLE\nsequence_order_1\tBASE TABLE\nquote\tBASE TABLE\nreport_event\tBASE TABLE\nreport_event_types\tBASE TABLE\ncustomer_log\tBASE TABLE\ncore_config_data\tBASE TABLE\n' > "$tmp/mtables"
is "exclusions: order statuses, sequences and report event types keep their rows" "sales_order quote report_event customer_log" \
  "$(set -f; wto_seed_match_tables 'sales_*' 'quote*' 'report_*' customer_visitor customer_log '!sales_order_status*' '!sales_sequence_*' '!report_event_types' < "$tmp/mtables" | paste -sd' ' -)"
is "exclusions: the order of the patterns does not matter" "sales_order" \
  "$(set -f; wto_seed_match_tables '!sales_order_status*' '!sales_sequence_*' 'sales_*' < "$tmp/mtables" | paste -sd' ' -)"
is "exclusions: only ! patterns trim nothing" "" "$(set -f; wto_seed_match_tables '!sales_*' < "$tmp/mtables" | paste -sd' ' -)"
FAKE_TABLES="$tmp/mtables"
rm -f "$FAKE_VOLS/acme-two-mariadb" "$(wto_seed_meta_path "$acme")"
printf 'WTO_ENABLED=1\nWTO_DB_MODE=clone\nWTO_DB_CLONE_SCHEMA_ONLY="sales_* quote* report_* customer_visitor customer_log !sales_order_status* !sales_sequence_* !report_event_types"\n' > "$m2/.ddev/worktree-optimizer.env"
"$WTO_HOME/apply.sh" --db-mode default "$m2" >/dev/null 2>&1; : > "$FAKE_ARGS"
FAKE_RUNNING="ddev-acme-db ddev-acme-elasticsearch" "$WTO_HOME/apply.sh" "$m2" >/dev/null 2>&1
is "exclusions: the seed's --no-data pass leaves them out" "dump ddev-acme-db --no-data --triggers db sales_order quote report_event customer_log" \
  "$(grep '^dump ' "$FAKE_ARGS" | head -n 1)"
FAKE_TABLES="$tmp/tables"
FAKE_RUNNING=""

echo "== WTO_MOUNT_DEPS: mount the checkout's own vendor/node_modules, no store =="
mfy="$wa/.ddev/mutagen/mutagen.yml"
ignored() { grep -qE "^[[:space:]]*-[[:space:]]*[\"']?/$1[\"']?[[:space:]]*\$" "$mfy"; }
rm -rf "$wa/vendor" "$wa/node_modules" "$wa/assets" "$wa/yarn.lock"
mkdir -p "$wa/vendor/pkg1" "$wa/node_modules/m1"
echo own > "$wa/vendor/marker-a"
cat > "$wa/.ddev/worktree-optimizer.env" <<'EOT'
WTO_ENABLED=1
WTO_SHARE_DEPS=0
WTO_MOUNT_DEPS=1
WTO_DB_MODE=off
EOT
rm -rf "$WTO_STORE_ROOT"
# Forget a db mode an earlier section saved for this checkout, so the file's off applies.
"$WTO_HOME/apply.sh" --db-mode default "$wa" >/dev/null 2>&1
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
shared "$wa" vendor && shared "$wa" node_modules && ok "MOUNT_DEPS mounts the checkout's own vendor and node_modules" \
  || bad "MOUNT_DEPS mounts" "both mounted" "$(cat "$wa/.ddev/docker-compose.deps.yaml" 2>&1)"
ignored vendor && ignored node_modules && ok "Mutagen ignores both in this checkout" || bad "Mutagen ignore added" "both ignored" "$(cat "$mfy")"
[ -d "$wa/vendor" ] && [ ! -L "$wa/vendor" ] && [ -f "$wa/vendor/marker-a" ] && ok "vendor stays a real directory with its content" \
  || bad "vendor real dir" "real dir with marker" "$(ls -ld "$wa/vendor")"
[ ! -e "$WTO_STORE_ROOT" ] && ok "no dependency store is written" || bad "no store" "absent" "present"
[ ! -e "$wb/vendor/marker-a" ] && ok "another worktree's vendor does not see the marker" || bad "isolation" "absent" "present"
! ignored vendor_x && ! grep -q "$wa/vendor" "$wb/.ddev/docker-compose.deps.yaml" 2>/dev/null && ok "the other worktree mounts nothing of this one" \
  || bad "other worktree untouched" "no mount" "mounted"

"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
is "second run keeps one ignore line per dir" "1" "$(grep -cE '"/vendor"' "$mfy")"

# A missing dir is created as the user, not left for docker to make as root.
rm -rf "$wa/node_modules"
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
[ -d "$wa/node_modules" ] && ok "a missing dir is created on the host" || bad "missing dir created" "dir" "absent"

# A symlinked dir is never mounted.
rm -rf "$wa/node_modules"; mkdir -p "$tmp/elsewhere"; ln -s "$tmp/elsewhere" "$wa/node_modules"
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
shared "$wa" node_modules && bad "symlinked dir skipped" "not mounted" "mounted" || ok "a symlinked dir is not mounted"
rm -f "$wa/node_modules"; mkdir -p "$wa/node_modules/m1"

# A custom list.
printf 'WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_MOUNT_DEPS=1\nWTO_MOUNT_DEPS_DIRS="vendor"\nWTO_DB_MODE=off\n' > "$wa/.ddev/worktree-optimizer.env"
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
shared "$wa" vendor && ! shared "$wa" node_modules && ok "WTO_MOUNT_DEPS_DIRS limits what is mounted" || bad "custom list" "vendor only" "$(cat "$wa/.ddev/docker-compose.deps.yaml")"
! ignored node_modules && ok "a dir dropped from the list is synced by Mutagen again" || bad "dropped dir un-ignored" "not ignored" "ignored"

echo "== WTO_MOUNT_DEPS: turning it off, and switching modes =="
printf 'WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_MOUNT_DEPS=0\nWTO_DB_MODE=off\n' > "$wa/.ddev/worktree-optimizer.env"
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
[ ! -f "$wa/.ddev/docker-compose.deps.yaml" ] && ok "off removes the mount" || bad "off removes mount" "absent" "present"
! ignored vendor && ! ignored node_modules && ok "off removes the Mutagen ignore" || bad "off removes ignore" "none" "$(cat "$mfy")"
[ -f "$wa/vendor/marker-a" ] && ok "off leaves the host content in place" || bad "content kept" "marker" "missing"

printf 'WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_MOUNT_DEPS=1\nWTO_DB_MODE=off\n' > "$wa/.ddev/worktree-optimizer.env"
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
shared "$wa" vendor && ignored vendor && ok "switching back on mounts again" || bad "switch on" "mounted" "not mounted"

# The store mode wins when both are set.
printf 'WTO_ENABLED=1\nWTO_SHARE_DEPS=1\nWTO_DEPS="vendor:composer.lock"\nWTO_MOUNT_DEPS=1\nWTO_DB_MODE=off\n' > "$wa/.ddev/worktree-optimizer.env"
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
is "SHARE_DEPS=1 wins: one mount line for vendor, none for node_modules" "1 0" \
  "$(grep -c 'vendor:/var/www/html/vendor' "$wa/.ddev/docker-compose.deps.yaml") $(grep -c 'node_modules:/var/www/html' "$wa/.ddev/docker-compose.deps.yaml")"

printf 'WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=off\n' > "$wa/.ddev/worktree-optimizer.env"
"$WTO_HOME/apply.sh" "$wa" >/dev/null 2>&1
[ ! -f "$wa/.ddev/docker-compose.deps.yaml" ] && ! ignored vendor && ok "store mode off and mount off leaves Mutagen in charge" || bad "all off" "no mount" "mounted"

echo "== git exclude block =="
ex="$repo/.git/info/exclude"
mkdir -p "$repo/.git/info"; printf '# user line\n*.keep\n' > "$ex"
wto_ensure_git_exclude "$wa"; wto_ensure_git_exclude "$repo"
is "block written once" "1" "$(grep -cxF "$WTO_EXCLUDE_BEGIN" "$ex")"
is "user lines survive" "1" "$(grep -cxF '*.keep' "$ex")"
sum1="$(cksum < "$ex")"; wto_ensure_git_exclude "$wb"
is "second run is a no-op" "$sum1" "$(cksum < "$ex")"
sed -i.bak "/^\/.ddev\/config.local.yaml\$/d" "$ex"; rm -f "$ex.bak"
wto_ensure_git_exclude "$wa"
is "stale block is rewritten, still one block" "1 1" "$(grep -cxF "$WTO_EXCLUDE_BEGIN" "$ex") $(grep -cxF /.ddev/config.local.yaml "$ex")"
mkdir -p "$wa/.ddev/.webimageBuild"
touch "$wa/.ddev/docker-compose.deps.yaml" "$wa/.ddev/config.local.yaml" "$wa/.ddev/.webimageBuild/Dockerfile"
is "generated files are hidden in a worktree" "" "$(git -C "$wa" status --porcelain --untracked-files=all | grep -E 'deps\.yaml|config\.local|webimageBuild')"
touch "$wa/.ddev/docker-compose.redis.yaml" "$wa/.ddev/config.new.yaml"
is "other .ddev files stay visible" "?? .ddev/config.new.yaml|?? .ddev/docker-compose.redis.yaml|" \
  "$(git -C "$wa" status --porcelain --untracked-files=all | grep -E 'config\.new|compose\.redis' | tr '\n' '|')"
rm -f "$wa/.ddev/docker-compose.redis.yaml" "$wa/.ddev/config.new.yaml"
printf 'x: 1\n' >> "$wa/.ddev/config.yaml"
is "tracked .ddev files still show when changed" " M .ddev/config.yaml" "$(git -C "$wa" status --porcelain | head -1)"
git -C "$wa" checkout -q -- .ddev/config.yaml

echo "== measure.sh =="
mrepo="$tmp/measured"
mkdir -p "$mrepo/.ddev" "$mrepo/vendor/pkg"
printf 'name: measured\ntype: laravel\n' > "$mrepo/.ddev/config.yaml"
printf 'WTO_ENABLED=1\nWTO_SHARE_DEPS=1\nWTO_DB_MODE=off\nWTO_DEPS="vendor:composer.lock"\nWTO_STORE_ROOT="%s"\n' "$tmp/mstore" > "$mrepo/.ddev/worktree-optimizer.env"
printf '{}\n' > "$mrepo/composer.lock"; head -c 20480 /dev/zero > "$mrepo/vendor/pkg/blob"
git -C "$mrepo" init -q; git -C "$mrepo" config user.email t@t.dk; git -C "$mrepo" config user.name t
git -C "$mrepo" add -A >/dev/null; git -C "$mrepo" commit -qm init
mkdir -p "$tmp/mstore"
case "$("$WTO_HOME/measure.sh" used "$tmp")" in ''|*[!0-9]*) bad "used prints KiB" "digits" "$("$WTO_HOME/measure.sh" used "$tmp")" ;; *) ok "used prints KiB" ;; esac
case "$("$WTO_HOME/measure.sh" reflink "$tmp")" in yes|no) ok "reflink answers yes or no" ;; *) bad "reflink answers yes or no" "yes|no" "$("$WTO_HOME/measure.sh" reflink "$tmp")" ;; esac
mout="$("$WTO_HOME/measure.sh" report "$mrepo" 2>&1)"
is "report lists the checkout's vendor" "1" "$(printf '%s\n' "$mout" | grep -c "$mrepo/vendor")"
is "report labels sizes apparent" "1" "$(printf '%s\n' "$mout" | grep -c 'APPARENT\|apparent' | awk '{print ($1 > 0)}')"
is "report names the project" "1" "$(printf '%s\n' "$mout" | grep -c '^project  *measured$')"

mkdir -p "$tmp/fakebin"
cat > "$tmp/fakebin/docker" <<'EOF'
#!/bin/sh
[ "$1 $2 $3" = "system df -v" ] || exit 1
printf 'Local Volumes space usage:\n\nVOLUME NAME   LINKS   SIZE\n'
printf 'measured-mariadb   1   192.2MB\nmeasured_project_mutagen   1   6.1MB\n'
printf 'ddev-measured_redis   1   5MB\nddev-measured-snapshots   0   1.5GB\nmeasured_rabbitmq   1   2MB\n'
printf 'measured2-mariadb   1   9MB\nunrelated   0   1MB\n\n'
printf 'Build cache usage: 0B\n'
EOF
chmod +x "$tmp/fakebin/docker"
vout="$(PATH="$tmp/fakebin:$PATH" "$WTO_HOME/measure.sh" report "$mrepo" 2>&1)"
vsec="$(printf '%s\n' "$vout" | sed -n '/^Docker volumes per project/,$p')"
is "volumes: every shape of the project is listed" "5" "$(printf '%s\n' "$vsec" | grep -cE 'measured-mariadb|measured_project_mutagen|ddev-measured_redis|ddev-measured-snapshots|measured_rabbitmq')"
is "volumes: another project's volume is not claimed" "0" "$(printf '%s\n' "$vsec" | grep -cE 'measured2-mariadb|unrelated')"
is "volumes: size comes from docker" "1" "$(printf '%s\n' "$vsec" | grep -c '192.2MB  *measured-mariadb')"
ro="$tmp/readonly"; mkdir -p "$ro"; chmod 555 "$ro"
if [ -w "$ro" ]; then ok "reflink unknown: skipped, directory stays writable (root)"; else
  is "reflink says unknown for an unwritable directory" "unknown" "$("$WTO_HOME/measure.sh" reflink "$ro" 2>/dev/null)"
fi
chmod 755 "$ro"

echo "== magento: the deploy script puts magento2-base's files in place =="
if command -v php >/dev/null 2>&1; then
  dep="$(mktemp -d)"; mkdir -p "$dep/.ddev" "$dep/vendor/magento/magento2-base/bin" "$dep/vendor/magento/magento2-base/pub" "$dep/vendor/magento/magento2-base/dev/tools" "$dep/pub"
  ( . "$WTO_HOME/lib.sh"; wto_write_magento_deploy "$dep" )
  b="$dep/vendor/magento/magento2-base"
  printf '#!/usr/bin/env php\n' > "$b/bin/magento"; chmod 644 "$b/bin/magento"
  echo "base index" > "$b/pub/index.php"; echo "tool" > "$b/dev/tools/a.php"; echo "base htaccess" > "$b/.htaccess"
  echo "repo htaccess" > "$dep/.htaccess"
  cat > "$b/composer.json" <<'JSON'
{"extra": {"map": [["bin/magento", "bin/magento"], ["pub/index.php", "pub/index.php"], [".htaccess", ".htaccess"], ["dev/tools", "dev/tools"], ["missing.txt", "missing.txt"]],
 "chmod": [{"mask": "0755", "path": "bin/magento"}]}}
JSON
  out="$(cd "$dep" && php .ddev/wto-magento-deploy.php 2>&1)"
  is "deploy: copies the missing files, also inside mapped folders" "yes yes yes" \
    "$([ -f "$dep/bin/magento" ] && echo yes) $(grep -q 'base index' "$dep/pub/index.php" && echo yes) $([ -f "$dep/dev/tools/a.php" ] && echo yes)"
  is "deploy: never overwrites a file that exists" "repo htaccess" "$(cat "$dep/.htaccess")"
  is "deploy: applies the package's chmod list" "755" "$(stat -c %a "$dep/bin/magento" 2>/dev/null || stat -f %Lp "$dep/bin/magento")"
  case "$out" in *"deployed 3 Magento base file(s)"*) ok "deploy: says how many it copied" ;; *) bad "deploy count" "deployed 3" "$out" ;; esac
  out="$(cd "$dep" && php .ddev/wto-magento-deploy.php 2>&1)"
  case "$out" in *"deployed 0 Magento base file(s)"*) ok "deploy: a second run copies nothing" ;; *) bad "deploy rerun" "deployed 0" "$out" ;; esac
  rm -rf "$dep/vendor"; out="$(cd "$dep" && php .ddev/wto-magento-deploy.php 2>&1)"; rc=$?
  is "deploy: without magento2-base it says so and does not fail the start" "0" "$rc"
  rm -rf "$dep"
else
  ok "deploy: php not installed on this host, skipped"
fi

printf '\n%d passed, %d failed\n' "$pass" "$fail"
[ "$fail" -eq 0 ]
