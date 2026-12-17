SHELL := /bin/sh

# Build the two ELF kernels required by the competition submission.
# The evaluator strips hidden files, so submission/cargo-config.toml is the
# visible copy of the repository's .cargo/config.toml and is restored here.
.NOTPARALLEL:
.PHONY: all kernel-rv kernel-la clean

all: kernel-rv kernel-la

.cargo/config.toml: submission/cargo-config.toml
	mkdir -p .cargo
	cp submission/cargo-config.toml .cargo/config.toml

kernel-rv: .cargo/config.toml
	cargo xtask starry build --config venuos/configs/build-riscv64-qemu-mprotect-fresh-pte.toml
	cp target/riscv64gc-unknown-none-elf/release/starryos kernel-rv

kernel-la: .cargo/config.toml
	cargo xtask starry build --config venuos/configs/build-loongarch64-qemu-heap-prefault.toml
	cp target/loongarch64-unknown-none-softfloat/release/starryos kernel-la

clean:
	rm -f kernel-rv kernel-la
