/* Minimal freestanding x86-64 entry stub with Multiboot1 header. */
.section .multiboot,"a"
.align 4
.long 0x1BADB002              /* magic */
.long 0x00000000              /* flags */
.long -(0x1BADB002 + 0)       /* checksum */

.section .text.boot,"ax"
.global _start
.type _start,@function
_start:
    cli
    lea _kstack_top(%rip), %rsp
    /* Zero .bss */
    lea _sbss(%rip), %rdi
    lea _ebss(%rip), %rcx
    sub %rdi, %rcx
    xor %eax, %eax
    rep stosb
    call kmain_x86_64
1:  hlt
    jmp 1b
