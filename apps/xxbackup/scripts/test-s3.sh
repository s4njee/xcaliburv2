#!/bin/sh
# Run the storage tests against an S3 server in a container. The keys are made up for each run.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
# Versity Gateway keeps objects as files. MinIO is archived and its images are gone.
image=${XXB_S3_IMAGE:-ghcr.io/versity/versitygw:v1.12.0}
name=xxbackup-s3-$$
key=test$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')
secret=$(od -An -N20 -tx1 /dev/urandom | tr -d ' \n')
trap 'docker rm -f "$name" >/dev/null 2>&1 || true' 0
trap 'exit 1' HUP INT TERM
# A directory in the root folder is a bucket.
ROOT_ACCESS_KEY=$key ROOT_SECRET_KEY=$secret docker run -d --name "$name" -p 127.0.0.1::7070 \
    -e ROOT_ACCESS_KEY -e ROOT_SECRET_KEY --entrypoint sh "$image" \
    -c 'mkdir -p /data/xxbackup /sidecar /versions && exec "$0" "$@"' \
    versitygw --port :7070 --health /health posix --sidecar /sidecar --versioning-dir /versions /data >/dev/null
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
