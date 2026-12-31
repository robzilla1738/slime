.option norelax
.section .text.k01_wrap,"ax"
.global __wrap_boot
.type __wrap_boot,@function
__wrap_boot:
    /* Single-core FE310 bare-metal TLS base for @__slime_stack_bytes.
     * Wrapped around `boot` so it executes whether the core enters at
     * ELF e_entry or the fixed reset vector 0x20400000. */
    la tp, _k01_tls_slot
    sw zero, 0(tp)
    sw zero, 4(tp)
    sw zero, 8(tp)
    sw zero, 12(tp)
    j __real_boot

.section .bss.k01_tls,"aw",@nobits
.balign 16
.global _k01_tls_slot
_k01_tls_slot:
    .space 16
