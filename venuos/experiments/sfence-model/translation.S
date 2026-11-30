/* SPDX-License-Identifier: MIT */
/* Real Sv39 translations: target refresh, unrelated retention, VA zero,
 * global refresh, and U-mode SFENCE privilege rejection. */
.option norvc
.option norelax
.section .boot,"ax"
.globl _start
_start:
    j calibration_entry
.section .text
calibration_entry:
    la sp, stack_top
    la t0, machine_trap
    csrw mtvec, t0
    li t0, -1
    csrw pmpaddr0, t0
    li t0, 15
    csrw pmpcfg0, t0
    csrw medeleg, zero
    csrw mideleg, zero

.macro table parent, index, child
    la t0, \child
    srli t0, t0, 12
    slli t0, t0, 10
    ori t0, t0, 1
    la t1, \parent
    li t2, (\index * 8)
    add t1, t1, t2
    sd t0, 0(t1)
.endm
.macro leaf parent, index, frame, flags
    la t0, \frame
    srli t0, t0, 12
    slli t0, t0, 10
    ori t0, t0, \flags
    la t1, \parent
    li t2, (\index * 8)
    add t1, t1, t2
    sd t0, 0(t1)
.endm
    table root, 0, low_l1
    table low_l1, 0, zero_l0
    table low_l1, 128, uart_l0
    table root, 1, test_l1
    table test_l1, 0, test_l0
    /* Identity-map the 1 GiB RAM region; code is linked at a different
     * software-TLB index from the low test addresses. */
    li t0, 0x80000000
    srli t0, t0, 12
    slli t0, t0, 10
    ori t0, t0, 207
    la t1, root
    sd t0, 16(t1)
    leaf zero_l0, 0, page_z, 199
    leaf zero_l0, 1, page_w, 199
    leaf test_l0, 20, page_a, 199
    leaf test_l0, 21, page_b, 199
    leaf test_l0, 2, user_probe, 219
    li t0, 0x10000000
    srli t0, t0, 12
    slli t0, t0, 10
    ori t0, t0, 199
    la t1, uart_l0
    sd t0, 0(t1)
    la t0, root
    srli t0, t0, 12
    li t1, 0x8000000000000000
    or t0, t0, t1
    csrw satp, t0
    sfence.vma zero, zero
    csrr t0, mstatus
    li t1, ~(3 << 11)
    and t0, t0, t1
    li t1, (1 << 11)
    or t0, t0, t1
    csrw mstatus, t0
    la t0, supervisor
    csrw mepc, t0
    mret

supervisor:
    li s0, 0x40014000
    ld t0, 0(s0)
    li t1, 11
    bne t0, t1, fail
    /* Warm B through a different fast-TLB index. */
    li s1, 0x40015000
    ld t0, 0(s1)
    li t1, 22
    bne t0, t1, fail
    leaf test_l0, 20, page_c, 199
    leaf test_l0, 21, page_d, 199
.globl target_sfence
target_sfence:
    sfence.vma s0, zero
    ld t0, 0(s0)
    li t1, 33
    bne t0, t1, fail
    la a0, target_pass
    call puts
    ld t0, 0(s1)
    li t1, 22
    beq t0, t1, retained
    li t1, 44
    bne t0, t1, fail
    la a0, evicted_text
    call puts
    j global_check
retained:
    la a0, retained_text
    call puts
global_check:
.globl global_sfence
global_sfence:
    sfence.vma zero, zero
    ld t0, 0(s1)
    li t1, 44
    bne t0, t1, fail
    la a0, global_pass
    call puts
    li s0, 0
    li s1, 4096
    ld t0, 0(s0)
    li t1, 55
    bne t0, t1, fail
    ld t0, 0(s1)
    li t1, 66
    bne t0, t1, fail
    leaf zero_l0, 0, page_y, 199
    leaf zero_l0, 1, page_x, 199
    /* A nonzero register whose value is zero means VA zero, not all VAs. */
    sfence.vma s0, zero
    ld t0, 0(s0)
    li t1, 77
    bne t0, t1, fail
    la a0, zero_pass
    call puts
    ld t0, 0(s1)
    li t1, 66
    beq t0, t1, zero_retained
    li t1, 88
    bne t0, t1, fail
    la a0, evicted_text
    call puts
    j zero_global
zero_retained:
    la a0, retained_text
    call puts
zero_global:
    sfence.vma zero, zero
    ld t0, 0(s1)
    li t1, 88
    bne t0, t1, fail
    la a0, global_pass
    call puts
    /* The new helper must reject the exact address form in U mode. */
    li t0, 0x40002000
    csrw sepc, t0
    csrr t0, sstatus
    li t1, ~(1 << 8)
    and t0, t0, t1
    csrw sstatus, t0
    sret

puts:
    li t3, 0x10000000
1:  lbu t4, 0(a0)
    beqz t4, 2f
    sb t4, 0(t3)
    addi a0, a0, 1
    j 1b
2:  ret
fail:
    la a0, failure_text
    call puts
    li a7, 0
    ecall
3:  j 3b
machine_trap:
    csrr t0, mcause
    li t1, 2
    bne t0, t1, machine_fail
    csrr t0, mepc
    li t1, 0x40002004
    bne t0, t1, machine_fail
    la a0, privilege_pass
    call puts
    li t0, 0x100000
    li t1, 0x5555
    sw t1, 0(t0)
4:  j 4b
machine_fail:
    la a0, failure_text
    call puts
    li t0, 0x100000
    li t1, 0x13333
    sw t1, 0(t0)
5:  j 5b

.balign 4096
user_probe:
    lui t0, 0x40014
    sfence.vma t0, zero
    j .
.section .rodata
target_pass: .asciz "SFENCE_TARGET_PASS\n"
retained_text: .asciz "SFENCE_OTHER_RETAINED\n"
evicted_text: .asciz "SFENCE_OTHER_EVICTED\n"
global_pass: .asciz "SFENCE_GLOBAL_PASS\n"
zero_pass: .asciz "SFENCE_ZERO_VA_PASS\n"
privilege_pass: .asciz "SFENCE_PRIVILEGE_PASS\nSFENCE_MODEL_PASS\n"
failure_text: .asciz "SFENCE_MODEL_FAIL\n"
.section .data
.balign 4096
page_a: .quad 11
.balign 4096
page_b: .quad 22
.balign 4096
page_c: .quad 33
.balign 4096
page_d: .quad 44
.balign 4096
page_z: .quad 55
.balign 4096
page_w: .quad 66
.balign 4096
page_y: .quad 77
.balign 4096
page_x: .quad 88
.section .bss
.balign 4096
root: .skip 4096
low_l1: .skip 4096
zero_l0: .skip 4096
uart_l0: .skip 4096
test_l1: .skip 4096
test_l0: .skip 4096
stack: .skip 4096
stack_top:
