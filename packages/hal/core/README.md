# hal_core

Common untrusted `@no_alloc` hardware abstraction interfaces and `@linear` ownership tokens for pins, buses, and DMA descriptors (`packages/hal/core`). Zero `trusted` blocks, zero `extern "c"`, zero raw pointers, zero allocation.

- **Version:** `0.1.0` (edition `0.5`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** none
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 3 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`HalError`, `MmioBus8`, `MmioBus16`, `MmioBus32`, `GpioInput`, `GpioOutput`, `I2cBus`, `SpiBus`, `UartPort`, `DelayUs`, `SensorSample`, `RadioRxFrame`, `DisplayInfo`, `PinToken`, `claim`, `release` (+17 more)

## Usage

```sh
slime check packages/hal/core --offline
slime verify packages/hal/core --json
slime test packages/hal/core --offline --no-record --json
```
