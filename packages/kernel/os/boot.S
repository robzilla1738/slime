.option norelax

.section .text.boot,"ax"
.global _start
.type _start,@function
_start:
    /* Disable M-mode interrupts, install kernel stack & TLS base. */
    csrw mie, zero
    csrw mip, zero
    la sp, _kstack_top
    la tp, _k03_tls_slot
    sw zero, 0(tp)
    sw zero, 4(tp)
    sw zero, 8(tp)
    sw zero, 12(tp)

    /* Zero .bss */
    la t0, _sbss
    la t1, _ebss
1:  bgeu t0, t1, 2f
    sw zero, 0(t0)
    addi t0, t0, 4
    j 1b

2:
    /* Configure PMP to allow S-mode/U-mode physical access (Sv32 enforces isolation). */
    li t0, 0xFFFFFFFF
    csrw pmpaddr0, t0
    li t0, 0x0F
    csrw pmpcfg0, t0

    /* Delegate U-mode ecall (8) and page faults (12, 13, 15) to S-mode. */
    li t0, (1 << 8) | (1 << 12) | (1 << 13) | (1 << 15)
    csrw medeleg, t0
    /* Delegate S-mode software (1), timer (5), and external/PLIC (9) interrupts to S-mode. */
    li t0, (1 << 1) | (1 << 5) | (1 << 9)
    csrw mideleg, t0

    /* Set S-mode trap vector and drop from M-mode to S-mode into kmain(). */
    la t0, s_trap_vec
    csrw stvec, t0
    li t0, (1 << 11) /* MPP = S-mode (01) */
    csrw mstatus, t0
    la t0, kmain
    csrw mepc, t0
    mret

.balign 4
.global s_trap_vec
.type s_trap_vec,@function
s_trap_vec:
    /* Swap sp with sscratch (nonzero kernel SP when trapping from U-mode, 0 from S-mode). */
    csrrw sp, sscratch, sp
    bnez sp, 1f
    csrrw sp, sscratch, sp
    addi sp, sp, -80
    sw t0, 36(sp)
    sw zero, 64(sp)
    j 2f
1:
    addi sp, sp, -80
    sw t0, 36(sp)
    li t0, 1
    sw t0, 64(sp)
2:
    sw ra, 0(sp)
    sw a0, 4(sp)
    sw a1, 8(sp)
    sw a2, 12(sp)
    sw a3, 16(sp)
    sw a4, 20(sp)
    sw a5, 24(sp)
    sw a6, 28(sp)
    sw a7, 32(sp)
    sw t1, 40(sp)
    sw t2, 44(sp)
    sw t3, 48(sp)
    sw t4, 52(sp)
    sw t5, 56(sp)
    sw t6, 60(sp)
    csrr a0, scause
    csrr a1, sepc
    csrr a2, stval
    mv a3, a7
    call s_trap_handler
    /* s_trap_handler returns next sepc in a0 */
    csrw sepc, a0
    lw ra, 0(sp)
    lw a0, 4(sp)
    lw a1, 8(sp)
    lw a2, 12(sp)
    lw a3, 16(sp)
    lw a4, 20(sp)
    lw a5, 24(sp)
    lw a6, 28(sp)
    lw a7, 32(sp)
    lw t1, 40(sp)
    lw t2, 44(sp)
    lw t3, 48(sp)
    lw t4, 52(sp)
    lw t5, 56(sp)
    lw t6, 60(sp)
    lw t0, 64(sp)
    beqz t0, 3f
    lw t0, 36(sp)
    addi sp, sp, 80
    csrrw sp, sscratch, sp
    sret
3:
    lw t0, 36(sp)
    addi sp, sp, 80
    sret

/* Enter U-mode at entry_va with user stack user_sp; returns when process calls SYS_EXIT. */
.global enter_user_process
.type enter_user_process,@function
enter_user_process:
    /* Save callee-saved kernel context on kernel stack. */
    addi sp, sp, -32
    sw ra, 0(sp)
    sw s0, 4(sp)
    sw s1, 8(sp)
    sw s2, 12(sp)
    sw s3, 16(sp)
    sw s4, 20(sp)
    la t0, g_saved_ksp
    sw sp, 0(t0)

    /* Prepare sscratch = kernel sp, sepc = a0 (entry), sstatus.SPP = 0 (U-mode). */
    csrw sscratch, sp
    csrw sepc, a0
    li t0, (1 << 8)
    csrc sstatus, t0 /* clear SPP -> U-mode */
    mv sp, a1
    sret

.global return_from_user_exit
.type return_from_user_exit,@function
return_from_user_exit:
    la t0, g_saved_ksp
    lw sp, 0(t0)
    lw ra, 0(sp)
    lw s0, 4(sp)
    lw s1, 8(sp)
    lw s2, 12(sp)
    lw s3, 16(sp)
    lw s4, 20(sp)
    addi sp, sp, 32
    ret

/* Real U-mode user processes mapped R+X+U at 0x80400000. */
.section .user_text,"ax"
.balign 16
.global u_proc_a
.type u_proc_a,@function
u_proc_a:
    /* 1. SYS_GET_TICKS (2) */
    li a7, 2
    ecall
    /* 2. SYS_PING (3) */
    li a7, 3
    ecall
    /* 3. Attempt privileged SYS_KMOD_ADMIN (99) — MUST fail with KERR_PRIV_DENIED */
    li a7, 99
    ecall
    /* 4. Deliberate write to read-only guard page 0x80402000 — triggers real Sv32 Store Page Fault (scause=15) */
    li t0, 0x80402000
    li t1, 0xDEAD
    sw t1, 0(t0)
    /* 5. SYS_EXIT (4) */
    li a7, 4
    ecall
1:  j 1b

.balign 16
.global u_proc_b
.type u_proc_b,@function
u_proc_b:
    /* SYS_YIELD (1) */
    li a7, 1
    ecall
    /* SYS_PING (3) */
    li a7, 3
    ecall
    /* SYS_EXIT (4) */
    li a7, 4
    ecall
1:  j 1b

.section .bss.k03_tls,"aw",@nobits
.balign 16
.global _k03_tls_slot
_k03_tls_slot:
    .space 16
.global g_saved_ksp
g_saved_ksp:
    .space 4
