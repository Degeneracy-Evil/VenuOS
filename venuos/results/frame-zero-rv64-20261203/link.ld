ENTRY(_start)
SECTIONS {
 . = 0x80200000;
 .text : { *(.text.start) *(.text*) }
 .rodata : { *(.srodata*) *(.rodata*) }
 .data : { *(.sdata*) *(.data*) }
 .bss : { *(.sbss*) *(.bss*) }
}
