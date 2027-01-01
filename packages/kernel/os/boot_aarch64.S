.section .text.boot,"ax"
.global _start
.type _start,%function
_start:
    /* Mask all DAIF interrupts and install EL1 kernel stack. */
    msr daifset, #0xf
    adrp x0, _kstack_top
    add  x0, x0, :lo12:_kstack_top
    mov  sp, x0

    /* Zero .bss */
    adrp x1, _sbss
    add  x1, x1, :lo12:_sbss
    adrp x2, _ebss
    add  x2, x2, :lo12:_ebss
1:  cmp  x1, x2
    b.hs 2f
    str  xzr, [x1], #8
    b    1b

2:  /* Install exception vector table and enter kmain_arch(). */
    adrp x0, aarch64_vec
    add  x0, x0, :lo12:aarch64_vec
    msr  vbar_el1, x0
    isb
    bl   kmain_aarch64
3:  wfi
    b    3b

.balign 2048
.global aarch64_vec
aarch64_vec:
    wfi
    b aarch64_vec
