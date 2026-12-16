#!/usr/bin/env bash
set -euo pipefail

target="${1:?usage: bench/fixture.sh <new directory> [scale, 1 = 150k products]}"
scale="${2:-1}"
image="lazy-tree-bench/shop:dump"
mysql_image="mirror.gcr.io/library/mysql:8.0"
loader_image="mydumper/mydumper:latest"
id="lt-fixture-$$"

[ ! -e "$target" ] || { echo "$target already exists" >&2; exit 1; }
work="$(mktemp -d)"
cleanup() {
  docker rm -f -v "$id-db" >/dev/null 2>&1 || true
  docker network rm "$id" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

docker network create "$id" >/dev/null
docker run -d --name "$id-db" --network "$id" -e MYSQL_ROOT_PASSWORD=root -e MYSQL_DATABASE=app "$mysql_image" \
  --skip-log-bin --innodb-flush-log-at-trx-commit=0 --innodb-buffer-pool-size=1G --innodb-redo-log-capacity=1G >/dev/null
until docker exec "$id-db" mysql -h127.0.0.1 -uroot -proot -e 'SELECT 1' >/dev/null 2>&1; do sleep 0.5; done

rows() { echo $(($1 * scale)); }
cat > "$work/data.sql" <<SQL
SET SESSION cte_max_recursion_depth = 10000000;
SET SESSION rand_seed1 = 1, rand_seed2 = 2;
CREATE TABLE n (i INT PRIMARY KEY);
INSERT INTO n WITH RECURSIVE s(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM s WHERE i < $(rows 3000000)) SELECT i FROM s;
CREATE TABLE product (id INT PRIMARY KEY, name VARCHAR(120), description TEXT, price DECIMAL(10,2), KEY (price));
INSERT INTO product SELECT i, CONCAT('Product ', i), REPEAT(MD5(i), 12), MOD(i * 37, 90000) / 100 FROM n WHERE i <= $(rows 150000);
CREATE TABLE customer (id INT PRIMARY KEY, email VARCHAR(120), name VARCHAR(120), KEY (email));
INSERT INTO customer SELECT i, CONCAT('user', i, '@example.com'), CONCAT('Customer ', MD5(i)) FROM n WHERE i <= $(rows 300000);
CREATE TABLE \`order\` (id INT PRIMARY KEY, customer_id INT, created_at DATETIME, total DECIMAL(10,2), KEY (customer_id));
INSERT INTO \`order\` SELECT i, 1 + MOD(i * 7, $(rows 300000)), '2026-01-01' + INTERVAL MOD(i, 300) DAY, MOD(i * 13, 50000) / 100 FROM n WHERE i <= $(rows 1000000);
CREATE TABLE order_line (id INT PRIMARY KEY, order_id INT, product_id INT, quantity INT, label VARCHAR(120), KEY (order_id));
INSERT INTO order_line SELECT i, 1 + MOD(i, $(rows 1000000)), 1 + MOD(i * 11, $(rows 150000)), 1 + MOD(i, 5), MD5(i) FROM n;
CREATE TABLE cart (token CHAR(32) PRIMARY KEY, payload TEXT);
INSERT INTO cart SELECT MD5(i), REPEAT(MD5(i + 1), 20) FROM n WHERE i <= $(rows 200000);
CREATE TABLE log_entry (id INT PRIMARY KEY, message VARCHAR(255), created_at DATETIME);
INSERT INTO log_entry SELECT i, CONCAT('event ', MD5(i), MD5(i + 1)), '2026-01-01' + INTERVAL MOD(i, 300) DAY FROM n WHERE i <= $(rows 1500000);
DROP TABLE n;
SQL
docker exec -i "$id-db" mysql -uroot -proot app < "$work/data.sql" 2>/dev/null

docker run --name "$id-dump" --network "$id" "$loader_image" \
  mydumper -h "$id-db" -u root -p root -B app -o /dump --compress --threads 4 --rows 250000 -v 1 >/dev/null 2>&1
mkdir "$work/image"
docker cp "$id-dump:/dump" "$work/image/dump" >/dev/null
docker rm -v "$id-dump" >/dev/null
printf 'FROM busybox:stable\nCOPY dump /database/dump\nVOLUME /database\n' > "$work/image/Dockerfile"
docker build -q -t "$image" "$work/image" >/dev/null

mkdir -p "$target/ltbench/.ddev"
cd "$target/ltbench"
printf 'name: ltbench\ntype: php\ndatabase:\n  type: mysql\n  version: "8.0"\n' > .ddev/config.yaml
cat > .lazy-tree.toml <<TOML
[db]
mode = "image"

[image]
source = "$image"
schema_only = ["order*", "cart", "log_entry"]
spare = true
TOML
git init -q
git add -A
git -c user.email=bench@example.com -c user.name=bench commit -qm fixture
echo "dump image: $image ($(docker image inspect --format '{{.Size}}' "$image") bytes)"
echo "project:    $target/ltbench"
