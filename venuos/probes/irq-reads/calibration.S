/* SPDX-License-Identifier: Apache-2.0 */
.section .text
.global _start, count_begin, count_end
_start:
    .option norvc
count_begin:
    addi zero, zero, 0x5a1
    li t1, 10000
1:
    csrr t0, sstatus
    csrci sstatus, 2
    csrw sstatus, zero
    addi t1, t1, -1
    bnez t1, 1b
count_end:
    addi zero, zero, 0x5a2
    li t0, 0x100000
    li t1, 0x5555
    sw t1, 0(t0)
2:  j 2b
