# hal_drivers

Chip-independent, untrusted, `@no_alloc` drivers for 10 sensors, 2 radios, and 2 displays. Zero `trusted` blocks, zero `extern "c"`, zero raw pointers, zero allocation. Every driver runs unchanged across ARM Cortex-M, RISC-V RV32, and Xtensa (planned).

- **Version:** `0.1.0` (edition `0.5`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `hal_core`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 1 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`BME280_ADDR`, `BME280_CHIP_ID`, `Bme280Calib`, `default_reference`, `bme280_init`, `bme280_compensate`, `bme280_read`, `BMP280_ADDR`, `BMP280_CHIP_ID`, `bmp280_init`, `bmp280_read`, `SHT31_ADDR`, `sht31_read`, `MPU6050_ADDR`, `MPU6050_WHO_AM_I`, `mpu6050_init` (+34 more)

## Usage

```sh
slime check packages/hal/drivers --offline
slime verify packages/hal/drivers --json
slime test packages/hal/drivers --offline --no-record --json
```
