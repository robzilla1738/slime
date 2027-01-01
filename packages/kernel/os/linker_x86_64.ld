ENTRY(_start)

MEMORY {
    RAM (rwx) : ORIGIN = 0x00100000, LENGTH = 16M
}

SECTIONS {
    . = ORIGIN(RAM);
    .multiboot : ALIGN(8) {
        KEEP(*(.multiboot))
    } > RAM

    _stext = .;
    .text : ALIGN(4096) {
        KEEP(*(.text.boot))
        *(.text .text.*)
        . = ALIGN(4096);
    } > RAM
    _etext = .;

    _srodata = .;
    .rodata : ALIGN(4096) {
        *(.rodata .rodata.*)
        . = ALIGN(4096);
    } > RAM
    _erodata = .;

    _sdata = .;
    .data : ALIGN(4096) {
        *(.data .data.*)
        . = ALIGN(4096);
    } > RAM
    _edata = .;

    _sbss = .;
    .bss (NOLOAD) : ALIGN(4096) {
        *(.bss.boot)
        *(.bss .bss.* COMMON)
        . = ALIGN(4096);
    } > RAM
    _ebss = .;

    . = ALIGN(4096);
    _kstack_low = .;
    . += 0x10000;
    _kstack_top = .;
    _kernel_end = .;

    /DISCARD/ : { *(.comment .eh_frame*) }
}
