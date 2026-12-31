# Moonshot
USB to Legacy Joystick port converter.

> **Note (Legacy C version)**: The previous C / SDCC firmware is preserved on the [`legacy`](https://github.com/toyoshim/Moonshot/tree/legacy) branch.

## Firmware (Aun / CH559)

The CH559 firmware under `firmware/` is written in [Aun](https://github.com/toyoshim-i/aun) on top of [chlib](https://github.com/toyoshim/chlib).

### ROM Size vs Legacy C (SDCC)

Measured with Aun `a7ec870c` (`--release`, CH559 DataFlash boundary `0xEC00` = 60,416 B):

| Target | Legacy C (SDCC) | Aun (`a7ec870c`) | Delta | RAM (`Data` / `IData` / `XData` / `Stack`) |
|---|---:|---:|---:|---|
| **MS2** (`moonshot.bin`) | 53,362 B | **48,483 B** | **-4,879 B (-9.1%)** | 104 B / 95 B / 3,350 B / 29 B |
| **PROTO1** (`moonshot_proto1.bin`) | 52,816 B | **46,712 B** | **-6,104 B (-11.6%)** | 104 B / 95 B / 3,346 B / 29 B |

### Build & Test

```sh
git submodule update --init --recursive
make -C firmware aun-cli   # build the Aun compiler CLI
make -C firmware test      # run host unit tests (aun test)
make -C firmware all       # build moonshot.bin and moonshot_proto1.bin
make -C firmware sim-test  # run sim559 hardware-in-the-loop tests
```

# License
The 3-Clause BSD License is applied for project specific all resources under
docs, firmware, and tools directories. See LICENSE.bsd3 for details.

Creative Commons NonCommercial license is applied for project specific all
resources under KiCAD directory. See LICENSE.cc_by_nc for details.
