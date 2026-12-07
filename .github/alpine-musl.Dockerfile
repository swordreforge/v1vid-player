# Alpine 3.24 ships rust 1.96, which satisfies the codec crates' 1.95 floor.
# Do not switch this to rustup: the static musl rustup toolchain cannot dlopen
# libclang, and pipewire-sys/libspa-sys use bindgen. Alpine's apk rust and
# cargo are dynamically linked, so bindgen's build script works.
FROM alpine:3.24

RUN apk add --no-cache \
      rust cargo build-base pkgconf \
      pipewire-dev alsa-lib-dev \
      wayland-dev libxkbcommon-dev \
      clang21-libclang

# libclang.so.21 lives here and bindgen only searches a few defaults.
ENV LIBCLANG_PATH=/usr/lib
