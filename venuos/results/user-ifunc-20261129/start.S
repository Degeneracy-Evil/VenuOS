.text
.globl _start
.type _start,@function
_start:
    .option push
    .option norelax
    la gp, __global_pointer$
    .option pop
    mv a5, a0
    ld a1, 0(sp)
    addi a2, sp, 8
    andi sp, sp, -16
    mv a6, sp
    li a3, 0
    li a4, 0
    la a0, main
    call __libc_start_main@plt
    unimp
