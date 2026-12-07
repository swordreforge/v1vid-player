# RISC-V glibc spike. Ubuntu 22.04 riscv64 is the oldest userland we have
# verified: glibc 2.35, which still runs on Debian 12, Ubuntu 22.04+ and
# openEuler 24.03. Raising the base image raises the glibc floor of the
# artifact, so change it deliberately.
#
# This image only exists to prove the dependency graph builds; the elapsed
# time under QEMU is hours, not minutes. Run it from the manual workflow.
FROM --platform=linux/riscv64 riscv64/ubuntu:22.04

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential pkg-config clang libclang-dev \
      libpipewire-0.3-dev libspa-0.2-dev libasound2-dev \
      libwayland-dev libxkbcommon-dev \
      curl ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# rustup publishes a native riscv64 host toolchain (Tier 2 with host tools),
# so the compiler is not cross-compiled here.
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH

RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | sh -s -- -y --profile minimal --default-toolchain nightly --no-modify-path
