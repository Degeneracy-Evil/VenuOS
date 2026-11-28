/* SPDX-License-Identifier: Apache-2.0 */
.section .text
.global _start
_start:
#if defined(__riscv)
    .option norvc
    addi zero, zero, MARKER
    li a0, 0
    li a7, 93
    ecall
#elif defined(__loongarch64)
    ori $zero, $zero, MARKER
    li.d $a0, 0
    li.d $a7, 93
    syscall 0
#else
#error Unsupported diagnostic target
#endif
