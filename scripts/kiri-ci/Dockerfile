FROM rust:1.100.1-alpine@sha256:2f8c15e04967a212aa08ed42123f793030e0db65b3d5da840b54cc48ef4bd51b
# Pin Zig 0.14.1 in the image so cross_posix/gnu tests run under the
# network-isolated Stable gate instead of trying to download curl/zig at test time.
RUN apk --timeout 60 add --no-cache file git curl tar xz bash perl \
    && curl -fsSL --retry 3 https://ziglang.org/download/0.14.1/zig-x86_64-linux-0.14.1.tar.xz -o /tmp/zig.tar.xz \
    && echo "24aeeec8af16c381934a6cd7d95c807a8cb2cf7df9fa40d359aa884195c4716c  /tmp/zig.tar.xz" | sha256sum -c - \
    && tar -xJf /tmp/zig.tar.xz -C /opt \
    && rm /tmp/zig.tar.xz
ENV PATH="/opt/zig-x86_64-linux-0.14.1:${PATH}" \
    RUSTUP_TOOLCHAIN=1.100.1-x86_64-unknown-linux-musl \
    RUSTUP_AUTO_INSTALL=0
