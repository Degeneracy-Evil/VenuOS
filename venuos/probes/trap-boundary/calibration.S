/* SPDX-License-Identifier: Apache-2.0 */
/* Two real coroutines: the IRQ continuation must exclude the other context. */
.option norvc
.option norelax
.section .text
.global _start, count_begin, count_end, after_end
.global test_irq, test_preempt, test_other, context_switch_raw, switch_return
.type _start, @function
_start:
    la sp, stack_a_end
    li tp, 0x1110
    la t0, context_b
    la t1, other_entry
    sd t1, 0(t0)
    la t1, stack_b_end
    sd t1, 8(t0)
    li t1, 0x2220
    sd t1, 16(t0)
count_begin:
    addi zero, zero, 0x5a1
    li s0, 100
1:
    call test_irq
    addi s0, s0, -1
    bnez s0, 1b
count_end:
    addi zero, zero, 0x5a2
after_end:
    li t0, 0x100000
    li t1, 0x5555
    sw t1, 0(t0)
2:  j 2b
.size _start, .-_start
.type test_irq, @function
test_irq:
    addi sp, sp, -16
    sd ra, 8(sp)
    call test_preempt
    ld ra, 8(sp)
    addi sp, sp, 16
    ret
.size test_irq, .-test_irq
.type test_preempt, @function
test_preempt:
    addi sp, sp, -16
    sd ra, 8(sp)
    la a0, context_a
    la a1, context_b
    call context_switch_raw
    ld ra, 8(sp)
    addi sp, sp, 16
    ret
.size test_preempt, .-test_preempt
other_entry:
    call test_other
    la a0, context_b
    la a1, context_a
    call context_switch_raw
    j other_entry
.type test_other, @function
test_other:
    li t0, 20000
3:
    addi t0, t0, -1
    bnez t0, 3b
    ret
.size test_other, .-test_other
.type context_switch_raw, @function
context_switch_raw:
    sd ra, 0(a0)
    sd sp, 8(a0)
    sd tp, 16(a0)
    ld sp, 8(a1)
    ld tp, 16(a1)
    ld ra, 0(a1)
switch_return:
    ret
.size context_switch_raw, .-context_switch_raw
.section .bss
.balign 16
context_a: .skip 24
context_b: .skip 24
stack_a: .skip 4096
stack_a_end:
stack_b: .skip 4096
stack_b_end:
