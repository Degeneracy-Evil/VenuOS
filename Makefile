SHELL := /bin/sh

.NOTPARALLEL:
.PHONY: all kernel-rv kernel-la clean

export CARGO_PROFILE_RELEASE_LTO ?= false
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS ?= 16
export CARGO_PROFILE_RELEASE_DEBUG ?= 0

RV_TARGET := riscv64gc-unknown-none-elf
LA_TARGET := loongarch64-unknown-none-softfloat

RV_FEATURES := starry-kernel/venuos-mprotect-fresh-pte,starry-kernel/venuos-vma-transient,starry-kernel/venuos-mprotect-prefault-batch,starry-kernel/venuos-mprotect-exclusive,starry-kernel/venuos-mprotect-unchanged,starry-kernel/venuos-cache-retention-wide,starry-kernel/venuos-heap-prefault,starry-kernel/venuos-mmap-prefault-wide,starry-kernel/venuos-fault-around,starry-kernel/venuos-fault-around-batch,starry-kernel/venuos-fault-around-wide,starry-kernel/venuos-thp-always,starry-kernel/venuos-thp-aligned-tail,starry-kernel/venuos-loopback-minshall,ax-runtime/display,ax-runtime/rtc,ax-driver/serial,ax-driver/nvme,ax-driver/virtio-blk,ax-driver/virtio-net,ax-driver/virtio-gpu,ax-driver/virtio-input,ax-driver/virtio-socket
LA_FEATURES := starry-kernel/venuos-heap-prefault,axplat-dyn/efi,starry-kernel/venuos-fault-around,starry-kernel/venuos-fault-around-batch,starry-kernel/venuos-fault-around-wide,starry-kernel/venuos-thp-always,starry-kernel/venuos-loopback-minshall,ax-driver/nvme,ax-driver/virtio-blk-pci,ax-driver/virtio-net,ax-driver/virtio-gpu,ax-driver/virtio-input,ax-driver/virtio-socket

CARGO_FLAGS := --ignore-rust-version --locked --release -p starryos --bin starryos -Z build-std=core,alloc

all: kernel-rv kernel-la

.cargo/config.toml: submission/cargo-config.toml
	mkdir -p .cargo
	cp submission/cargo-config.toml .cargo/config.toml

kernel-rv: .cargo/config.toml
	AX_ARCH=riscv64 AX_TARGET=$(RV_TARGET) AX_LOG=warn cargo build $(CARGO_FLAGS) --target scripts/targets/bare/$(RV_TARGET).json --features "$(RV_FEATURES)"
	cp target/$(RV_TARGET)/release/starryos kernel-rv
	python3 submission/patch-elf.py kernel-rv

kernel-la: .cargo/config.toml
	AX_ARCH=loongarch64 AX_TARGET=$(LA_TARGET) AX_LOG=warn cargo build $(CARGO_FLAGS) --target scripts/targets/bare/$(LA_TARGET).json --features "$(LA_FEATURES)"
	cp target/$(LA_TARGET)/release/starryos kernel-la
	python3 submission/patch-elf.py kernel-la

clean:
	rm -f kernel-rv kernel-la
