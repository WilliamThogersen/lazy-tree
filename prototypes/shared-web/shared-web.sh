#!/usr/bin/env bash
set -euo pipefail

usage="usage: shared-web.sh up <primary checkout> [docroot] | url <worktree> | down <primary checkout>"
verb="${1:?$usage}"
checkout="$(cd "${2:?$usage}" && pwd -P)"
docroot="${3:-.}"
image="${WEB_IMAGE:-$(docker images --format '{{.Repository}}:{{.Tag}}' 'ddev/ddev-webserver' | grep -v -- '-built$' | head -1)}"
php="${PHP_VERSION:-8.3}"

primary="$(cd "$(git -C "$checkout" rev-parse --git-common-dir)/.." 2>/dev/null && pwd -P || true)"
[ -d "$primary/.git" ] || primary="$(dirname "$(git -C "$checkout" rev-parse --path-format=absolute --git-common-dir)")"
name="lt-$(basename "$primary")-shared-web"

port() { docker port "$name" 8080/tcp | head -1 | sed 's/.*://'; }

case "$verb" in
  up)
    docker run -d --name "$name" --network ddev_default --user "$(id -u):$(id -g)" -p 127.0.0.1::8080 \
      -v "$(dirname "$primary"):/worktrees" --entrypoint sh "$image" -c "
cat > /tmp/fpm.conf <<'FPM'
[global]
error_log = /dev/stderr
daemonize = no
[www]
listen = /tmp/fpm.sock
pm = ondemand
pm.max_children = 20
pm.process_idle_timeout = 30s
FPM
cat > /tmp/nginx.conf <<'NGINX'
pid /tmp/nginx.pid;
error_log /dev/stderr;
events { worker_connections 512; }
http {
  include /etc/nginx/mime.types;
  access_log off;
  client_body_temp_path /tmp/body; fastcgi_temp_path /tmp/fcgi; proxy_temp_path /tmp/proxy; uwsgi_temp_path /tmp/uwsgi; scgi_temp_path /tmp/scgi;
  server {
    listen 8080;
    server_name ~^(?<checkout>[a-z0-9-]+)\\.localhost\$;
    root /worktrees/\$checkout/$docroot;
    index index.php index.html;
    location / { try_files \$uri \$uri/ /index.php\$is_args\$args; }
    location ~ \\.php\$ {
      include /etc/nginx/fastcgi_params;
      fastcgi_param SCRIPT_FILENAME \$realpath_root\$fastcgi_script_name;
      fastcgi_param DOCUMENT_ROOT \$realpath_root;
      fastcgi_pass unix:/tmp/fpm.sock;
    }
  }
}
NGINX
php-fpm$php -y /tmp/fpm.conf &
exec nginx -c /tmp/nginx.conf -g 'daemon off;'
" >/dev/null
    echo "$name on http://<worktree folder>.localhost:$(port)"
    ;;
  url) echo "http://$(basename "$checkout" | tr '[:upper:]' '[:lower:]').localhost:$(port)" ;;
  down) docker rm -f -v "$name" >/dev/null ;;
  *) echo "$usage" >&2; exit 1 ;;
esac
