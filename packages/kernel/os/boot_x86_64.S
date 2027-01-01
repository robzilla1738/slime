/* Multiboot1 32-bit protected-mode -> 64-bit long-mode trampoline for x86-64.
 * Builds a 4 KiB-aligned PML4/PDPT/PD 1 GiB (512 x 2 MiB) identity map, enables
 * CR4.PAE, IA32_EFER.LME, and CR0.PG, loads a 64-bit GDT, far-jumps to .code64,
 * and enters `kmain_x86_64`. */
.section .multiboot,"a"
.align 4
.long 0x1BADB002              /* magic */
.long 0x00000000              /* flags */
.long -(0x1BADB002 + 0)       /* checksum */

.section .bss.boot,"aw",@nobits
.align 4096
pml4: .skip 4096
pdpt: .skip 4096
pd:   .skip 4096

.section .rodata.boot,"a"
.align 8
gdt64:
    .quad 0x0000000000000000  /* 0x00: null */
    .quad 0x00AF9A000000FFFF  /* 0x08: 64-bit ring-0 code */
    .quad 0x00CF92000000FFFF  /* 0x10: ring-0 data */
gdt64_end:
gdt64_ptr:
    .word gdt64_end - gdt64 - 1
    .long gdt64

.section .text.boot,"ax"
.code32
.global _start
.type _start,@function
_start:
    cli
    cld
    movl %eax, %ebx
    movl $_kstack_top, %esp

    /* Zero .bss (including pml4/pdpt/pd). */
    movl $_sbss, %edi
    movl $_ebss, %ecx
    subl %edi, %ecx
    xorl %eax, %eax
    rep stosb

    /* Identity-map 0..1 GiB with 512 x 2 MiB read/write huge pages. */
    movl $pdpt, %eax
    orl  $0x03, %eax
    movl %eax, pml4
    movl $pd, %eax
    orl  $0x03, %eax
    movl %eax, pdpt
    xorl %ecx, %ecx
    movl $pd, %edi
    movl $0x00000083, %eax
.Lmap_pd:
    movl %eax, (%edi,%ecx,8)
    addl $0x00200000, %eax
    incl %ecx
    cmpl $512, %ecx
    jb .Lmap_pd

    /* Enable PAE, load PML4 into CR3, set IA32_EFER.LME, enable paging. */
    movl %cr4, %eax
    orl  $0x20, %eax
    movl %eax, %cr4

    movl $pml4, %eax
    movl %eax, %cr3

    movl $0xC0000080, %ecx
    rdmsr
    orl  $0x100, %eax
    wrmsr

    movl %cr0, %eax
    orl  $0x80000001, %eax
    movl %eax, %cr0

    lgdt gdt64_ptr
    ljmp $0x08, $_start64

.code64
_start64:
    movw $0x10, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %fs
    movw %ax, %gs
    movw %ax, %ss
    leaq _kstack_top(%rip), %rsp
    andq $-16, %rsp
    movl %ebx, %edi
    call kmain_x86_64
1:  hlt
    jmp 1b
