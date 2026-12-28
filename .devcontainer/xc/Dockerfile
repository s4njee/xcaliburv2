# What xc's checks need, in the versions that CI uses (DEV-4). See xc/CONTRIBUTING.md.
#
#   docker build -f .devcontainer/xc/Dockerfile -t xc-dev .
FROM ubuntu:24.04

# The list in .github/workflows/ci.yml for xc, and what a runner has already.
RUN apt-get update && apt-get install -y --no-install-recommends \
        acl build-essential ca-certificates curl git libssl-dev libsqlite3-dev openssh-client \
        pkg-config rustup sudo systemd unzip zip \
        libacl1-dev libb2-dev libbz2-dev liblz4-dev liblzma-dev libxml2-dev libzstd-dev zlib1g-dev \
        b3sum bzip2 dbus gnome-keyring groff-base gzip lz4 lzip lzop minisign mtree-netbsd ncompress \
        pigz python3 tar xz-utils zstd \
    && rm -rf /var/lib/apt/lists/*

COPY scripts/fetch.sh scripts/install-tool.sh /opt/scripts/
RUN for tool in libarchive gnutar bzip3; do /opt/scripts/install-tool.sh "$tool" "/opt/$tool" || exit 1; done
RUN for tool in 7zip age rage nextest just; do /opt/scripts/install-tool.sh "$tool" /opt/tools || exit 1; done

# With less to debug with, linking takes less memory.
ENV PATH=/opt/gnutar/bin:/opt/libarchive/bin:/opt/bzip3/bin:/opt/tools/bin:/home/ubuntu/.cargo/bin:$PATH \
    PKG_CONFIG_PATH=/opt/libarchive/lib/pkgconfig:/opt/bzip3/lib/pkgconfig \
    LIBRARY_PATH=/opt/libarchive/lib:/opt/bzip3/lib \
    LD_LIBRARY_PATH=/opt/libarchive/lib:/opt/bzip3/lib \
    LANG=C.UTF-8 \
    CARGO_TARGET_DIR=/home/ubuntu/target \
    CARGO_INCREMENTAL=0 \
    CARGO_PROFILE_DEV_DEBUG=line-tables-only

# Not root: some tests check that a file can't be read.
USER ubuntu
WORKDIR /home/ubuntu/toolchain
COPY rust-toolchain.toml ./
# `show` installs what the file names.
RUN rustup show && cargo --version && mkdir -p /home/ubuntu/target /home/ubuntu/.cargo/registry
WORKDIR /home/ubuntu
