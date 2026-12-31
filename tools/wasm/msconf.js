// Copyright 2023 Takashi Toyoshima <toyoshim@gmail.com>. All rights reserved.
// Use of this source code is governed by a BSD-style license that can be found
// in the LICENSE file.
//
// Lightweight WebAssembly loader & async WebSerial runner for Aun-compiled msconf.wasm.
// Compatible with docs/setting.md (`Module.console`, `Module.io`, `Module.ms_comm`,
// `Module.bitsns`, `Module.preRun`, `Module.postRun`, `Module._main`).

(() => {
  const mod = (typeof Module !== 'undefined' && Module) ? Module : (globalThis.Module = {});

  let exportsObj = null;
  let pendingIo = null;
  let sessionToken = 0;
  let activeSession = Promise.resolve();

  function decodeBytesToByteString(ptr, len) {
    const heap = mod.HEAPU8;
    let out = '';
    for (let i = 0; i < len; ++i) {
      out += String.fromCharCode(heap[ptr + i]);
    }
    return out;
  }

  const imports = {
    env: {
      host_write(fd, ptr, len) {
        if (!mod.HEAPU8) return;
        const text = decodeBytesToByteString(ptr, len);
        if (mod.console && typeof mod.console.print === 'function') {
          // docs/console.js parses ESC[>5h / ESC[2J / ESC[1K / ESC[y;xH / ESC[xC
          // but does not handle ESC[>5l (cursor show); strip it so the parser never stalls.
          const sanitized = text.replace(/\x1b\[>5l/g, '');
          if (sanitized.length > 0) {
            mod.console.print(fd, sanitized);
          }
        } else if (fd === 2 && typeof mod.printErr === 'function') {
          mod.printErr(text);
        } else if (typeof mod.print === 'function') {
          mod.print(text);
        }
      },
      host_bitsns(group) {
        if (typeof mod.bitsns === 'function') {
          return mod.bitsns(group) & 0xff;
        }
        return 0;
      },
      host_queue_comm(cmdPtr, cmdLen, resPtr, _resLen) {
        pendingIo = { cmdPtr, cmdLen, resPtr };
      },
    },
  };

  async function initWasm() {
    const wasmUrl = (typeof mod.locateFile === 'function')
      ? mod.locateFile('msconf.wasm')
      : 'msconf.wasm';
    let instance;
    if (typeof mod.wasmBinary !== 'undefined' && mod.wasmBinary) {
      ({ instance } = await WebAssembly.instantiate(mod.wasmBinary, imports));
    } else if (typeof WebAssembly.instantiateStreaming === 'function') {
      try {
        ({ instance } = await WebAssembly.instantiateStreaming(fetch(wasmUrl), imports));
      } catch (_e) {
        const resp = await fetch(wasmUrl);
        const bytes = await resp.arrayBuffer();
        ({ instance } = await WebAssembly.instantiate(bytes, imports));
      }
    } else {
      const resp = await fetch(wasmUrl);
      const bytes = await resp.arrayBuffer();
      ({ instance } = await WebAssembly.instantiate(bytes, imports));
    }
    exportsObj = instance.exports;
    mod.HEAPU8 = new Uint8Array(exportsObj.memory.buffer);
    if (typeof mod.preRun === 'function') {
      mod.preRun();
    }
    if (!mod.noInitialRun) {
      // Match legacy Emscripten startup behavior in docs/setting.md.
      void mod._main().catch(() => {});
    }
    return exportsObj;
  }

  const readyPromise = initWasm().catch((err) => {
    if (typeof mod.printErr === 'function') {
      mod.printErr(String(err));
    } else {
      console.error(err);
    }
    throw err;
  });

  mod._main = function runMsconfSession() {
    const token = ++sessionToken;
    const prev = activeSession;
    const current = (async () => {
      await prev.catch(() => {});
      const wasm = exportsObj || await readyPromise;
      if (token !== sessionToken) return 0;

      // Reset docs/io.js transfer state so restarting a session (Connect/Demo) starts cleanly.
      if (mod.io && typeof mod.io.transfer === 'number') {
        mod.io.transfer = 0;
        mod.io.transfer_length = 0;
      }

      wasm.msconf_wasm_start();
      while (token === sessionToken && !wasm.msconf_wasm_is_done()) {
        pendingIo = null;
        wasm.msconf_wasm_step();
        if (pendingIo) {
          const { cmdPtr, cmdLen, resPtr } = pendingIo;
          pendingIo = null;
          const err = await mod.ms_comm(cmdLen, cmdPtr, resPtr);
          if (token !== sessionToken) return 0;
          wasm.msconf_wasm_io_complete(err >>> 0);
        } else if (!wasm.msconf_wasm_is_done()) {
          await new Promise((resolve) => setTimeout(resolve, 16));
        }
      }

      if (token !== sessionToken) return 0;
      if (typeof mod.postRun === 'function') {
        mod.postRun();
      }
      return wasm.msconf_wasm_exit_code();
    })();
    activeSession = current;
    return current;
  };

  mod.ready = readyPromise;
})();
