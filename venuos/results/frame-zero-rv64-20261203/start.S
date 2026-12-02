.section .text.start,"ax"
.globl _start
_start:
    la sp, stack_top
    call run
1:  wfi
    j 1b
.section .text,"ax"
.balign 4
.globl release_memset
release_memset:
.incbin "memset.bin"
.balign 4
.globl cbo_clear
cbo_clear:
    add a1, a0, a1
1:  .insn i 0x0f, 2, x0, a0, 4
    addi a0, a0, 64
    bne a0, a1, 1b
    ret
.balign 4
.globl stores_clear
stores_clear:
    add a1, a0, a1
1:  sd zero,0(a0)
    sd zero,8(a0)
    sd zero,16(a0)
    sd zero,24(a0)
    sd zero,32(a0)
    sd zero,40(a0)
    sd zero,48(a0)
    sd zero,56(a0)
    addi a0,a0,64
    bne a0,a1,1b
    ret
.section .bss,"aw",@nobits
.balign 16
.space 16384
stack_top:
