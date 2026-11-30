/* SPDX-License-Identifier: MIT */
/* Entry/return calibration with explicit pre/post-window exclusions. */
.option norvc
.option norelax
.section .boot,"ax"
.globl _start, marker_begin, marker_end
_start:
    j calibration_entry
.section .text
calibration_entry:
    la sp, stack_top
    la t0, trap_handler
    csrw mtvec, t0
    li t0, -1
    csrw pmpaddr0, t0
    li t0, 15
    csrw pmpcfg0, t0
    csrw medeleg, zero
    csrw mideleg, zero
#ifndef MACHINE_ONLY
    csrr t0, mstatus
    li t1, ~(3 << 11)
    and t0, t0, t1
    csrw mstatus, t0
    la t0, caller
    csrw mepc, t0
    mret
#endif
caller:
    li a7, 220
    li a0, 0xdead
    ecall
marker_begin:
    .word 0x5a100013
    li a7, 220
    li a0, 0x4111
    ecall
clone_return:
    bnez a0, clone3_good
    /* A child-like return must not consume the pending parent return. */
    li a0, 123
    j clone_return
clone3_good:
    li a7, 435
    la a0, clone_args
    li a1, 88
    ecall
    li a7, 435
    la a0, rejected_args
    li a1, 88
    ecall
    li a7, 435
    li a0, 0xdeadbeef
    li a1, 88
    ecall
    li a7, 222
    li a0, 0
    li a1, 4096
    li a2, 5
    li a3, 0x22
    ecall
    li a7, 221
    ecall
    li a7, 63
    ecall
    li a7, 63
    ecall
    li a7, 999
    ecall
    fence.i
#ifdef MACHINE_ONLY
    sfence.vma zero, zero
    li t0, 0x40000000
    sfence.vma t0, zero
#endif
marker_end:
    .word 0x5a200013
    li a7, 220
    li a0, 0xbeef
    ecall
    li a7, 93
    li a0, 0
    ecall
1:  j 1b
trap_handler:
    csrr t0, mcause
#ifdef MACHINE_ONLY
    li t1, 11
#else
    li t1, 8
#endif
    bne t0, t1, failure
    li t0, 93
    beq a7, t0, success
    li t0, 220
    beq a7, t0, clone_handler
    li t0, 435
    beq a7, t0, clone3_handler
    li a0, 7
    j resume
clone_handler:
    li t0, 0x4111
    bne a0, t0, normal_clone
    li a0, 0
    j resume
normal_clone:
    li a0, 123
    j resume
clone3_handler:
    la t0, rejected_args
    beq a0, t0, unsupported_clone
    li t0, 0xdeadbeef
    beq a0, t0, failed_clone
    li a0, 456
    j resume
unsupported_clone:
    li a0, -38
    j resume
failed_clone:
    li a0, -14
resume:
    csrr t0, mepc
    addi t0, t0, 4
    csrw mepc, t0
    mret
success:
    li t0, 0x100000
    li t1, 0x5555
    sw t1, 0(t0)
2:  j 2b
failure:
    li t0, 0x100000
    li t1, 0x13333
    sw t1, 0(t0)
3:  j 3b
.section .data
.balign 8
clone_args: .quad 0x4100
.skip 80
rejected_args: .quad 0x5100
.skip 80
.section .bss
.balign 16
stack: .skip 4096
stack_top:
