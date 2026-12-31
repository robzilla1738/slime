/* The board supplies FLASH and RAM regions. All lengths are bytes. */
ENTRY(_start)
SECTIONS
{
  .text : {
    KEEP(*(.vectors))
    KEEP(*(.text.reset))
    *(.text .text.*)
    *(.rodata .rodata.* .srodata .srodata.*)
    . = ALIGN(4);
  } > FLASH
  .data : {
    _sdata = .;
    *(.data .data.* .sdata .sdata.*)
    . = ALIGN(4);
    _edata = .;
  } > RAM AT> FLASH
  _idata = LOADADDR(.data);
  .bss (NOLOAD) : {
    _sbss = .;
    *(.bss .bss.* .sbss .sbss.* COMMON)
    . = ALIGN(4);
    _ebss = .;
  } > RAM
  _stack_top = ORIGIN(RAM) + LENGTH(RAM);
  _stack_low = _stack_top - STACK_BYTES;
  ASSERT(STACK_BYTES <= LENGTH(RAM) && _stack_low >= _ebss, "RAM overflow into fixed stack")
  ASSERT((STACK_BYTES & 15) == 0, "stack must be aligned")
  /DISCARD/ : { *(.comment .ARM.exidx* .ARM.extab* .eh_frame*) }
}
