/* FE310 HiFive1 SPI execute-in-place window and 16 KiB DTIM. */
MEMORY {
  FLASH (rx) : ORIGIN = 0x20400000, LENGTH = 4M
  RAM (rw) : ORIGIN = 0x80000000, LENGTH = 16K
}
