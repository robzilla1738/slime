.syntax unified
.cpu cortex-m4
.thumb
.section .vectors,"a"
.word _stack_top, _start
.rept 13
.word halt
.endr
.word on_tick

.macro fn name
.global \name
.type \name,%function
.thumb_func
\name:
.endm

.section .text.reset,"ax"
fn _start
    cpsid i
    ldr r0, =_sdata
    ldr r1, =_edata
    ldr r2, =_idata
1:  cmp r0, r1
    bhs 2f
    ldr r3, [r2], #4
    str r3, [r0], #4
    b 1b
2:  ldr r0, =_sbss
    ldr r1, =_ebss
    movs r2, #0
3:  cmp r0, r1
    bhs 4f
    str r2, [r0], #4
    b 3b
4:  ldr r0, =_stack_low
    mov.w r1, #0xa5a5a5a5
5:  str r1, [r0], #4
    cmp r0, sp
    blo 5b
    b boot

fn stack_watermark
    ldr r0, =_stack_low
    ldr r1, =_stack_top
    mov.w r2, #0xa5a5a5a5
1:  ldr r3, [r0]
    cmp r2, r3
    bne 2f
    adds r0, #4
    cmp r0, r1
    blo 1b
2:  subs r0, r1, r0
    bx lr

fn device_init
    /* Enable CP10/CP11 and configure the CMSDK UART for 115200 baud. */
    ldr r0, =0xe000ed88
    ldr r1, =0xf00000
    str r1, [r0]
    dsb
    isb
    ldr r0, =0x40004000
    movs r1, #217
    str r1, [r0, #16]
    movs r1, #3
    str r1, [r0, #8]
    /* SysTick at 100 Hz on the 25 MHz board clock. */
    ldr r0, =0xe000e010
    ldr r1, =249999
    str r1, [r0, #4]
    movs r1, #0
    str r1, [r0, #8]
    movs r1, #7
    str r1, [r0]
    cpsie i
    bx lr

fn device_sample
#ifdef SAMPLE_TICK
    movs r0, #1
    bx lr
#else
    ldr r1, =0x40004000
    ldr r0, [r1, #4]
    tst r0, #2
    ite ne
    ldrne r0, [r1]
    moveq.w r0, #-1
    bx lr

#endif

fn uart_put
    ldr r1, =0x40004000
1:  ldr r2, [r1, #4]
    tst r2, #1
    bne 1b
    str r0, [r1]
    bx lr

fn led
    ldr r1, =0x40028000
    and r0, r0, #1
    str r0, [r1]
    bx lr

fn panic_halt
#ifdef PANIC_BREAK
    bkpt #0
#endif
fn halt
    cpsid i
1:  wfi
    b 1b
