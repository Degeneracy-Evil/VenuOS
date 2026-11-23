/* Position-independent interpreter payload copied into a synthetic ELF.
 * AT_ENTRY and AT_BASE locate the main image and its interpreter. Neither
 * image's unused second page should be made resident by kernel loading. */
.section .rodata
.balign 4
.global venuos_interp_start
.global venuos_interp_end
venuos_interp_start:
    mv t0, sp
    ld t1, 0(t0)
    slli t1, t1, 3
    add t0, t0, t1
    addi t0, t0, 16
    li t4, 0
    li t5, 0
1:
    ld t1, 0(t0)
    addi t0, t0, 8
    bnez t1, 1b
2:
    ld t1, 0(t0)
    ld t2, 8(t0)
    addi t0, t0, 16
    li t3, 9
    bne t1, t3, 6f
    mv t4, t2
6:
    li t3, 7
    bne t1, t3, 7f
    mv t5, t2
7:
    bnez t1, 2b
    beqz t4, 4f
    beqz t5, 4f
3:
    addi a0, t4, -512
    li t3, 4096
    add a0, a0, t3
    li a1, 4096
    addi sp, sp, -16
    mv a2, sp
    li a7, 232
    ecall
    bnez a0, 4f
    lbu a0, 0(sp)
    andi a0, a0, 1
    bnez a0, 5f
    li t3, 4096
    add a0, t5, t3
    li a1, 4096
    mv a2, sp
    li a7, 232
    ecall
    bnez a0, 4f
    lbu a0, 0(sp)
    andi a0, a0, 1
    j 5f
4:
    li a0, 2
5:
    li a7, 93
    ecall
venuos_interp_end:
