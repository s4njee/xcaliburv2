#!/bin/sh
# Run the storage tests, and a backup with a restore, against servers in containers: azure, google,
# swift, webdav, and rclone with a directory. Arguments choose some of them. Nothing here is a
# secret: the servers are only for this run and only for this computer. Needs docker, curl and, for
# rclone, rclone.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
name=xxbackup-cloud-$$
work=$(mktemp -d)
trap 'docker rm -f "$name" >/dev/null 2>&1 || true; rm -rf "$work"' 0
trap 'exit 1' HUP INT TERM
cd "$root"
[ $# -gt 0 ] || set -- azure google swift webdav rclone

# Start a server, and set $port to where its port $1 is.
start() {
    inside=$1
    shift
    docker rm -f "$name" >/dev/null 2>&1 || true
    docker run -d --name "$name" -p "127.0.0.1::$inside" "$@" >/dev/null
    port=$(docker port "$name" "$inside/tcp" | sed -n '1s/.*://p')
}
# Wait until a server gives any answer.
answers() {
    for _ in $(seq 150); do
        curl -s -o /dev/null "$1" && return
        sleep 0.2
    done
    docker logs "$name" >&2
    exit 1
}
conforms() {
    echo "== $1"
    XXB_TEST_CLOUD="$1/conformance" \
        cargo test --locked -q -p xb-store --test backend cloud_backend_conforms -- --ignored --exact
    XXB_TEST_REPO="$1/some/repository" \
        cargo test --locked -q -p xxbackup --test local a_backup_goes_to_a_server_and_comes_back -- --ignored --exact
}
# The same for addresses with settings.
conforms_with() {
    echo "== $1$2"
    XXB_TEST_CLOUD="$1/conformance$2" \
        cargo test --locked -q -p xb-store --test backend cloud_backend_conforms -- --ignored --exact
    XXB_TEST_REPO="$1/some/repository$2" \
        cargo test --locked -q -p xxbackup --test local a_backup_goes_to_a_server_and_comes_back -- --ignored --exact
}

for service in "$@"; do
    case $service in
    azure)
        # Azurite has this account, and Microsoft publishes its key.
        account=devstoreaccount1
        key='Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw=='
        start 10000 mcr.microsoft.com/azure-storage/azurite azurite-blob --blobHost 0.0.0.0 --skipApiVersionCheck
        answers "http://127.0.0.1:$port/"
        docker exec -i -e "KEY=$key" "$name" node - <<'NODE'
const date = new Date().toUTCString();
const text = 'PUT\n\n\n\n\n\n\n\n\n\n\n\nx-ms-date:' + date + '\nx-ms-version:2021-12-02\n' +
    '/devstoreaccount1/devstoreaccount1/backups\nrestype:container';
const mac = require('crypto').createHmac('sha256', Buffer.from(process.env.KEY, 'base64')).update(text);
fetch('http://127.0.0.1:10000/devstoreaccount1/backups?restype=container', {
    method: 'PUT',
    headers: {
        'x-ms-date': date,
        'x-ms-version': '2021-12-02',
        Authorization: 'SharedKey devstoreaccount1:' + mac.digest('base64'),
    },
}).then(async (answer) => {
    if (answer.status !== 201) {
        console.error(answer.status, await answer.text());
        process.exit(1);
    }
});
NODE
        AZURE_STORAGE_ACCOUNT_KEY=$key conforms_with "azure://$account/backups" \
            "?endpoint=http://127.0.0.1:$port/$account"
        AZURE_STORAGE_ACCOUNT_KEY=$key \
            XXB_TEST_COLD="azure://$account/backups/cold?endpoint=http://127.0.0.1:$port/$account&class=Archive" \
            cargo test --locked -q -p xb-store --test backend azure_archives_parts -- --ignored
        ;;
    google)
        start 4443 fsouza/fake-gcs-server -scheme http
        answers "http://127.0.0.1:$port/storage/v1/b"
        curl -fsS -o /dev/null -H 'Content-Type: application/json' -d '{"name": "backups"}' \
            "http://127.0.0.1:$port/storage/v1/b?project=test"
        CLOUDSDK_AUTH_ACCESS_TOKEN=any conforms_with gs://backups "?endpoint=http://127.0.0.1:$port"
        ;;
    swift)
        # It is only there for x86-64.
        start 8080 --platform linux/amd64 openstackswift/saio
        answers "http://127.0.0.1:$port/healthcheck"
        # The account of the test server.
        for _ in $(seq 100); do
            curl -sS -D "$work/head" -o /dev/null -H 'X-Auth-User: test:tester' -H 'X-Auth-Key: testing' \
                "http://127.0.0.1:$port/auth/v1.0" || true
            grep -qi '^x-auth-token' "$work/head" && break
            sleep 0.2
        done
        token=$(tr -d '\r' < "$work/head" | sed -n 's/^x-auth-token: //Ip')
        url=http://127.0.0.1:$port/v1/AUTH_test
        curl -fsS -X PUT -H "X-Auth-Token: $token" "$url/backups"
        OS_STORAGE_URL=$url OS_AUTH_TOKEN=$token conforms swift://backups
        ;;
    webdav)
        docker build -q -t xxbackup-webdav - >/dev/null <<'DOCKER'
FROM httpd:2.4
RUN mkdir -p /dav /locks && chown www-data /dav /locks && htpasswd -bc /users me a-password \
    && printf '%s\n' 'LoadModule dav_module modules/mod_dav.so' 'LoadModule dav_fs_module modules/mod_dav_fs.so' \
        'LoadModule dav_lock_module modules/mod_dav_lock.so' 'DavLockDB /locks/db' 'Alias /files /dav' \
        '<Directory /dav>' 'Dav On' 'AuthType Basic' 'AuthName x' 'AuthUserFile /users' 'Require valid-user' \
        '</Directory>' >> conf/httpd.conf
DOCKER
        start 80 xxbackup-webdav
        answers "http://127.0.0.1:$port/"
        XXB_WEBDAV_USER=me XXB_WEBDAV_PASSWORD=a-password conforms "webdav+http://127.0.0.1:$port/files"
        ;;
    rclone)
        mkdir "$work/disk"
        RCLONE_CONFIG_DISK_TYPE=alias RCLONE_CONFIG_DISK_REMOTE="$work/disk" conforms rclone://disk
        left=$(find "$work/disk" -name '.pending-*')
        [ -z "$left" ] || { echo "unfinished files stay: $left" >&2; exit 1; }
        ;;
    *)
        echo "there is no test for $service" >&2
        exit 1
        ;;
    esac
done
