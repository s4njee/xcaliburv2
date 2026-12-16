ARG DEBIAN_RELEASE=bookworm
FROM debian:${DEBIAN_RELEASE}
ARG DEBIAN_RELEASE
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential cmake ninja-build libzstd-dev libxxhash-dev libicu-dev python3 rsync \
    openssh-server openssh-client procps iproute2 ca-certificates sudo zsh mandoc \
    && if [ "$DEBIAN_RELEASE" = trixie ]; then \
        printf '%s\n' 'deb http://deb.debian.org/debian trixie-backports main' > /etc/apt/sources.list.d/trixie-backports.list \
        && apt-get update \
        && apt-get install -y --no-install-recommends -t trixie-backports openssh-server openssh-client; \
    fi \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /work
COPY CMakeLists.txt ./
COPY src ./src
COPY tests ./tests
COPY tools ./tools
COPY completions ./completions
RUN cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release \
    && cmake --build build && cp build/xs /usr/local/bin/xs \
    && c++ -std=c++20 -shared -fPIC tests/fault_io.cpp -ldl -o build/fault_io.so
RUN mkdir -p /run/sshd /root/.ssh && ssh-keygen -A \
    && printf '\nPermitRootLogin prohibit-password\nPasswordAuthentication no\n' >> /etc/ssh/sshd_config
CMD ["sleep", "infinity"]
