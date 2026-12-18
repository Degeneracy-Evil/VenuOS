SHELL := /bin/sh

# Build the two ELF kernels required by the competition submission.
# The evaluator strips hidden files, so submission/cargo-config.toml is the
# visible copy of the repository .cargo/config.toml and is restored here.
#
# Fat LTO and full debug info are disabled for the submission build to keep
# peak memory and wall-clock time within the grader limits.
.NOTPARALLEL:
.PHONY: all kernel-rv kernel-la clean

export CARGO_PROFILE_RELEASE_LTO ?= false
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS ?= 16
export CARGO_PROFILE_RELEASE_DEBUG ?= 0

all: kernel-rv kernel-la

.cargo/config.toml: submission/cargo-config.toml
	mkdir -p .cargo
	cp submission/cargo-config.toml .cargo/config.toml

kernel-rv: .cargo/config.toml
	cargo xtask starry build --config submission/configs/build-riscv64.toml
	cp target/riscv64gc-unknown-none-elf/release/starryos kernel-rv

kernel-la: .cargo/config.toml
	cargo xtask starry build --config submission/configs/build-loongarch64.toml
	cp target/loongarch64-unknown-none-softfloat/release/starryos kernel-la

clean:
	rm -f kernel-rv kernel-la
