/* MPS2 FPGA image AN386. Boot from ZBT SSRAM1 at zero. */
MEMORY {
  FLASH (rx) : ORIGIN = 0, LENGTH = 4M
  RAM (rw) : ORIGIN = 0x20000000, LENGTH = 4M
}
