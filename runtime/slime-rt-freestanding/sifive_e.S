.option norelax
.macro fn name
.global \name
.type \name,@function
\name:
.endm

.section .text.reset,"ax"
fn _start
    csrci mstatus, 8
    la sp, _stack_top
    la t0, _sdata
    la t1, _edata
    la t2, _idata
1:  bgeu t0, t1, 2f
    lw t3, 0(t2)
    sw t3, 0(t0)
    addi t0, t0, 4
    addi t2, t2, 4
    j 1b
2:  la t0, _sbss
    la t1, _ebss
3:  bgeu t0, t1, 4f
    sw zero, 0(t0)
    addi t0, t0, 4
    j 3b
4:  la t0, _stack_low
    li t1, 0xa5a5a5a5
5:  sw t1, 0(t0)
    addi t0, t0, 4
    bltu t0, sp, 5b
    j boot

fn stack_watermark
    la t0, _stack_low
    la t1, _stack_top
    li t2, 0xa5a5a5a5
1:  lw t3, 0(t0)
    bne t3, t2, 2f
    addi t0, t0, 4
    bltu t0, t1, 1b
2:  sub a0, t1, t0
    ret

fn device_init
    /* IOF0 UART0 RX/TX on pins 16/17 and active-low LED on pin 22. */
    li t0, 0x10012000
    li t1, 0x30000
    sw zero, 0x3c(t0)
    sw t1, 0x38(t0)
    li t1, 0x400000
    sw t1, 8(t0)
    li t0, 0x10013000
    li t1, 138
    sw t1, 24(t0)
    li t1, 1
    sw t1, 8(t0)
    sw t1, 12(t0)
    la t0, timer_irq
    csrw mtvec, t0
    li t0, 128
    csrw mie, t0
    /* Trigger the first tick immediately. */
    li t0, 0x2004000
    sw zero, 0(t0)
    sw zero, 4(t0)
    csrsi mstatus, 8
    ret

.balign 4
timer_irq:
    /* Hardware disables nesting. Preserve the entire volatile integer ABI. */
    addi sp, sp, -64
    sw ra, 0(sp)
    sw t0, 4(sp)
    sw t1, 8(sp)
    sw t2, 12(sp)
    sw t3, 16(sp)
    sw t4, 20(sp)
    sw t5, 24(sp)
    sw t6, 28(sp)
    sw a0, 32(sp)
    sw a1, 36(sp)
    sw a2, 40(sp)
    sw a3, 44(sp)
    sw a4, 48(sp)
    sw a5, 52(sp)
    sw a6, 56(sp)
    sw a7, 60(sp)
    csrr t0, mcause
    li t1, 0x80000007
    bne t0, t1, halt
    /* A consistent mtime read, followed by a safe RV32 mtimecmp write. */
    li t0, 0x200bff8
1:  lw t1, 4(t0)
    lw t2, 0(t0)
    lw t3, 4(t0)
    bne t1, t3, 1b
    addi t3, t2, 328
    sltu t2, t3, t2
    add t1, t1, t2
    li t0, 0x2004000
    li t2, -1
    sw t2, 0(t0)
    sw t1, 4(t0)
    sw t3, 0(t0)
    call on_tick
    lw ra, 0(sp)
    lw t0, 4(sp)
    lw t1, 8(sp)
    lw t2, 12(sp)
    lw t3, 16(sp)
    lw t4, 20(sp)
    lw t5, 24(sp)
    lw t6, 28(sp)
    lw a0, 32(sp)
    lw a1, 36(sp)
    lw a2, 40(sp)
    lw a3, 44(sp)
    lw a4, 48(sp)
    lw a5, 52(sp)
    lw a6, 56(sp)
    lw a7, 60(sp)
    addi sp, sp, 64
    mret

fn device_sample
#ifdef SAMPLE_TICK
    li a0, 1
    ret
#else
    li t0, 0x10013000
    lw a0, 4(t0)
    ret

#endif

fn uart_put
    li t0, 0x10013000
1:  lw t1, 0(t0)
    bltz t1, 1b
    sw a0, 0(t0)
    ret

fn led
    andi a0, a0, 1
    xori a0, a0, 1
    slli a0, a0, 22
    li t0, 0x10012000
    sw a0, 12(t0)
    ret

fn panic_halt
#ifdef PANIC_BREAK
    ebreak
#endif
fn halt
    csrci mstatus, 8
1:  wfi
    j 1b
