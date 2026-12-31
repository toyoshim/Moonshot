# Moonshot
USB to Legacy Joystick port converter.

> **Note (Legacy C version)**: The previous C / SDCC firmware and C / Emscripten tools are preserved on the [`legacy`](https://github.com/toyoshim/Moonshot/tree/legacy) branch.

## Firmware (Aun / CH559)

The CH559 firmware under `firmware/` is written in [Aun](https://github.com/toyoshim-i/aun) on top of [chlib](https://github.com/toyoshim/chlib).

### ROM Size vs Legacy C (SDCC)

Measured with Aun `4b9b83e2` (`--release`, CH559 DataFlash boundary `0xEC00` = 60,416 B):

| Target | Legacy C (SDCC) | Aun (`4b9b83e2`) | Delta | RAM (`Data` / `XData` / `Stack`) |
|---|---:|---:|---:|---|
| **MS2** (`moonshot.bin`) | 53,362 B | **48,480 B** | **-4,882 B (-9.1%)** | 215 B / 5,888 B / 29 B |
| **PROTO1** (`moonshot_proto1.bin`) | 52,816 B | **46,709 B** | **-6,107 B (-11.6%)** | 215 B / 5,888 B / 29 B |

### Build & Test

```sh
git submodule update --init --recursive
make -C firmware aun-cli   # build the Aun compiler CLI
make -C firmware test      # run host unit tests (aun test)
make -C firmware all       # build moonshot.bin and moonshot_proto1.bin
make -C firmware sim-test  # run sim559 hardware-in-the-loop tests
```

## Tools (Aun / X68000 & WebAssembly)

The configuration tool (`msconf`) under `tools/` shares one Aun codebase (`tools/src/`) targeting both Sharp X68000 Human68k (`tools/msconf.x` via `aun-m68k` + bundled `lib/m68k` DOS/IOCS wrappers) and the browser WebSerial configurator (`docs/msconf.wasm` + `docs/msconf.js` via `aun-wasm`).

### Binary Size vs Legacy C (GCC/HAS & Emscripten)

Measured with Aun `4b9b83e2` (`--release --opt size`):

| Artifact | Legacy (GCC/HAS / Emscripten) | Aun (`4b9b83e2`) | Delta |
|---|---:|---:|---:|
| **X68000** (`tools/msconf.x`) | 26,128 B | **19,014 B** | **-7,114 B (-27.2%)** |
| **WebAssembly** (`docs/msconf.wasm`) | 81,966 B | **14,887 B** | **-67,079 B (-81.8%)** |
| **Web JS glue** (`docs/msconf.js`) | 73,517 B | **4,623 B** | **-68,894 B (-93.7%)** |
| **Web total** (`wasm` + `js`) | 155,483 B | **19,510 B** | **-135,973 B (-87.5%)** |

### Build & Test

```sh
make -C tools all          # build tools/msconf.x and docs/msconf.{wasm,js}
make -C tools test         # run host tests, 68000 VM hardware tests, and Node.js Wasm E2E tests
```

# License
The 3-Clause BSD License is applied for project specific all resources under
docs, firmware, and tools directories. See LICENSE.bsd3 for details.

Creative Commons NonCommercial license is applied for project specific all
resources under KiCAD directory. See LICENSE.cc_by_nc for details.
