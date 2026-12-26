#!/bin/sh
# Run the storage tests against an S3 server in a container. The keys are made up for each run.
# Needs docker, curl and jq.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
# Versity Gateway keeps objects as files. MinIO is archived and its images are gone.
image=${XXB_S3_IMAGE:-ghcr.io/versity/versitygw:v1.12.0}
name=xxbackup-s3-$$
key=test$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')
secret=$(od -An -N20 -tx1 /dev/urandom | tr -d ' \n')
work=$(mktemp -d)
trap 'docker rm -f "$name" >/dev/null 2>&1 || true; rm -rf "$work"' 0
trap 'exit 1' HUP INT TERM
# A directory in the root folder is a bucket.
ROOT_ACCESS_KEY=$key ROOT_SECRET_KEY=$secret docker run -d --name "$name" -p 127.0.0.1::7070 \
    -e ROOT_ACCESS_KEY -e ROOT_SECRET_KEY --entrypoint sh "$image" \
    -c 'mkdir -p /data/xxbackup /data/roles /sidecar /versions /iam && exec "$0" "$@"' \
    versitygw --port :7070 --health /health --iam-dir /iam posix --sidecar /sidecar --versioning-dir /versions /data >/dev/null
port=$(docker port "$name" 7070/tcp | sed -n '1s/.*://p')
ready=
for _ in $(seq 50); do
    curl -fs "http://127.0.0.1:$port/health" >/dev/null && ready=1 && break
    sleep 0.2
done
[ -n "$ready" ] || { docker logs "$name" >&2; exit 1; }
# Object Lock can only be turned on when a bucket is made. The key stays out of the arguments.
printf 'user = "%s:%s"\n' "$key" "$secret" | curl -fsS -K - --aws-sigv4 aws:amz:us-east-1:s3 \
    -X PUT -H 'x-amz-bucket-object-lock-enabled: true' "http://127.0.0.1:$port/locked"
cd "$root"
export AWS_ACCESS_KEY_ID="$key" AWS_SECRET_ACCESS_KEY="$secret" AWS_EC2_METADATA_DISABLED=true
settings="?endpoint=http://127.0.0.1:$port"
XXB_TEST_S3="s3://xxbackup/conformance$settings" \
    cargo test --locked -p xb-store --test backend s3_backend_conforms -- --ignored --exact
XXB_TEST_REPO="s3://xxbackup/some/repository$settings" \
    cargo test --locked -p xxbackup --test local a_backup_goes_to_a_server_and_comes_back -- --ignored --exact
XXB_TEST_S3_LOCK="s3://locked/conformance$settings" \
    cargo test --locked -p xb-store --test backend locked_objects_stay_in_s3 -- --ignored --exact
XXB_TEST_LOCKED="s3://locked/repository$settings" XXB_TEST_UNLOCKED="s3://xxbackup/no-lock$settings" \
    cargo test --locked -p xxbackup --test local a_locked_repository_keeps_what_is_deleted -- --ignored --exact
XXB_TEST_CREATE="s3://locked/made$settings" \
    cargo test --locked -p xxbackupd --test daemon a_repository_with_locked_objects_is_made_in_s3 -- --ignored --exact

# SEC-5: the policy of each role allows just that role. The server wants them as the policy of the
# bucket, so each one gets its user as the principal. It does not know s3:ObjectCreationOperation,
# with which AWS tells the start and the parts of a large upload from its end, and refuses these
# without the header that they cannot have. So large files are tested without the ban on replacing.
xxbackup() {
    cargo run --locked -q -p xxbackup -- --cache-dir "$work/cache" "$@"
}
as() {
    user=$1
    shift
    (
        [ "$user" = root ] || export AWS_ACCESS_KEY_ID="$user" AWS_SECRET_ACCESS_KEY="$secret-$user"
        "$@"
    )
}
# The status of a request, with the answer in $work/answer.
request() {
    user=$1
    shift
    [ "$user" = root ] && login="$key:$secret" || login="$user:$secret-$user"
    printf 'user = "%s"\n' "$login" | curl -sS -K - --aws-sigv4 aws:amz:us-east-1:s3 \
        -o "$work/answer" -w '%{http_code}' "$@"
}
expect() {
    wanted=$1
    shift
    got=$(request "$@")
    [ "$got" = "$wanted" ] || { echo "$got, not $wanted: $*" >&2; cat "$work/answer" >&2; exit 1; }
}
refused() {
    user=$1
    shift
    if as "$user" xxbackup "$@" >"$work/out" 2>&1; then
        echo "$user may do this: $*" >&2
        exit 1
    fi
    grep -i "denied" "$work/out"
}
bucket="http://127.0.0.1:$port/roles"
export XXB_REPO="s3://roles/some/where$settings"
for user in backup maintenance auditor; do
    ADMIN_ACCESS_KEY="$key" ADMIN_SECRET_KEY="$secret" SECRET="$secret-$user" \
        docker exec -e ADMIN_ACCESS_KEY -e ADMIN_SECRET_KEY -e SECRET "$name" sh -c \
        'versitygw admin --endpoint-url http://127.0.0.1:7070 create-user -a "$0" -s "$SECRET" -r user' "$user"
    xxbackup role print "$user" > "$work/$user.json"
    jq --arg user "$user" '.Statement[] += {Principal: $user}' "$work/$user.json" > "$work/$user.policy"
done
jq -s '{Version: .[0].Version, Statement: map(.Statement) | add}' "$work"/*.policy > "$work/all"
jq '.Statement |= map(del(.Sid, .Condition.Bool))' "$work/all" > "$work/small"
jq '.Statement |= map(select(.Sid != "NeverReplace") | del(.Sid))' "$work/all" > "$work/large"
expect 204 root -X PUT --data-binary "@$work/large" "$bucket?policy"

xxbackup init --encryption off
expect 200 root -X PUT --data-binary other "$bucket/elsewhere"
head -c 20000000 /dev/urandom > "$work/file"
as backup xxbackup backup "$work/file"
expect 204 root -X PUT --data-binary "@$work/small" "$bucket?policy"
as backup xxbackup backup scripts
as backup xxbackup backup scripts
as backup xxbackup check --read-data
refused backup forget --keep-last 1
config="$bucket/some/where/config.json"
expect 403 backup -X PUT --data-binary other "$config"
expect 412 backup -X PUT -H 'If-None-Match: *' --data-binary other "$config"
expect 403 backup -X DELETE "$config"
expect 403 backup -X PUT -H 'If-None-Match: *' --data-binary x "$bucket/some/where/pending-deletes/x.json"
for user in backup maintenance auditor; do
    expect 403 "$user" "$bucket/elsewhere"
    expect 403 "$user" "$bucket?list-type=2&prefix="
    expect 403 "$user" -X PUT -H 'If-None-Match: *' --data-binary x "$bucket/new"
done

as auditor xxbackup check --read-data --no-lock
as auditor xxbackup restore latest --no-lock --target "$work/restored"
diff -r scripts "$work/restored$root/scripts"
refused auditor backup scripts
expect 403 auditor -X PUT -H 'If-None-Match: *' --data-binary x "$bucket/some/where/locks/x.json"
expect 403 auditor -X DELETE "$config"
expect 200 auditor "$config"

as maintenance xxbackup forget --keep-last 1 --prune --grace 0s
expect 403 maintenance -X PUT --data-binary other "$config"
as backup xxbackup check --read-data
