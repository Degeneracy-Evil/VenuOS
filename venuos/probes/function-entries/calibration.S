/* SPDX-License-Identifier: Apache-2.0 */
/* Real QEMU calibration: 10,000 outer calls, two direct and one nested leaf. */
.section .text
.global _start, count_begin, count_end, test_outer, test_nested, test_leaf
.type _start, @function
_start:
    .option norvc
    .option norelax
    la sp, test_stack_end
count_begin:
    addi zero, zero, 0x5a1
    li s0, 10000
1:
    call test_outer
    addi s0, s0, -1
    bnez s0, 1b
count_end:
    addi zero, zero, 0x5a2
    li t0, 0x100000
    li t1, 0x5555
    sw t1, 0(t0)
2:  j 2b
.size _start, .-_start
.type test_outer, @function
test_outer:
    addi sp, sp, -16
    sd ra, 8(sp)
    call test_leaf
    call test_leaf
    call test_nested
    ld ra, 8(sp)
    addi sp, sp, 16
    ret
.size test_outer, .-test_outer
.type test_nested, @function
test_nested:
    addi sp, sp, -16
    sd ra, 8(sp)
    call test_leaf
    ld ra, 8(sp)
    addi sp, sp, 16
    ret
.size test_nested, .-test_nested
.type test_leaf, @function
test_leaf:
    ret
.size test_leaf, .-test_leaf
.section .bss
.balign 16
test_stack:
    .skip 4096
test_stack_end:
