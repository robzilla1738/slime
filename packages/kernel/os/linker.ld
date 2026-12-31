ENTRY(_start)

MEMORY {
    RAM (rwx) : ORIGIN = 0x80000000, LENGTH = 16M
}

SECTIONS {
    . = 0x80000000;

    _stext = .;
    .text : ALIGN(4096) {
        KEEP(*(.text.boot))
        *(.text .text.*)
        . = ALIGN(4096);
    } > RAM
    _etext = .;

    _srodata = .;
    .rodata : ALIGN(4096) {
        *(.rodata .rodata.* .srodata .srodata.*)
        . = ALIGN(4096);
    } > RAM
    _erodata = .;

    _sdata = .;
    .data : ALIGN(4096) {
        *(.data .data.* .sdata .sdata.*)
        . = ALIGN(4096);
    } > RAM
    _edata = .;

    _sbss = .;
    .bss (NOLOAD) : ALIGN(4096) {
        *(.bss .bss.* .sbss .sbss.* COMMON)
        . = ALIGN(4096);
    } > RAM
    _ebss = .;

    . = ALIGN(4096);
    _kstack_low = .;
    . += 0x10000; /* 64 KiB kernel stack */
    _kstack_top = .;

    /* Dedicated user-space pages placed cleanly at 0x80400000 */
    _u_text_start = 0x80400000;
    .user_text 0x80400000 : AT(0x80400000) {
        KEEP(*(.user_text))
        . = ALIGN(4096);
    }
    _u_text_end = 0x80401000;

    _u_stack_low = 0x80401000;
    _u_stack_top = 0x80402000;
    _u_guard_ro  = 0x80402000;
    _kernel_end  = 0x80404000;

    /DISCARD/ : { *(.comment .eh_frame*) }
}
