SHELL := /bin/sh

.NOTPARALLEL:
.PHONY: all kernel-rv kernel-la clean

export CARGO_PROFILE_RELEASE_LTO ?= fat
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS ?= 1
export CARGO_PROFILE_RELEASE_DEBUG ?= 0

RV_TARGET := riscv64gc-unknown-none-elf
LA_TARGET := loongarch64-unknown-none-softfloat

# The icount tree has Minshall support. The older main snapshot used by
# sync_submission.py does not expose this optional feature.
ifneq ($(shell grep '^venuos-loopback-minshall ' os/StarryOS/kernel/Cargo.toml),)
LOOPBACK_FEATURE := starry-kernel/venuos-loopback-minshall,
endif

RV_FEATURES := starry-kernel/venuos-mprotect-fresh-pte,starry-kernel/venuos-vma-transient,starry-kernel/venuos-mprotect-prefault-batch,starry-kernel/venuos-mprotect-exclusive,starry-kernel/venuos-mprotect-unchanged,starry-kernel/venuos-cache-retention-wide,starry-kernel/venuos-heap-prefault,starry-kernel/venuos-mmap-prefault-wide,starry-kernel/venuos-fault-around,starry-kernel/venuos-fault-around-batch,starry-kernel/venuos-fault-around-wide,starry-kernel/venuos-thp-always,starry-kernel/venuos-thp-aligned-tail,$(LOOPBACK_FEATURE)ax-runtime/display,ax-runtime/rtc,ax-driver/serial,ax-driver/nvme,ax-driver/virtio-blk,ax-driver/virtio-net,ax-driver/virtio-gpu,ax-driver/virtio-input,ax-driver/virtio-socket
LA_FEATURES := starry-kernel/venuos-heap-prefault,axplat-dyn/efi,starry-kernel/venuos-fault-around,starry-kernel/venuos-fault-around-batch,starry-kernel/venuos-fault-around-wide,starry-kernel/venuos-thp-always,$(LOOPBACK_FEATURE)ax-driver/nvme,ax-driver/virtio-blk-pci,ax-driver/virtio-net,ax-driver/virtio-gpu,ax-driver/virtio-input,ax-driver/virtio-socket

ifneq ($(shell grep '^virtio-blk-idle-poll ' os/arceos/modules/axruntime/Cargo.toml),)
RV_FEATURES := $(RV_FEATURES),ax-runtime/virtio-blk-idle-poll
LA_FEATURES := $(LA_FEATURES),ax-runtime/virtio-blk-idle-poll
endif

CARGO_FLAGS := --ignore-rust-version --locked --release -p starryos --bin starryos -Z build-std=core,alloc

all: kernel-rv kernel-la

.cargo/config.toml: submission/cargo-config.toml
	mkdir -p .cargo
	cp submission/cargo-config.toml .cargo/config.toml

# Build the freestanding guest helper with the same Rust toolchain. Override
# the kernel's linker script/PIE flags for the standalone Linux ELF.
RUNNER_FLAGS := --manifest-path submission/ltp-runner/Cargo.toml --target-dir target/ltp-runner --locked --release -Z build-std=core
RUNNER_RUSTFLAGS := -Crelocation-model=static -Clink-arg=--no-relax

kernel-rv: .cargo/config.toml
	RUSTFLAGS="$(RUNNER_RUSTFLAGS)" cargo build $(RUNNER_FLAGS) --target scripts/targets/bare/$(RV_TARGET).json
	VENUOS_LTP_RUNNER="$(CURDIR)/target/ltp-runner/$(RV_TARGET)/release/ltp-runner" AX_ARCH=riscv64 AX_TARGET=$(RV_TARGET) AX_LOG=warn cargo build $(CARGO_FLAGS) --target scripts/targets/bare/$(RV_TARGET).json --features "$(RV_FEATURES)"
	cp target/$(RV_TARGET)/release/starryos kernel-rv
	python3 submission/patch-elf.py kernel-rv

kernel-la: .cargo/config.toml
	RUSTFLAGS="$(RUNNER_RUSTFLAGS)" cargo build $(RUNNER_FLAGS) --target scripts/targets/bare/$(LA_TARGET).json
	VENUOS_LTP_RUNNER="$(CURDIR)/target/ltp-runner/$(LA_TARGET)/release/ltp-runner" AX_ARCH=loongarch64 AX_TARGET=$(LA_TARGET) AX_LOG=warn cargo build $(CARGO_FLAGS) --target scripts/targets/bare/$(LA_TARGET).json --features "$(LA_FEATURES)"
	cp target/$(LA_TARGET)/release/starryos kernel-la
	python3 submission/patch-elf.py kernel-la

clean:
	rm -f kernel-rv kernel-la
