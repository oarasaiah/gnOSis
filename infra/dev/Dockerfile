FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive
ENV RUSTUP_HOME=/opt/rustup
ENV CARGO_HOME=/opt/cargo
ENV PATH="/opt/cargo/bin:${PATH}"

RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    git \
    curl \
    ca-certificates \
    pkg-config \
    cmake \
    ninja-build \
    clang \
    lld \
    libclang-dev \
    gcc-aarch64-linux-gnu \
    g++-aarch64-linux-gnu \
    libc6-dev-arm64-cross \
    binutils-aarch64-linux-gnu \
    qemu-system-aarch64 \
    qemu-utils \
    qemu-efi-aarch64 \
    qemu-user-static \
    device-tree-compiler \
    p7zip-full \
    sqlite3 \
    libsqlite3-dev \
    protobuf-compiler \
    f3 \
    squashfs-tools \
    dosfstools \
    mtools \
    e2fsprogs \
    parted \
    zstd \
    xz-utils \
    python3 \
    python3-venv \
    jq \
    file \
    libjpeg-turbo-progs \
    fonts-dejavu-core \
    && rm -rf /var/lib/apt/lists/*

RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- \
    -y --profile minimal --default-toolchain 1.99.0 --no-modify-path \
    && rustup component add rustfmt clippy \
    && rustup target add aarch64-unknown-linux-gnu \
    && chmod -R a+rX /opt/rustup /opt/cargo

WORKDIR /workspace/repo
