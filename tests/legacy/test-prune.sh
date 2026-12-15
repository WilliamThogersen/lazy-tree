#!/usr/bin/env bash
# test-prune.sh — self-test for prune.sh, the shared-store garbage collector.
#
# Builds a throwaway store with entries that are referenced in every way a
# checkout can reference one (host symlink from a registered project, from an
# unregistered linked worktree of it, and a compose mount alone), next to
# orphans and interrupted-run leftovers, then checks which ones survive.
# Needs no Docker.
set -uo pipefail
# prune.sh's sizes come from awk's printf, which follows the locale: under a
# Danish one 3.0G prints as 3,0G. The assertions expect the C locale.
export LC_ALL=C

WTO_HOME="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
. "$WTO_HOME/lib.sh"

pass=0; fail=0
ok()   { pass=$((pass+1)); printf '  ok   %s\n' "$1"; }
bad()  { fail=$((fail+1)); printf '  FAIL %s\n     expected: %s\n     actual:   %s\n' "$1" "$2" "$3"; }
kept() { [ -e "$2" ] && ok "$1" || bad "$1" "present" "deleted: $2"; }
is()   { [ "$2" = "$3" ] && ok "$1" || bad "$1" "$2" "$3"; }
gone() { [ -e "$2" ] && bad "$1" "deleted" "still present: $2" || ok "$1"; }

tmp="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$tmp"' EXIT
export WTO_STORE_ROOT="$tmp/store"
export WTO_DDEV_PROJECT_LIST="$tmp/project_list.yaml"
export WTO_QUIET=1
# The developer's global git hooks (core.hooksPath) must not run on the test repos' commits.
export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.hooksPath GIT_CONFIG_VALUE_0=/dev/null
# A fake docker for the whole suite: prune.sh removes Docker objects, so it must
# never reach the real daemon from a test. Objects are lines in $FAKE_OBJS
# ("container|volume|image <name>"); ps, volume ls and images list them, rm,
# volume rm and rmi delete them and log the call in $FAKE_RM.
mkdir -p "$tmp/bin"
cat > "$tmp/bin/docker" <<'SH'
#!/usr/bin/env bash
list() { sed -n "s/^$1 //p" "$FAKE_OBJS" 2>/dev/null; }
drop() { echo "$1 $2" >> "$FAKE_RM"; grep -vxF "$1 $2" "$FAKE_OBJS" > "$FAKE_OBJS.n"; mv "$FAKE_OBJS.n" "$FAKE_OBJS"; }
case "$1" in
  ps) case "$*" in *label=*|*volume=*) ;; *.Image*) for i in ${FAKE_IMG_USED:-}; do echo "$i"; done ;; *) list container ;; esac ;;
  volume)
    case "$2" in
      ls) case "$*" in
            # FAKE_SEEDS: "<volume> <repo root>", the db seed label (lib-clonedb.sh)
            *db-seed-root*) for v in $(list volume); do grep -q "^$v " "$FAKE_SEEDS" 2>/dev/null && echo "$v"; done ;;
            *dangling=true*) for v in $(list volume); do case " ${FAKE_INUSE:-} " in *" $v "*) ;; *) echo "$v" ;; esac; done ;;
            *) list volume ;; esac ;;
      rm) drop volume "${@: -1}" ;;
      inspect)
        # FAKE_LABELS: "<volume> <site-name|-> <compose project|-> <anon|->"
        read -r _ site comp anon < <(grep "^${@: -1} " "$FAKE_LABELS" 2>/dev/null || echo "x - - -")
        case "$*" in
          *db-seed-root*) grep "^${@: -1} " "$FAKE_SEEDS" 2>/dev/null | cut -d' ' -f2- ;;
          *json*) [ "$anon" = "anon" ] && echo '{"com.docker.volume.anonymous":""}' || echo '{}' ;;
          *site-name*) printf '%s\t%s\n' "${site/#-/}" "${comp/#-/}" ;;
          *) exit 1 ;;
        esac ;;
      *) exit 1 ;;
    esac ;;
  system) printf 'Images space usage:\n\nREPOSITORY   TAG   SIZE\nx   y   1GB\n\nLocal Volumes space usage:\n\nVOLUME NAME   LINKS   SIZE\n'; sed 's/ /   0   /' "$FAKE_SIZES" 2>/dev/null; printf '\nBuild cache usage: 0B\n' ;;
  images) case "$*" in *Size*) list image | sed 's/$/\t100MB/' ;; *) list image ;; esac ;;
  rm) drop container "${@: -1}" ;;
  rmi) drop image "$2" ;;
  container)
    for c in ${FAKE_RUNNING:-}; do [ "$c" = "${@: -1}" ] && { echo true; exit 0; }; done
    exit 1 ;;
  # A search container's index list (FAKE_INDICES, every name, like a pattern
  # that matched too much) and deletes, logged like any other removal.
  exec) case "$*" in *_cat/indices*) cat "$FAKE_INDICES" 2>/dev/null ;; *) echo "exec $*" >> "$FAKE_RM" ;; esac ;;
  *) exit 1 ;;
esac
SH
chmod +x "$tmp/bin/docker"
export FAKE_SEEDS="$tmp/docker-seeds"
export PATH="$tmp/bin:$PATH" FAKE_OBJS="$tmp/docker-objs" FAKE_RM="$tmp/docker-rm" FAKE_LABELS="$tmp/docker-labels" FAKE_SIZES="$tmp/docker-sizes"
: > "$FAKE_OBJS"
prune() { "$WTO_HOME/prune.sh" "$@"; }
old() { touch -t 202001010000 "$1"; }
# legacy_link <checkout> <entry> — put <checkout>/vendor on the 1.2 layout (a
# symlink into the entry) that prune's reference scan still has to protect.
legacy_link() { rm -rf "$1/vendor"; ln -s "$2/vendor" "$1/vendor"; }

# ---- fixture ----------------------------------------------------------------
repo="$tmp/shop"
mkdir -p "$repo/.ddev"
printf 'name: shop\ntype: laravel\n' > "$repo/.ddev/config.yaml"
cat > "$repo/.ddev/worktree-optimizer.env" <<'EOF'
WTO_ENABLED=1
WTO_SHARE_DEPS=1
WTO_DEPS="vendor:composer.lock"
WTO_DB_MODE=off
EOF
git init -q "$repo"
git -C "$repo" config user.email t@t.dk
git -C "$repo" config user.name t
printf '{"a":1}\n' > "$repo/composer.lock"
git -C "$repo" add -A >/dev/null
git -C "$repo" commit -qm init
mkdir -p "$repo/vendor/pkg"
"$WTO_HOME/apply.sh" "$repo" >/dev/null 2>&1
h1="$(wto_lock_hash "$repo" composer.lock)"
e_primary="$WTO_STORE_ROOT/shop/vendor-$h1"
legacy_link "$repo" "$e_primary"

# A linked worktree on a different lockfile. It is never registered with ddev,
# so only `git worktree list` of the primary can find it.
wt="$repo/.claude/worktrees/feature"
git -C "$repo" worktree add -q --detach "$wt" >/dev/null 2>&1
printf '{"a":2}\n' > "$wt/composer.lock"
mkdir -p "$wt/vendor/pkg"
"$WTO_HOME/apply.sh" "$wt" >/dev/null 2>&1
h2="$(wto_lock_hash "$wt" composer.lock)"
e_worktree="$WTO_STORE_ROOT/shop/vendor-$h2"
legacy_link "$wt" "$e_worktree"

# A second registered project whose only reference is the compose mount — its
# host dir is a real directory, e.g. mid-reconcile.
hub="$tmp/hub"
mkdir -p "$hub/.ddev" "$hub/node_modules"
e_mount="$WTO_STORE_ROOT/hub/node_modules-aaaaaaaaaaaa"
mkdir -p "$e_mount/node_modules/m"
printf 'services:\n  web:\n    volumes:\n      - "%s:/var/www/html/node_modules"\n' \
  "$e_mount/node_modules" > "$hub/.ddev/docker-compose.deps.yaml"

cat > "$WTO_DDEV_PROJECT_LIST" <<EOF
shop:
    approot: $repo
hub:
    approot: $hub
deleted-long-ago:
    approot: $tmp/does-not-exist
EOF

# Orphans.
e_old="$WTO_STORE_ROOT/shop/vendor-deadbeef0001"
mkdir -p "$e_old/vendor/pkg"; old "$e_old"
e_fresh="$WTO_STORE_ROOT/shop/vendor-deadbeef0002"
mkdir -p "$e_fresh/vendor/pkg"
e_goneproj="$WTO_STORE_ROOT/goneproj/vendor-deadbeef0003"
mkdir -p "$e_goneproj/vendor/pkg"; old "$e_goneproj"

# Interrupted apply.sh runs: one from a process long dead, one from a live one.
# The nested form (<entry>/<dir>.tmp.<pid>) sits inside a referenced entry.
t_dead="$WTO_STORE_ROOT/shop/vendor-bbbbbbbbbbbb.tmp.99999999"
mkdir -p "$t_dead/x"; old "$t_dead"
t_live="$WTO_STORE_ROOT/shop/vendor-cccccccccccc.tmp.$$"
mkdir -p "$t_live/x"
t_nested="$e_primary/vendor.tmp.99999998"
mkdir -p "$t_nested/x"; old "$t_nested"

# Age every referenced entry past the gate, so only the reference keeps it.
# (Last, because creating the nested tmp above bumps its entry's mtime.)
old "$e_primary"; old "$e_worktree"; old "$e_mount"

# ---- tests ------------------------------------------------------------------
echo "== precondition: the fixture shares what it should =="
[ "$(readlink "$repo/vendor")" = "$e_primary/vendor" ] && ok "primary links its entry" \
  || bad "primary links its entry" "$e_primary/vendor" "$(readlink "$repo/vendor")"
[ "$(readlink "$wt/vendor")" = "$e_worktree/vendor" ] && ok "worktree links its own entry" \
  || bad "worktree links its own entry" "$e_worktree/vendor" "$(readlink "$wt/vendor")"

echo "== dry run is the default and deletes nothing =="
out="$(prune 2>&1)"; rc=$?
[ "$rc" -eq 0 ] && ok "dry run exits 0" || bad "dry run exits 0" "0" "$rc"
printf '%s' "$out" | grep -qF "$(printf 'prune\t%s\t' "$e_old")" && ok "dry run lists the old orphan" \
  || bad "dry run lists the old orphan" "$e_old in output" "$out"
printf '%s' "$out" | grep -qF "$(printf '\t%s\t' "$e_primary")" \
  && bad "dry run does not list a referenced entry" "absent" "$out" \
  || ok "dry run does not list a referenced entry"
kept "dry run leaves the old orphan" "$e_old"
kept "dry run leaves the dead tmp" "$t_dead"

echo "== refuses without the ddev project list =="
mv "$WTO_DDEV_PROJECT_LIST" "$tmp/list.bak"
prune --apply >/dev/null 2>&1; rc=$?
[ "$rc" -ne 0 ] && ok "apply exits non-zero" || bad "apply exits non-zero" "non-zero" "$rc"
kept "nothing deleted when checkouts are unknowable" "$e_old"
mv "$tmp/list.bak" "$WTO_DDEV_PROJECT_LIST"

echo "== apply =="
prune --apply >/dev/null 2>&1; rc=$?
[ "$rc" -eq 0 ] && ok "apply exits 0" || bad "apply exits 0" "0" "$rc"
gone "old orphan removed" "$e_old"
gone "orphan of a project no longer on disk removed" "$e_goneproj"
gone "its now-empty project dir removed" "$WTO_STORE_ROOT/goneproj"
kept "fresh orphan kept by the age gate" "$e_fresh"
kept "entry linked by a registered project kept" "$e_primary/vendor/pkg"
kept "entry linked by an unregistered worktree of it kept" "$e_worktree/vendor/pkg"
kept "entry referenced only by a compose mount kept" "$e_mount/node_modules/m"
gone "tmp from a dead process removed" "$t_dead"
gone "tmp inside a referenced entry removed" "$t_nested"
kept "tmp from a live process kept" "$t_live"
[ -d "$repo/vendor/pkg" ] && ok "primary still resolves its vendor" || bad "primary vendor resolves" "pkg" "missing"

echo "== the age gate is tunable =="
prune --apply --min-age-hours 0 >/dev/null 2>&1
gone "fresh orphan removed at --min-age-hours 0" "$e_fresh"
kept "referenced entry still kept" "$e_primary/vendor/pkg"

echo "== a worktree that goes away frees its entry =="
git -C "$repo" worktree remove --force "$wt" >/dev/null 2>&1
old "$e_worktree"
prune --apply >/dev/null 2>&1
gone "entry of a removed worktree reclaimed" "$e_worktree"
kept "primary's entry untouched" "$e_primary/vendor/pkg"

echo "== no store at all -> clean no-op =="
WTO_STORE_ROOT="$tmp/nowhere" prune --apply >/dev/null 2>&1; rc=$?
[ "$rc" -eq 0 ] && ok "missing store exits 0" || bad "missing store exits 0" "0" "$rc"

echo "== unknown flag is rejected =="
prune --aply >/dev/null 2>&1; rc=$?
[ "$rc" -ne 0 ] && ok "typo'd flag exits non-zero" || bad "typo'd flag exits non-zero" "non-zero" "$rc"

echo "== a link spelled differently still counts =="
# A trailing slash on WTO_STORE_ROOT made apply.sh write <store>//<project>/...
e_slash="$WTO_STORE_ROOT/shop/vendor-dddddddddddd"
mkdir -p "$e_slash/vendor/pkg"; old "$e_slash"
ln -s "$WTO_STORE_ROOT//shop/vendor-dddddddddddd/vendor" "$hub/vendor"
ln -s "$WTO_STORE_ROOT" "$tmp/store-alias"
e_alias="$WTO_STORE_ROOT/shop/vendor-eeeeeeeeeeee"
mkdir -p "$e_alias/vendor/pkg"; old "$e_alias"
ln -s "$tmp/store-alias/shop/vendor-eeeeeeeeeeee/vendor" "$hub/assets"
prune --apply >/dev/null 2>&1
kept "double-slash link keeps its entry" "$e_slash/vendor/pkg"
kept "link through a store alias keeps its entry" "$e_alias/vendor/pkg"

echo "== a symlinked store root is still scanned =="
e_viaroot="$WTO_STORE_ROOT/shop/vendor-ffffffffffff"
mkdir -p "$e_viaroot/vendor"; old "$e_viaroot"
WTO_STORE_ROOT="$tmp/store-alias/" prune --apply >/dev/null 2>&1
gone "orphan found through a symlinked store root" "$e_viaroot"
kept "referenced entries survive the aliased run" "$e_primary/vendor/pkg"
kept "  including the double-slash one" "$e_slash/vendor/pkg"

echo "== a checkout ddev no longer lists keeps its entry via the back-reference =="
solo="$tmp/solo"
mkdir -p "$solo/.ddev"
git init -q "$solo"
printf 'name: solo\ntype: laravel\n' > "$solo/.ddev/config.yaml"
cp "$repo/.ddev/worktree-optimizer.env" "$solo/.ddev/"
printf '{"s":1}\n' > "$solo/composer.lock"
mkdir -p "$solo/vendor/pkg"
"$WTO_HOME/apply.sh" "$solo" >/dev/null 2>&1
e_solo="$WTO_STORE_ROOT/solo/vendor-$(wto_lock_hash "$solo" composer.lock)"
legacy_link "$solo" "$e_solo"
[ -n "$(ls -A "$e_solo/.users" 2>/dev/null)" ] && ok "apply.sh recorded the checkout using the entry" \
  || bad "apply.sh recorded the user" "$e_solo/.users/<id>" "missing"
old "$e_solo"
prune --apply >/dev/null 2>&1
kept "unlisted checkout's entry kept" "$e_solo/vendor/pkg"
# It stops sharing: apply.sh would drop both the symlink and the mount.
rm "$solo/vendor" "$solo/.ddev/docker-compose.deps.yaml"
prune --apply >/dev/null 2>&1
gone "a stale back-reference does not keep the entry" "$e_solo"

echo "== every apply bumps its entry, so the age gate means 'unused for N hours' =="
old "$e_primary"
"$WTO_HOME/apply.sh" "$repo" >/dev/null 2>&1
[ -n "$(find "$e_primary" -maxdepth 0 -mmin -60)" ] && ok "re-applied entry is fresh again" \
  || bad "re-applied entry is fresh" "mtime within the hour" "$(ls -ld "$e_primary")"

echo "== a git failure on a registered repo aborts instead of guessing =="
e_canary="$WTO_STORE_ROOT/shop/vendor-121212121212"
mkdir -p "$e_canary/vendor"; old "$e_canary"
broken="$tmp/broken"
mkdir -p "$broken"
printf 'gitdir: %s/nowhere\n' "$tmp" > "$broken/.git"
cp "$WTO_DDEV_PROJECT_LIST" "$tmp/list.orig"
printf 'broken:\n    approot: %s\n' "$broken" >> "$WTO_DDEV_PROJECT_LIST"
prune --apply >/dev/null 2>&1; rc=$?
[ "$rc" -ne 0 ] && ok "apply exits non-zero" || bad "apply exits non-zero on git failure" "non-zero" "$rc"
kept "nothing deleted when a repo's worktrees are unknowable" "$e_canary"
cp "$tmp/list.orig" "$WTO_DDEV_PROJECT_LIST"

echo "== tmp leftovers need our naming and an hour of age =="
t_foreign="$WTO_STORE_ROOT/shop/important-data.tmp.99999999"
mkdir -p "$t_foreign"; old "$t_foreign"
t_young="$WTO_STORE_ROOT/shop/vendor-abababababab.tmp.99999997"
mkdir -p "$t_young"
prune --apply >/dev/null 2>&1
kept "a *.tmp.* dir not named like ours is left alone" "$t_foreign"
kept "a dead-pid tmp younger than an hour is left alone" "$t_young"

echo "== a pre-nesting (flat) entry is still recognised and touched, never written into =="
e_flat="$WTO_STORE_ROOT/solo/vendor-343434343434"
mkdir -p "$e_flat/pkg"; old "$e_flat"
rm -rf "$solo/vendor"; ln -s "$e_flat" "$solo/vendor"
rm -f "$solo/composer.lock"          # no lockfile: apply.sh keeps a copy of what it points at
"$WTO_HOME/apply.sh" "$solo" >/dev/null 2>&1
[ -e "$e_flat/.users" ] && bad "flat entry not written into" "no .users inside vendor" "created" \
  || ok "flat entry not written into"
[ -d "$solo/vendor" ] && [ ! -L "$solo/vendor" ] && [ -d "$solo/vendor/pkg" ] \
  && ok "flat-entry symlink converted to a real clone" \
  || bad "flat-entry symlink converted" "real dir with pkg" "$(ls -ld "$solo/vendor")"
prune --apply >/dev/null 2>&1
gone "an aged flat entry nobody links is reclaimed" "$e_flat"
[ -d "$solo/vendor/pkg" ] && ok "the checkout's clone survives its entry" || bad "clone survives" "pkg" "missing"

echo "== an unreadable checkout aborts instead of hiding its references =="
e_canary2="$WTO_STORE_ROOT/shop/vendor-565656565656"
mkdir -p "$e_canary2/vendor"; old "$e_canary2"
chmod 000 "$hub"
prune --apply >/dev/null 2>&1; rc=$?
chmod 755 "$hub"
[ "$rc" -ne 0 ] && ok "apply exits non-zero" || bad "apply exits non-zero on unreadable checkout" "non-zero" "$rc"
kept "nothing deleted when a checkout cannot be scanned" "$e_canary2"

echo "== the per-entry lock shared with apply.sh =="
find "$WTO_STORE_ROOT" -name '*.lock' | grep -q . && bad "apply.sh releases its locks" "no *.lock" "$(find "$WTO_STORE_ROOT" -name '*.lock')" \
  || ok "apply.sh releases its locks"
e_locked="$WTO_STORE_ROOT/shop/vendor-787878787878"
mkdir -p "$e_locked/vendor" "$e_locked.lock"; old "$e_locked"
printf '%s\n' "$$" > "$e_locked.lock/pid"            # a live holder
e_stale="$WTO_STORE_ROOT/shop/vendor-909090909090"
mkdir -p "$e_stale/vendor" "$e_stale.lock"; old "$e_stale"
printf '99999996\n' > "$e_stale.lock/pid"             # holder long dead
out="$(prune --apply 2>&1)"
kept "an entry locked by a live apply.sh is skipped" "$e_locked/vendor"
printf '%s' "$out" | grep -qF "$(printf 'keep\t%s\tlocked' "$e_locked")" && ok "  and reported as locked" \
  || bad "locked entry reported" "keep ... locked" "$out"
gone "a lock whose holder died is broken and the entry pruned" "$e_stale"
gone "  its lock goes too" "$e_stale.lock"
rm -rf "$e_locked.lock"
prune --apply >/dev/null 2>&1
gone "the entry goes once the lock is released" "$e_locked"
find "$WTO_STORE_ROOT" -name '*.tmp.*' -path "*vendor-787878787878*" | grep -q . \
  && bad "no rename leftover after a clean prune" "none" "present" || ok "no rename leftover after a clean prune"

s0=$(date +%s)
wto_lock_entry "$tmp/no-such-project/vendor-abcdefabcdef" 5; rc=$?
[ "$rc" -eq 2 ] && [ $(( $(date +%s) - s0 )) -lt 3 ] && ok "a lock that cannot be created fails at once with 2, no waiting" \
  || bad "unlockable entry fails fast" "rc=2 within 3s" "rc=$rc after $(( $(date +%s) - s0 ))s"

echo "== apply.sh never touches an entry it could not lock =="
mkdir "$e_primary.lock"; printf '%s\n' "$$" > "$e_primary.lock/pid"
before="$(readlink "$repo/vendor")"
WTO_LOCK_WAIT=1 "$WTO_HOME/apply.sh" "$repo" >/dev/null 2>&1; rc=$?
rm -rf "$e_primary.lock"
[ "$rc" -ne 0 ] && ok "apply.sh fails when the entry stays locked" \
  || bad "apply.sh fails on a held lock" "non-zero" "$rc"
is_same="$(readlink "$repo/vendor")"
[ "$is_same" = "$before" ] && ok "  and leaves the link as it was" || bad "link untouched" "$before" "$is_same"

echo "== an untraversable .ddev aborts instead of hiding the compose mount =="
e_canary3="$WTO_STORE_ROOT/shop/vendor-abcabcabcabc"
mkdir -p "$e_canary3/vendor"; old "$e_canary3"
chmod 000 "$hub/.ddev"
prune --apply >/dev/null 2>&1; rc=$?
chmod 755 "$hub/.ddev"
[ "$rc" -ne 0 ] && ok "apply exits non-zero" || bad "apply exits non-zero on untraversable .ddev" "non-zero" "$rc"
kept "nothing deleted when a compose file cannot be reached" "$e_canary3"
kept "  the mount-only entry in particular" "$e_mount/node_modules/m"

echo "== no lockfile and the entry is gone -> not mounted, no empty dir recreated =="
ln -sfn "$WTO_STORE_ROOT/solo/vendor-0f0f0f0f0f0f/vendor" "$solo/vendor"
"$WTO_HOME/apply.sh" "$solo" >/dev/null 2>&1; rc=$?
[ "$rc" -eq 0 ] && ok "apply.sh still succeeds" || bad "apply.sh succeeds" "0" "$rc"
grep -qF "vendor-0f0f0f0f0f0f" "$solo/.ddev/docker-compose.deps.yaml" 2>/dev/null \
  && bad "vanished entry not mounted" "absent from compose" "mounted" || ok "vanished entry not mounted"
[ -e "$WTO_STORE_ROOT/solo/vendor-0f0f0f0f0f0f" ] && bad "no empty entry recreated" "absent" "present" \
  || ok "no empty entry recreated"

echo "== an entry touched after the reference scan survives even --min-age-hours 0 =="
# Stands in for an apply.sh that linked it while prune was running: its mtime
# is newer than the scan, so the scan could not have seen the new link.
e_racy="$WTO_STORE_ROOT/shop/vendor-ededededeede"
mkdir -p "$e_racy/vendor"
touch -t "$(date -v+5M +%Y%m%d%H%M 2>/dev/null || date -d '+5 min' +%Y%m%d%H%M)" "$e_racy"
prune --apply --min-age-hours 0 >/dev/null 2>&1
kept "a just-touched entry is not deleted at any age gate" "$e_racy/vendor"
rm -rf "$e_racy"

echo "== a cloned checkout does not pin its seed =="
clone="$tmp/clone"
mkdir -p "$clone/.ddev"
git init -q "$clone"
printf 'name: clone\ntype: laravel\n' > "$clone/.ddev/config.yaml"
cp "$repo/.ddev/worktree-optimizer.env" "$clone/.ddev/"
printf '{"c":1}\n' > "$clone/composer.lock"
mkdir -p "$clone/vendor/pkg"
printf 'clone:\n    approot: %s\n' "$clone" >> "$WTO_DDEV_PROJECT_LIST"
"$WTO_HOME/apply.sh" "$clone" >/dev/null 2>&1
e_clone="$WTO_STORE_ROOT/clone/vendor-$(wto_lock_hash "$clone" composer.lock)"
kept "apply.sh seeded the entry" "$e_clone/vendor/pkg"
old "$e_clone"
prune --apply >/dev/null 2>&1
gone "an aged seed is reclaimed even while its checkout is registered" "$e_clone"
[ -d "$clone/vendor/pkg" ] && ok "the registered checkout keeps its own vendor" || bad "checkout keeps vendor" "pkg" "missing"

echo "== redis db number pairs of removed worktrees =="
# The registry apply.sh keeps in the git common dir: $wt is live, "$tmp/gone" is not.
wt="$repo/.claude/worktrees/redis-live"
git -C "$repo" worktree add -q --detach "$wt" >/dev/null 2>&1
reg="$(wto_redis_registry "$repo")"
printf '%s\t2\t3\t-\t-\t-\t.env.local\n%s\t4\t5\t"redis"\t"0"\t"1"\t.env.local\n' "$wt" "$tmp/gone" > "$reg"
grep -q "approot: $repo" "$WTO_DDEV_PROJECT_LIST" || printf 'shop:\n    approot: %s\n' "$repo" >> "$WTO_DDEV_PROJECT_LIST"
out="$(prune 2>&1)"
case "$out" in *"redis	$tmp/gone	db 4 and 5 of ddev-shop-redis, worktree is gone"*) ok "dry run reports the stale pair" ;;
  *) bad "dry run reports the stale pair" "a redis line for the gone worktree" "$out" ;; esac
case "$out" in *"redis	$wt"*) bad "a live worktree's pair is never reported" "none" "$out" ;; *) ok "a live worktree's pair is never reported" ;; esac
[ "$(wc -l < "$reg" | tr -d ' ')" = "2" ] && ok "dry run frees nothing" || bad "dry run frees nothing" "2 lines" "$(cat "$reg")"
out="$(prune --apply 2>&1)"
case "$out" in *"redis	$tmp/gone	freed db 4 and 5"*) ok "apply frees the stale pair" ;; *) bad "apply frees the stale pair" "freed db 4 and 5" "$out" ;; esac
is_left="$(cut -f1 "$reg")"
[ "$is_left" = "$wt" ] && ok "only the live worktree's pair is left" || bad "only the live pair is left" "$wt" "$is_left"
printf '%s\t2\t3\t-\t-\t-\t.env.local\n' "$wt" > "$reg"
out="$(WTO_PRUNE_REDIS=0 prune --apply 2>&1)"
[ "$(wc -l < "$reg" | tr -d ' ')" = "1" ] && ok "a run with nothing stale changes nothing" || bad "nothing stale" "1 line" "$(cat "$reg")"

echo "== docker data of removed worktrees =="
# shop-gone was recorded by apply.sh and its path is gone; shop-redis-live is
# a live worktree; shop-crm and shop-gone-two only look like shop-gone.
pj="$(wto_projects_registry "$repo")"
printf 'shop-gone\t%s\n' "$tmp/gone-wt" > "$pj"
cat > "$FAKE_OBJS" <<OBJS
container ddev-shop-gone-web
container ddev-shop-gone-db
container ddev-shop-gone-two-web
volume shop-gone-mariadb
volume shop-gone_rabbitmq
volume ddev-shop-gone_redis
volume ddev-shop-gone-snapshots
volume shop-gone-two-mariadb
volume shop-crm-mariadb
volume shop-mariadb
image ddev/ddev-webserver:v1.25.4-shop-gone-built
image ddev/ddev-dbserver-mysql-8.0:v1.25.4-shop-gone-built
image ddev/ddev-webserver:v1.25.4-shop-gone-two-built
image ddev/ddev-webserver:v1.25.4-shop-built
OBJS
: > "$FAKE_RM"
out="$(prune 2>&1)"
case "$out" in *"project	$tmp/gone-wt	8 docker objects of shop-gone, worktree is gone"*) ok "dry run reports the gone worktree's docker data" ;;
  *) bad "dry run project line" "8 docker objects of shop-gone" "$out" ;; esac
[ -s "$FAKE_RM" ] && bad "dry run removes nothing" "no rm" "$(cat "$FAKE_RM")" || ok "dry run removes nothing"
case "$out" in *"project	$wt"*) bad "a live worktree is never reported" "none" "$out" ;; *) ok "a live worktree is never reported" ;; esac
grep -qxF "shop-redis-live	$wt" "$pj" && ok "live worktrees get recorded by prune" || bad "live worktree recorded" "redis-live" "$(cat "$pj")"
out="$(WTO_PRUNE_VOLUMES=0 prune --apply 2>&1)"
case "$out" in *"project	$tmp/gone-wt	removed 8 docker objects of shop-gone"*) ok "apply removes them" ;; *) bad "apply project line" "removed 8" "$out" ;; esac
is_left="$(sort "$FAKE_OBJS" | tr '\n' '|')"
[ "$is_left" = "container ddev-shop-gone-two-web|image ddev/ddev-webserver:v1.25.4-shop-built|image ddev/ddev-webserver:v1.25.4-shop-gone-two-built|volume shop-crm-mariadb|volume shop-gone-two-mariadb|volume shop-mariadb|" ] \
  && ok "look-alike projects and the primary are left alone" || bad "look-alikes left alone" "shop, shop-crm, shop-gone-two" "$is_left"
[ "$(head -n 2 "$FAKE_RM" | cut -d' ' -f1 | sort -u)" = "container" ] && ok "containers go before their volumes" || bad "containers first" "container" "$(cat "$FAKE_RM")"
grep -q '^shop-gone	' "$pj" && bad "the record is forgotten" "absent" "$(cat "$pj")" || ok "the record is forgotten"
printf 'shop-gone\t%s\n' "$tmp/gone-wt" >> "$pj"; : > "$FAKE_RM"
WTO_PRUNE_PROJECTS=0 prune --apply >/dev/null 2>&1
grep -q '^shop-gone	' "$pj" && ok "WTO_PRUNE_PROJECTS=0 turns it off" || bad "WTO_PRUNE_PROJECTS=0" "kept" "forgotten"
wto_project_forget "$repo" shop-gone

echo "== rabbitmq vhosts of removed worktrees =="
rq="$(wto_rabbit_registry "$repo")"
printf '%s\twto_gone\t.env.local\tMESSENGER_TRANSPORT_DSN\tx\n%s\twto_live\t.env.local\tMESSENGER_TRANSPORT_DSN\tx\n' "$tmp/gone-wt" "$wt" > "$rq"
out="$(prune --apply 2>&1)"
case "$out" in *"rabbitmq	$tmp/gone-wt	vhost wto_gone kept, ddev-shop-rabbitmq is not running"*) ok "a stopped broker keeps the line for a later run" ;; *) bad "stopped broker" "kept" "$out" ;; esac
export FAKE_RUNNING="ddev-shop-rabbitmq"
out="$(prune 2>&1)"
case "$out" in *"rabbitmq	$tmp/gone-wt	vhost wto_gone of ddev-shop-rabbitmq, worktree is gone"*) ok "dry run reports the gone worktree's vhost" ;; *) bad "rabbitmq dry run" "vhost wto_gone" "$out" ;; esac
out="$(prune --apply 2>&1)"
case "$out" in *"rabbitmq	$tmp/gone-wt	dropped vhost wto_gone"*) ok "apply drops it" ;; *) bad "rabbitmq apply" "dropped vhost wto_gone" "$out" ;; esac
is "only the live worktree's vhost is left" "$wt" "$(cut -f1 "$rq")"
# git reuses worktree ids: a removed worktree's vhost a live one now uses stays.
printf '%s\twto_redis_live\t.env.local\tMESSENGER_TRANSPORT_DSN\tx\n' "$tmp/old-redis-live" >> "$rq"; : > "$FAKE_RM"
out="$(prune --apply 2>&1)"
grep -q delete_vhost "$FAKE_RM" && bad "a vhost a live worktree reuses is kept" "no delete" "$(cat "$FAKE_RM")" || ok "a vhost a live worktree reuses is kept"
unset FAKE_RUNNING

echo "== search indices of removed Magento worktrees =="
# gone-wt used the prefix shop_wt-gone; the live worktree $wt has its own. The
# fake lists every index for any pattern, so the name check is what is tested.
sr="$(wto_search_registry "$repo")"
printf '%s\tshop_wt-gone\tddev-shop-elasticsearch\n%s\tshop_wt-redis-live\tddev-shop-elasticsearch\n' "$tmp/gone-wt" "$wt" > "$sr"
export FAKE_INDICES="$tmp/indices"
printf 'shop_product_1_v1\nshop_wt-gone_product_1_v1\nshop_wt-gone_search_order_1_v2\nshop_wt-gone-two_product_1_v1\nshop_wt-gonex_product_1_v1\nshop_wt-redis-live_product_1_v1\n' > "$FAKE_INDICES"
: > "$FAKE_RM"
off="WTO_PRUNE_VOLUMES=0 WTO_PRUNE_PROJECTS=0 WTO_PRUNE_DOMAINS=0 WTO_PRUNE_REDIS=0 WTO_PRUNE_SEEDS=0"
out="$(env $off "$WTO_HOME/prune.sh" --apply 2>&1)"
case "$out" in *"keep	$tmp/gone-wt	search indices shop_wt-gone_* kept, ddev-shop-elasticsearch is not running"*) ok "search: a stopped search container keeps the record" ;; *) bad "search stopped" "keep line" "$out" ;; esac
grep -q "$tmp/gone-wt" "$sr" && ok "search: and the record stays for a later run" || bad "search record kept" "present" "$(cat "$sr")"
export FAKE_RUNNING="ddev-shop-elasticsearch"
out="$(env $off "$WTO_HOME/prune.sh" 2>&1)"
case "$out" in *"search	$tmp/gone-wt	2 indices shop_wt-gone_* in ddev-shop-elasticsearch, worktree is gone"*) ok "search: dry run reports the removed worktree's indices" ;; *) bad "search dry run" "2 indices" "$out" ;; esac
grep -q XDELETE "$FAKE_RM" && bad "search: dry run deletes nothing" "no delete" "$(cat "$FAKE_RM")" || ok "search: dry run deletes nothing"
case "$out" in *"search	$wt"*) bad "search: a live worktree is never reported" "none" "$out" ;; *) ok "search: a live worktree is never reported" ;; esac
out="$(env $off "$WTO_HOME/prune.sh" --apply 2>&1)"
case "$out" in *"search	$tmp/gone-wt	deleted 2 indices shop_wt-gone_* from ddev-shop-elasticsearch"*) ok "search: --apply deletes them" ;; *) bad "search apply" "deleted 2" "$out" ;; esac
is "search: by name, only the recorded prefix's indices" \
  "exec exec ddev-shop-elasticsearch curl -s -XDELETE http://localhost:9200/shop_wt-gone_product_1_v1|exec exec ddev-shop-elasticsearch curl -s -XDELETE http://localhost:9200/shop_wt-gone_search_order_1_v2" \
  "$(grep XDELETE "$FAKE_RM" | sort | tr '\n' '|' | sed 's/|$//')"
is "search: the record of the removed worktree is forgotten" "$wt" "$(cut -f1 "$sr")"
# git reuses worktree ids: a live worktree that has the same prefix owns it.
printf '%s\tshop_wt-redis-live\tddev-shop-elasticsearch\n' "$tmp/old-redis-live" >> "$sr"; : > "$FAKE_RM"
env $off "$WTO_HOME/prune.sh" --apply >/dev/null 2>&1
grep -q XDELETE "$FAKE_RM" && bad "search: a prefix a live worktree reuses is kept" "no delete" "$(cat "$FAKE_RM")" || ok "search: a prefix a live worktree reuses is kept"
is "search: and only the gone line is forgotten" "$wt" "$(cut -f1 "$sr")"
# A record that is not a worktree prefix (the primary's own) never matches.
printf '%s\tshop\tddev-shop-elasticsearch\n' "$tmp/gone-wt" >> "$sr"; : > "$FAKE_RM"
env $off "$WTO_HOME/prune.sh" --apply >/dev/null 2>&1
grep -q XDELETE "$FAKE_RM" && bad "search: a prefix that is not <prefix>_wt-<slug> deletes nothing" "no delete" "$(cat "$FAKE_RM")" || ok "search: a prefix that is not <prefix>_wt-<slug> deletes nothing"
printf '%s\tshop_wt-gone\tddev-shop-elasticsearch\n' "$tmp/gone-wt" >> "$sr"; : > "$FAKE_RM"
WTO_PRUNE_SEARCH=0 env $off "$WTO_HOME/prune.sh" --apply >/dev/null 2>&1
grep -q XDELETE "$FAKE_RM" && bad "search: WTO_PRUNE_SEARCH=0 turns it off" "no delete" "$(cat "$FAKE_RM")" || ok "search: WTO_PRUNE_SEARCH=0 turns it off"
: > "$sr"; unset FAKE_RUNNING

echo "== project prune guards =="
printf 'shop-other\t%s\n' "$tmp/gone-other" > "$pj"
printf 'shop-other:\n    approot: %s\n' "$tmp/clone-b/wt" >> "$WTO_DDEV_PROJECT_LIST"
is "a name ddev has at another path (another clone) is never stale" "" "$(wto_project_stale "$repo")"
printf 'shop-elsewhere\t%s\n' "$tmp/gone-elsewhere" > "$pj"
is "a name ddev does not list is stale" "shop-elsewhere	$tmp/gone-elsewhere" "$(wto_project_stale "$repo")"
: > "$pj"


echo "== db seeds of repos that no longer use them =="
# shop-wto-db-seed belongs to the fixture repo, which does not set
# WTO_DB_CLONE_SCHEMA_ONLY; gone-wto-db-seed to a repo that is gone.
cfg="$repo/.ddev/worktree-optimizer.env"; cp "$cfg" "$tmp/cfg.bak"
seedmeta="$(wto_seed_meta_path "$repo")"
printf 'built=1\n' > "$seedmeta"
printf 'shop-wto-db-seed %s\ngone-wto-db-seed %s\n' "$repo" "$tmp/gone-repo" > "$FAKE_SEEDS"
printf 'volume shop-wto-db-seed\nvolume gone-wto-db-seed\nvolume shop-mariadb\n' > "$FAKE_OBJS"; : > "$FAKE_RM"
out="$(WTO_PRUNE_VOLUMES=0 WTO_PRUNE_PROJECTS=0 prune 2>&1)"
case "$out" in *"seed	shop-wto-db-seed	$repo no longer sets WTO_DB_CLONE_SCHEMA_ONLY"*) ok "seed: dry run reports a seed the repo no longer uses" ;; *) bad "seed dry run" "no longer sets" "$out" ;; esac
case "$out" in *"seed	gone-wto-db-seed	its repo $tmp/gone-repo is gone"*) ok "seed: dry run reports a seed whose repo is gone" ;; *) bad "seed gone repo" "is gone" "$out" ;; esac
[ -s "$FAKE_RM" ] && bad "seed: dry run removes nothing" "no rm" "$(cat "$FAKE_RM")" || ok "seed: dry run removes nothing"
printf 'WTO_DB_MODE=clone\nWTO_DB_CLONE_SCHEMA_ONLY="report_*"\n' >> "$cfg"
out="$(WTO_PRUNE_VOLUMES=0 WTO_PRUNE_PROJECTS=0 prune --apply 2>&1)"
case "$out" in *"seed	shop-wto-db-seed"*) bad "seed: a repo that sets the list keeps its seed" "not reported" "$out" ;; *) ok "seed: a repo that sets the list keeps its seed" ;; esac
case "$out" in *"seed	gone-wto-db-seed	removed, its repo $tmp/gone-repo is gone"*) ok "seed: --apply removes the gone repo's seed" ;; *) bad "seed apply" "removed" "$out" ;; esac
is "seed: only that volume was removed" "volume gone-wto-db-seed" "$(cat "$FAKE_RM")"
cp "$tmp/cfg.bak" "$cfg"; : > "$FAKE_RM"
mkdir "$seedmeta.lock"; echo $$ > "$seedmeta.lock/pid"
out="$(WTO_PRUNE_VOLUMES=0 WTO_PRUNE_PROJECTS=0 prune --apply 2>&1)"
case "$out" in *"keep	shop-wto-db-seed	locked"*) ok "seed: a seed being built or copied is kept" ;; *) bad "seed locked" "keep locked" "$out" ;; esac
rm -rf "$seedmeta.lock"
WTO_PRUNE_SEEDS=0 WTO_PRUNE_VOLUMES=0 WTO_PRUNE_PROJECTS=0 prune --apply >/dev/null 2>&1
[ -s "$FAKE_RM" ] && bad "seed: WTO_PRUNE_SEEDS=0 turns it off" "no rm" "$(cat "$FAKE_RM")" || ok "seed: WTO_PRUNE_SEEDS=0 turns it off"
out="$(WTO_PRUNE_VOLUMES=0 WTO_PRUNE_PROJECTS=0 prune --apply 2>&1)"
case "$out" in *"seed	shop-wto-db-seed	removed, $repo no longer sets WTO_DB_CLONE_SCHEMA_ONLY"*) ok "seed: --apply removes a seed the repo no longer uses" ;; *) bad "seed apply unused" "removed" "$out" ;; esac
[ -f "$seedmeta" ] && bad "seed: and its record" "gone" "present" || ok "seed: and its record"
grep -q 'shop-mariadb' "$FAKE_RM" && bad "seed: other volumes are not touched by the seed pass" "kept" "removed" || ok "seed: other volumes are not touched by the seed pass"
: > "$FAKE_OBJS"; : > "$FAKE_SEEDS"; : > "$FAKE_RM"

echo "== orphaned docker volumes =="
# Live checkouts: shop (the repo, listed) and shop-redis-live. Everything else is
# a volume of a project ddev no longer lists, or one it lists with a gone approot.
mkdir -p "$tmp/listed-live" "$tmp/sibling-dir/.ddev"
printf 'name: sibling\ntype: laravel\n' > "$tmp/sibling-dir/.ddev/config.yaml"
cat > "$WTO_DDEV_PROJECT_LIST" <<LIST
shop:
    approot: $repo
listed-live:
    approot: $tmp/listed-live
listed-gone:
    approot: $tmp/listed-gone
LIST
anon="$(printf 'a%.0s' $(seq 64))"
anon_named="$(printf 'b%.0s' $(seq 64))"
cat > "$FAKE_OBJS" <<OBJS
volume shop-mariadb
volume shop_project_mutagen
volume ddev-shop_redis
volume listed-live-mariadb
volume ddev-listed-live-snapshots
volume listed-gone-mariadb
volume unlisted_project_mutagen
volume unlisted_rabbitmq
volume ddev-unlisted_elasticsearch
volume ddev-unlisted_opensearch
volume ddev-unlisted-snapshots
volume unlisted-mysql
volume sibling-mariadb
volume pinned-mariadb
volume ddev-pinned-snapshots
volume in-use-mariadb
volume relabelled-mariadb
volume ddev-global-cache
volume ddev-ssh-agent_socket_dir
volume w-pim_postgres-data
volume other_rabbitmqx
volume other_rabbitmq
volume $anon
volume $anon_named
image ddev/ddev-webserver:v1.25.4-unlisted-built
image ddev/ddev-dbserver-mysql-8.0:v1.25.4-unlisted-built
image ddev/ddev-webserver:v1.25.4-listed-live-built
image ddev/ddev-webserver:v1.25.4-used-built
image ddev/ddev-webserver:v1.25.4-listed-gone-built
image postgres:16
OBJS
cat > "$FAKE_LABELS" <<LBL
relabelled-mariadb - ddev-listed-live -
other_rabbitmq - other -
$anon - - anon
LBL
cat > "$FAKE_SIZES" <<SZ
unlisted_project_mutagen 2GB
unlisted_rabbitmq 100MB
ddev-unlisted_elasticsearch 512MB
ddev-unlisted_opensearch 0B
ddev-unlisted-snapshots 3GB
unlisted-mysql 1GB
listed-gone-mariadb 4GB
$anon 1GB
shop-mariadb 99GB
SZ
export FAKE_INUSE="in-use-mariadb" WTO_PRUNE_KEEP_PROJECTS="pinned"
: > "$FAKE_RM"
out="$(prune 2>&1)"
for v in unlisted_project_mutagen unlisted_rabbitmq ddev-unlisted_elasticsearch ddev-unlisted_opensearch ddev-unlisted-snapshots unlisted-mysql listed-gone-mariadb "$anon"; do
  case "$out" in *"volume	$v	"*) ok "dry run lists $v" ;; *) bad "dry run lists $v" "a volume line" "$out" ;; esac
done
case "$out" in *"volume	unlisted_project_mutagen	2.0G, project unlisted is not in ddev list"*) ok "a volume line has its size and project" ;;
  *) bad "volume line detail" "2.0G, project unlisted" "$out" ;; esac
case "$out" in *"volume	total	8 orphaned, 11.6G reclaimable"*) ok "dry run totals the sizes" ;; *) bad "dry run total" "8 orphaned, 11.6G" "$out" ;; esac
for v in sibling-mariadb pinned-mariadb ddev-pinned-snapshots shop-mariadb shop_project_mutagen ddev-shop_redis listed-live-mariadb ddev-listed-live-snapshots in-use-mariadb relabelled-mariadb \
         ddev-global-cache ddev-ssh-agent_socket_dir w-pim_postgres-data other_rabbitmqx other_rabbitmq "$anon_named"; do
  case "$out" in *"volume	$v	"*) bad "$v is never reported" "no line" "$out" ;; *) ok "$v is never reported" ;; esac
done
case "$out" in *"image	"*) bad "images need --images" "no image line" "$out" ;; *) ok "images need --images" ;; esac
[ -s "$FAKE_RM" ] && bad "dry run removes nothing" "no rm" "$(cat "$FAKE_RM")" || ok "dry run removes nothing"
out="$(prune --images 2>&1)"
case "$out" in *"image	ddev/ddev-webserver:v1.25.4-unlisted-built	100M, built for unlisted which is gone"*) ok "--images lists a gone project's image" ;; *) bad "--images line" "unlisted image" "$out" ;; esac
case "$out" in *"image	ddev/ddev-webserver:v1.25.4-listed-live-built"*|*"postgres:16"*) bad "live and foreign images are never listed" "none" "$out" ;; *) ok "live and foreign images are never listed" ;; esac
export FAKE_IMG_USED="ddev/ddev-webserver:v1.25.4-used-built"
out="$(prune --images 2>&1)"
case "$out" in *"v1.25.4-used-built"*) bad "an image a container uses is kept" "no line" "$out" ;; *) ok "an image a container uses is kept" ;; esac
unset FAKE_IMG_USED
out="$(prune --apply 2>&1)"
case "$out" in *"volume	total	removed 8, reclaimed 11.6G"*) ok "apply reports the space reclaimed" ;; *) bad "apply total" "removed 8, reclaimed 11.6G" "$out" ;; esac
is_left="$(sed -n 's/^volume //p' "$FAKE_OBJS" | sort | tr '\n' '|')"
want="$(printf '%s\n' sibling-mariadb pinned-mariadb ddev-pinned-snapshots shop-mariadb shop_project_mutagen ddev-shop_redis listed-live-mariadb ddev-listed-live-snapshots in-use-mariadb relabelled-mariadb ddev-global-cache ddev-ssh-agent_socket_dir w-pim_postgres-data other_rabbitmqx other_rabbitmq "$anon_named" | sort | tr '\n' '|')"
is "apply removes only the orphans" "$want" "$is_left"
grep -q '^image ' "$FAKE_OBJS" && ok "apply without --images keeps images" || bad "images kept" "images" "none left"
out="$(prune --apply --images 2>&1)"
case "$out" in *"image	ddev/ddev-dbserver-mysql-8.0:v1.25.4-unlisted-built"*) ok "--apply --images removes the image" ;; *) bad "--apply --images" "an image line" "$out" ;; esac
is "only live images and foreign images are left" "image ddev/ddev-webserver:v1.25.4-listed-live-built|image postgres:16|" \
  "$(sort "$FAKE_OBJS" | grep '^image ' | tr '\n' '|')"
out="$(WTO_PRUNE_VOLUMES=0 prune 2>&1)"
case "$out" in *"volume	"*) bad "WTO_PRUNE_VOLUMES=0 turns it off" "no volume line" "$out" ;; *) ok "WTO_PRUNE_VOLUMES=0 turns it off" ;; esac
: > "$WTO_DDEV_PROJECT_LIST"
echo 'volume unlisted-mariadb' > "$FAKE_OBJS"; : > "$FAKE_RM"
out="$(prune --apply 2>&1)"
[ -s "$FAKE_RM" ] && bad "an empty project list removes nothing" "no rm" "$(cat "$FAKE_RM")" || ok "an empty project list removes nothing"
unset FAKE_INUSE WTO_PRUNE_KEEP_PROJECTS

if php -r 'exit(in_array("xxh128", hash_algos()) ? 0 : 1);' >/dev/null 2>&1; then
echo "== stale compiled theme folders =="
sw="$tmp/sw"
mkdir -p "$sw/.ddev"
printf 'name: sw\ntype: shopware6\n' > "$sw/.ddev/config.yaml"
printf 'WTO_ENABLED=1\nWTO_SHARE_DEPS=0\nWTO_DB_MODE=primary-ddev\n' > "$sw/.ddev/worktree-optimizer.env"
git init -q "$sw"; git -C "$sw" config user.email t@t.dk; git -C "$sw" config user.name t
git -C "$sw" add -A >/dev/null; git -C "$sw" commit -qm init
swt="$tmp/sw-wt"
git -C "$sw" worktree add -q --detach "$swt" >/dev/null 2>&1
theme_id="0123456789abcdef0123456789abcdef"; chan_id="fedcba9876543210fedcba9876543210"
export WTO_THEME_ROWS_CMD="printf '%s\\t%s\\t%s\\n' $theme_id $chan_id seed1"
live_hash="$(php -r 'echo hash("xxh128", $argv[1].$argv[2]."seed1");' $theme_id $chan_id)"
stale_hash="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"; young_hash="bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
for c in "$sw" "$swt"; do
  mkdir -p "$c/public/theme/$live_hash" "$c/public/theme/$stale_hash" "$c/public/theme/$young_hash"
  : > "$c/public/theme/.gitkeep"; printf 'x\n' > "$c/public/theme/$stale_hash/a.css"
  printf 'y\n' > "$c/public/theme/$live_hash/a.css"
  old "$c/public/theme/$stale_hash"; old "$c/public/theme/$live_hash"
done
printf 'sw:\n    approot: %s\n' "$sw" > "$WTO_DDEV_PROJECT_LIST"
off="WTO_PRUNE_VOLUMES=0 WTO_PRUNE_PROJECTS=0 WTO_PRUNE_DOMAINS=0 WTO_PRUNE_REDIS=0"
out="$(env $off "$WTO_HOME/prune.sh" 2>&1)"
case "$out" in *"theme	$sw/public/theme/$stale_hash"*) ok "dry run lists the stale folder in the primary" ;; *) bad "stale theme listed" "a theme line" "$out" ;; esac
case "$out" in *"theme	$swt/public/theme/$stale_hash"*) ok "  and in a worktree" ;; *) bad "stale theme listed in worktree" "a theme line" "$out" ;; esac
case "$out" in *"theme	$sw/public/theme/$live_hash"*) bad "live folder never listed" "no line" "$out" ;; *) ok "live folder is never listed" ;; esac
case "$out" in *"keep	$sw/public/theme/$young_hash"*) ok "a folder under the minimum age is kept" ;; *) bad "young folder kept" "keep line" "$out" ;; esac
kept "dry run removes nothing" "$sw/public/theme/$stale_hash"
env $off "$WTO_HOME/prune.sh" --apply >/dev/null 2>&1
gone "--apply removes the stale folder in the primary" "$sw/public/theme/$stale_hash"
gone "  and in the worktree" "$swt/public/theme/$stale_hash"
kept "--apply keeps the live folder" "$sw/public/theme/$live_hash/a.css"
kept "--apply keeps the young folder" "$sw/public/theme/$young_hash"
kept "--apply keeps .gitkeep" "$sw/public/theme/.gitkeep"
mkdir -p "$sw/public/theme/$stale_hash"; old "$sw/public/theme/$stale_hash"
export WTO_THEME_ROWS_CMD="false"
out="$(env $off "$WTO_HOME/prune.sh" --apply 2>&1)"
kept "an unknown live set removes nothing" "$sw/public/theme/$stale_hash"
case "$out" in *"keep	$sw/public/theme/	"*|*"live set unknown"*) ok "  and says why" ;; *) bad "unknown live set reported" "keep line" "$out" ;; esac
export WTO_THEME_ROWS_CMD="printf ''"
env $off "$WTO_HOME/prune.sh" --apply >/dev/null 2>&1
kept "a db without theme rows removes nothing" "$sw/public/theme/$stale_hash"
unset WTO_THEME_ROWS_CMD
else
  echo "== stale compiled theme folders: skipped, needs php with xxh128 =="
fi

printf '\n%d passed, %d failed\n' "$pass" "$fail"
[ "$fail" -eq 0 ]
