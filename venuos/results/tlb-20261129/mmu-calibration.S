.option norvc
.section .text
.globl _start
_start:
    sfence.vma zero, zero
    csrw satp, zero
.globl marker_begin
marker_begin:
    .word 0x5a100013
    csrr t1, satp
    csrw satp, zero
    li t0, 0x4000
    sfence.vma zero, zero
    sfence.vma t0, zero
    li t2, 1
    sfence.vma zero, t2
    sfence.vma t0, t2
    fence.i
    la ra, marker_end
    li t3, 100
1:
    sfence.vma zero, zero
    sfence.vma t0, zero
    addi t3, t3, -1
    bnez t3, 1b
.globl marker_end
marker_end:
    .word 0x5a200013
    sfence.vma zero, zero
    csrw satp, zero
    li t0, 0x100000
    li t1, 0x5555
    sw t1, 0(t0)
2:  j 2b
