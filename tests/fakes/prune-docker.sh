#!/usr/bin/env bash
list() { sed -n "s/^$1 //p" "$FAKE_OBJS" 2>/dev/null; }
drop() { echo "$1 $2" >> "$FAKE_RM"; grep -vxF "$1 $2" "$FAKE_OBJS" > "$FAKE_OBJS.n"; mv "$FAKE_OBJS.n" "$FAKE_OBJS"; }
case "$1" in
  ps) case "$*" in *label=*|*volume=*) ;; *.Image*) for i in ${FAKE_IMG_USED:-}; do echo "$i"; done ;; *) list container ;; esac ;;
  volume)
    case "$2" in
      ls) case "$*" in
            *db-seed-root*) for v in $(list volume); do grep -q "^$v " "$FAKE_SEEDS" 2>/dev/null && echo "$v"; done ;;
            *dangling=true*) for v in $(list volume); do case " ${FAKE_INUSE:-} " in *" $v "*) ;; *) echo "$v" ;; esac; done ;;
            *) list volume ;; esac ;;
      rm) drop volume "${@: -1}" ;;
      inspect)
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
  exec) case "$*" in *_cat/indices*) cat "$FAKE_INDICES" 2>/dev/null ;; *) echo "exec $*" >> "$FAKE_RM" ;; esac ;;
  *) exit 1 ;;
esac
