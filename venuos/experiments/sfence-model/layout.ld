/* Keep the machine reset entry at DRAM base while avoiding software-TLB
 * index collisions between running supervisor code and low test pages. */
ENTRY(_start)
SECTIONS
{
    . = 0x80000000;
    .boot : { KEEP(*(.boot)) }
    . = 0x80020000;
    .text : { *(.text .text.*) }
    .rodata : ALIGN(4096) { *(.rodata .rodata.*) }
    .data : ALIGN(4096) { *(.data .data.*) }
    .bss : ALIGN(4096) { *(.bss .bss.*) *(COMMON) }
}
