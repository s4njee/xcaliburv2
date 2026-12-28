#!/bin/sh
# Test the recipes for applications (backup --app) with real servers in containers of this test.
# Each is filled, backed up while somebody writes to it, and restored into a new server, where the
# checksum of its tables has to be the same. XXBACKUP is the program to test. Without it one is
# built. ENGINE is docker (default) or podman. Needs the network for the images.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
engine=${ENGINE:-docker}
program=${XXBACKUP:-}
if [ -z "$program" ]; then
    (cd "$root" && cargo build --locked -p xxbackup)
    program=${CARGO_TARGET_DIR:-$root/../../target}/debug/xxbackup
fi
work=$(mktemp -d)
me=xxbackup-apps-$$
writer=
cleanup() {
    [ -z "$writer" ] || kill "$writer" 2>/dev/null || true
    for name in one two; do "$engine" rm -f -v "$me-$name" >/dev/null 2>&1 || true; done
    rm -rf "$work"
}
trap cleanup 0
trap 'exit 1' HUP INT TERM
fail() { echo "FAILED: $*" >&2; exit 1; }
same() { [ "$1" = "$2" ] || fail "$3: '$1' and '$2'"; [ -n "$1" ] || fail "$3: nothing"; }
until_ready() {
    tries=0
    until "$@" >/dev/null 2>&1; do
        tries=$((tries + 1))
        [ $tries -lt 120 ] || fail "no answer to: $*"
        sleep 1
    done
}
remove() {
    for name in "$@"; do "$engine" rm -f -v "$me-$name" >/dev/null; done
}
export XXB_REPO="$work/repo" XXB_CACHE_DIR="$work/cache"
"$program" init --encryption off -q
app="engine=$engine,container=$me-one,name=app"

postgres() { # IMAGE
    echo "== PostgreSQL: $1"
    for name in one two; do
        "$engine" run -d --name "$me-$name" -e POSTGRES_USER=boss -e POSTGRES_PASSWORD=x-secret "$1" >/dev/null
    done
    # The first server of an image only prepares the data. It does not listen on TCP.
    for name in one two; do until_ready "$engine" exec "$me-$name" pg_isready -h 127.0.0.1 -U boss; done
    sql() { "$engine" exec -i "$me-$1" psql -XAtq -v ON_ERROR_STOP=1 -U boss -d "$2"; }
    odd="odd 'name' = \\x/y"
    sql one postgres <<SQL
CREATE ROLE reader LOGIN PASSWORD 'y-secret';
CREATE DATABASE shop;
CREATE DATABASE "$odd";
SQL
    sql one shop <<SQL
CREATE TABLE goods(id serial PRIMARY KEY, name text, data bytea);
INSERT INTO goods(name, data) SELECT md5(i::text), sha256(i::text::bytea) FROM generate_series(1, 200000) i;
CREATE TABLE pair(a int, b int); INSERT INTO pair VALUES (0, 0);
GRANT SELECT ON goods TO reader;
SQL
    # The name with its quotes cannot go through the shell twice, so by way of a file.
    echo "CREATE TABLE t(x text); INSERT INTO t VALUES ('here');" | sql one "dbname='odd \\'name\\' = \\\\x/y'"
    (i=0; while :; do i=$((i + 1)); echo "BEGIN; UPDATE pair SET a = $i; UPDATE pair SET b = $i; COMMIT;"; done | sql one shop 2>/dev/null) &
    writer=$!
    "$program" backup --app "postgres,$app" -q
    kill "$writer"; wait "$writer" 2>/dev/null || true; writer=
    "$program" ls -R latest
    dumped=/xxbackup-apps/app
    "$program" dump latest "$dumped/globals.sql" >"$work/globals.sql"
    # The role that the image has made is there already.
    grep -v ' ROLE boss\b' "$work/globals.sql" | sql two postgres
    for file in shop.dump "odd 'name' = \\x%2Fy.dump"; do
        "$program" dump latest "$dumped/$file" |
            "$engine" exec -i "$me-two" pg_restore -U boss --create --exit-on-error -d postgres
    done
    sum="SELECT count(*), md5(string_agg(g::text, ',' ORDER BY id)) FROM goods g"
    same "$(echo "$sum" | sql one shop)" "$(echo "$sum" | sql two shop)" "the table goods"
    same t "$(echo 'SELECT a = b FROM pair' | sql two shop)" "the table pair"
    same here "$(echo 'SELECT x FROM t' | sql two "dbname='odd \\'name\\' = \\\\x/y'")" "the odd database"
    rights="SELECT has_table_privilege('reader', 'goods', 'select')"
    same t "$(echo "$rights" | sql two shop)" "the rights of a role"
    "$program" backup --app "postgres,$app,db=nowhere" -q 2>"$work/error" && fail "a snapshot without its database"
    grep -q nowhere "$work/error" || fail "no reason: $(cat "$work/error")"
    remove one two
}

mysql() { # IMAGE CLIENT
    echo "== $1"
    client=$2
    for name in one two; do
        "$engine" run -d --name "$me-$name" -e MYSQL_ROOT_PASSWORD=x-secret "$1" >/dev/null
    done
    sql() {
        "$engine" exec -i -e MYSQL_PWD=x-secret "$me-$1" "$client" -uroot --default-character-set=utf8mb4 -N -B
    }
    for name in one two; do
        until_ready "$engine" exec -e MYSQL_PWD=x-secret "$me-$name" "$client" -h127.0.0.1 -uroot -e "SELECT 1"
    done
    sql one <<'SQL'
CREATE DATABASE shop CHARACTER SET utf8mb4;
CREATE DATABASE `odd /ü`;
CREATE TABLE `odd /ü`.t(x TEXT); INSERT INTO `odd /ü`.t VALUES ('here');
USE shop;
CREATE TABLE goods(id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(64), data VARBINARY(64)) ENGINE=InnoDB;
INSERT INTO goods(name, data) VALUES ('Schlüssel 🔑', X'00FF27');
INSERT INTO goods(name, data) SELECT CONCAT(name, id), UNHEX(MD5(id)) FROM goods;
INSERT INTO goods(name, data) SELECT LEFT(MD5(id), 20), UNHEX(MD5(id)) FROM goods;
INSERT INTO goods(name, data) SELECT a.name, UNHEX(MD5(RAND())) FROM goods a, goods b, goods c, goods d, goods e, goods f, goods g;
CREATE TABLE pair(a INT, b INT) ENGINE=InnoDB; INSERT INTO pair VALUES (0, 0);
CREATE PROCEDURE answer() SELECT 42;
CREATE USER reader IDENTIFIED BY 'y-secret';
SQL
    (i=0; while :; do i=$((i + 1)); echo "START TRANSACTION; UPDATE shop.pair SET a = $i; UPDATE shop.pair SET b = $i; COMMIT;"; done | sql one 2>/dev/null) &
    writer=$!
    "$program" backup --app "mysql,$app" -q
    kill "$writer"; wait "$writer" 2>/dev/null || true; writer=
    "$program" ls -R latest
    dumped=/xxbackup-apps/app
    for file in shop.sql 'odd %2Fü.sql'; do "$program" dump latest "$dumped/$file" | sql two; done
    sum="CHECKSUM TABLE shop.goods; SELECT COUNT(*) FROM shop.goods"
    same "$(echo "$sum" | sql one)" "$(echo "$sum" | sql two)" "the table goods"
    same 1 "$(echo 'SELECT a = b FROM shop.pair' | sql two)" "the table pair"
    same here "$(echo 'SELECT x FROM `odd /ü`.t' | sql two)" "the odd database"
    same 42 "$(echo 'CALL shop.answer()' | sql two)" "the procedure"
    "$program" dump latest "$dumped/mysql.sql" | grep reader >/dev/null || fail "the users"
    "$program" backup --app "mysql,$app,db=nowhere" -q 2>"$work/error" && fail "a snapshot without its database"
    grep -q nowhere "$work/error" || fail "no reason: $(cat "$work/error")"
    # An option file in the container instead of the image's variables.
    "$engine" exec "$me-one" sh -c 'umask 077; printf "[client]\nuser=root\npassword=x-secret\n" >/etc/backup.cnf'
    "$program" backup --app "mysql,$app,db=shop,config=/etc/backup.cnf" -q
    remove one two
}

volumes() {
    echo "== volumes of a container"
    "$engine" run -d --name "$me-one" -v /srv/data -v /logs alpine sh -c '
        adduser -D -u 4321 app; cd /srv/data; mkdir -p deep; head -c 5000000 /dev/urandom >deep/file
        ln deep/file link; ln -s deep/file soft; chown -h app deep/file soft; chmod 640 deep/file
        i=0; while :; do i=$((i + 1)); echo $i >a; echo $i >b; echo $i >/logs/last; done' >/dev/null
    until_ready "$engine" exec "$me-one" test -s /logs/last
    "$program" backup --app "container,engine=$engine,container=$me-one,name=app" -q
    same "true false" "$("$engine" inspect --format '{{.State.Running}} {{.State.Paused}}' "$me-one")" "the state"
    "$engine" run -d --name "$me-two" -v /srv/data -v /logs alpine sleep 600 >/dev/null
    for volume in /srv/data /logs; do
        "$program" dump latest "/xxbackup-apps/app$volume" | "$engine" cp - "$me-two:$volume"
    done
    sums='cd /srv/data; sha256sum deep/file link soft; stat -c "%n %a %u %h" deep/file link; readlink soft'
    same "$("$engine" exec "$me-one" sh -c "$sums")" "$("$engine" exec "$me-two" sh -c "$sums")" "the volume"
    # They were written one after the other, so at most one apart in a frozen container.
    "$engine" exec "$me-two" sh -c '
        a=$(cat /srv/data/a) b=$(cat /srv/data/b) last=$(cat /logs/last)
        echo "a $a, b $b, last $last"
        [ $((a - ${b:-$((a - 1))})) -le 1 ] && [ $((${b:-$a} - ${last:-$b})) -le 1 ]' || fail "not one moment"
    remove one two
}

case ${1:-all} in
postgres) postgres postgres:17-alpine ;;
mysql) mysql mysql:8.4 mysql ;;
mariadb) mysql mariadb:11.8 mariadb ;;
volumes) volumes ;;
all)
    postgres postgres:17-alpine
    mysql mysql:8.4 mysql
    mysql mariadb:11.8 mariadb
    volumes
    ;;
*) echo "usage: $0 [postgres|mysql|mariadb|volumes]" >&2; exit 2 ;;
esac
"$program" check --read-data -q
echo "The recipes for applications work with real servers."
