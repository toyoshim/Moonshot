// Copyright 2026 Takashi Toyoshima <toyoshim@gmail.com>. All rights reserved.
// Use of this source code is governed by a BSD-style license that can be found
// in the LICENSE file.
//
// End-to-end Node.js test for Aun-compiled msconf.wasm + tools/wasm/msconf.js
// running against the production docs/console.js and docs/io.js browser code.

import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '../..');

const consoleJs = fs.readFileSync(path.join(repoRoot, 'docs/console.js'), 'utf8');
const ioJs = fs.readFileSync(path.join(repoRoot, 'docs/io.js'), 'utf8');
const msconfJs = fs.readFileSync(path.join(repoRoot, 'tools/wasm/msconf.js'), 'utf8');
const wasmPath = process.env.MSCONF_WASM
  ? path.resolve(process.env.MSCONF_WASM)
  : path.join(repoRoot, 'tools/build/wasm/main_wasm.wasm');
const wasmBytes = fs.readFileSync(wasmPath);

function createBrowserSandbox(extraModule = {}) {
  const listeners = new Map();
  const children = [];
  const consoleEl = {
    appendChild(child) {
      children.push(child);
      return child;
    },
  };
  const document = {
    createElement(tag) {
      return { tagName: tag.toUpperCase(), className: '', textContent: '' };
    },
    getElementById(id) {
      if (id === 'console') return consoleEl;
      return null;
    },
  };
  const windowObj = {
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    dispatchKey(type, code) {
      const ev = { code, preventDefault() {} };
      for (const fn of listeners.get(type) || []) fn(ev);
    },
  };

  const sandbox = {
    console,
    setTimeout,
    clearTimeout,
    document,
    window: windowObj,
    globalThis: null,
  };
  sandbox.globalThis = sandbox;
  sandbox.self = sandbox;

  const ctx = vm.createContext(sandbox);
  vm.runInContext(`${consoleJs}\nglobalThis.Console = Console;`, ctx, { filename: 'docs/console.js' });
  vm.runInContext(`${ioJs}\nglobalThis.IO = IO;`, ctx, { filename: 'docs/io.js' });

  // Mirror docs/setting.md Module setup exactly.
  const preRuns = [];
  const postRuns = [];
  sandbox.Module = {
    console: new sandbox.Console(96, 32, consoleEl),
    io: null,
    wasmBinary: wasmBytes,
    print: () => {},
    printErr: () => {},
    ms_comm: async (len, cmdPtr, resPtr) => {
      if (!sandbox.Module.io.connected()) {
        return 128;
      }
      sandbox.Module.HEAPU8[resPtr + 0] = 0xff;
      sandbox.Module.HEAPU8[resPtr + 1] = 0x00;
      sandbox.Module.HEAPU8[resPtr + 2] = 0x00;
      sandbox.Module.HEAPU8[resPtr + 3] = 0x00;
      sandbox.Module.HEAPU8[resPtr + 4] = 0x00;
      sandbox.Module.HEAPU8[resPtr + 5] = 0xff;
      let error = 0;
      for (let i = 0; i < len; ++i) {
        const result = await sandbox.Module.io.comm(sandbox.Module.HEAPU8[cmdPtr + i]);
        if (!result) {
          error = 129;
          break;
        }
        sandbox.Module.HEAPU8[resPtr + 4 * i + 6] = result[0];
        sandbox.Module.HEAPU8[resPtr + 4 * i + 7] = result[1];
        sandbox.Module.HEAPU8[resPtr + 4 * i + 8] = result[2];
        sandbox.Module.HEAPU8[resPtr + 4 * i + 9] = result[3];
      }
      return error;
    },
    bitsns: (group) => sandbox.Module.io.iocs_bitsns(group),
    preRun: () => {
      preRuns.push(true);
      sandbox.Module.console.print(0, 'A>MSCONF.X\n');
    },
    postRun: () => {
      postRuns.push(true);
      sandbox.Module.console.print(0, 'A>\n');
    },
    ...extraModule,
  };
  sandbox.Module.io = new sandbox.IO(sandbox.Module.console);

  vm.runInContext(msconfJs, ctx, { filename: 'tools/wasm/msconf.js' });

  function screenLines() {
    return children.map((el) => el.textContent);
  }
  function screenText() {
    return screenLines().join('\n');
  }
  async function waitFor(predicate, label, timeoutMs = 2000) {
    const start = Date.now();
    while (Date.now() - start < timeoutMs) {
      if (predicate()) return;
      await new Promise((r) => setTimeout(r, 10));
    }
    throw new Error(`Timed out waiting for: ${label}\n--- SCREEN ---\n${screenText()}`);
  }
  async function tapKey(code, holdMs = 35) {
    windowObj.dispatchKey('keydown', code);
    await new Promise((r) => setTimeout(r, holdMs));
    windowObj.dispatchKey('keyup', code);
    await new Promise((r) => setTimeout(r, 25));
  }
  async function tapRawBit(group, bit, holdMs = 35) {
    sandbox.Module.io.bitsns[group] |= bit;
    await new Promise((r) => setTimeout(r, holdMs));
    sandbox.Module.io.bitsns[group] &= ~bit;
    await new Promise((r) => setTimeout(r, 25));
  }

  return { sandbox, windowObj, screenLines, screenText, waitFor, tapKey, tapRawBit, preRuns, postRuns };
}

// Simulated CH559 Moonshot v2.00.0 WebSerial protocol device (matching firmware/src/command.aun)
function createVirtualMoonshotDevice() {
  const layout = new Uint8Array(70);
  // Digital row 0 (UP) -> map1=0x20 (Up), map2=0x00, rapid_fire=0
  layout[0] = 0x20;
  // Analog ch 0..5 -> default disabled (0xFF) except ch0 -> 0x00 (+ch0)
  for (let i = 0; i < 6; ++i) layout[64 + i] = i === 0 ? 0x00 : 0xff;
  const scratch = new Uint8Array(128);
  let transfer = 0;
  let transferAddr = 0;
  let transferLen = 0;
  let transferRemaining = 0;
  let committed = 0;
  let stored = 0;
  let rawDigital = [0x80, 0x01]; // UP + Dig C pressed
  let rawAnalog = [0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc];

  function comm(cmd) {
    const res = new Uint8Array(4);
    if (transfer !== 0) {
      if (transfer === 0xf0) {
        res.fill(cmd);
        transfer = 0;
      } else if (transfer === 0xf1) {
        transferAddr = (transferAddr & 0xff00) | cmd;
        res.fill(cmd);
        transfer = 0;
      } else if (transfer === 0xf2) {
        transferAddr = (transferAddr & 0x00ff) | (cmd << 8);
        res.fill(cmd);
        transfer = 0;
      } else if (transfer === 0xf3) {
        transferLen = cmd;
        res.fill(cmd);
        transfer = 0;
      } else if (transfer === 0xf4) {
        // First byte after 0xf4 is dummy (0x0b), then transferLen payload bytes
        if (transferRemaining === transferLen + 1) {
          res.fill(cmd);
        } else {
          const idx = transferLen - transferRemaining;
          scratch[transferAddr + idx] = cmd;
          res.fill(cmd);
        }
        transferRemaining--;
        if (transferRemaining === 0) transfer = 0;
      } else if (transfer === 0xf5) {
        const chunkIdx = Math.ceil(transferLen / 4) - transferRemaining;
        const base = transferAddr + chunkIdx * 4;
        res[0] = scratch[base + 0] ?? 0;
        res[1] = scratch[base + 1] ?? 0;
        res[2] = scratch[base + 2] ?? 0;
        res[3] = scratch[base + 3] ?? 0;
        transferRemaining--;
        if (transferRemaining === 0) transfer = 0;
      }
      return res;
    }

    switch (cmd) {
      case 0x00: // GET_VERSION -> 2.00.0
        res[0] = 2;
        res[1] = 0;
        res[2] = 0;
        break;
      case 0x01: // GET_STATUS digital
        res[0] = rawDigital[0];
        res[1] = rawDigital[1];
        res[2] = 0x20; // output map1 UP active
        break;
      case 0x02: // GET_STATUS analog 0..2
        res[0] = rawAnalog[0];
        res[1] = rawAnalog[1];
        res[2] = rawAnalog[2];
        break;
      case 0x03: // GET_STATUS analog 3..5
        res[0] = rawAnalog[3];
        res[1] = rawAnalog[4];
        res[2] = rawAnalog[5];
        break;
      case 0x04: // COMMIT_CONFIG
        committed++;
        res[0] = 0;
        res[1] = 0;
        res[2] = 0;
        break;
      case 0x11: // STORE_LAYOUT (scratch -> layout)
        stored++;
        layout.set(scratch.subarray(0, 70));
        res[0] = 0x46;
        res[1] = 0;
        res[2] = 0;
        break;
      case 0x12: // LOAD_LAYOUT (layout -> scratch + trailing XOR at byte 71)
        scratch.fill(0);
        scratch.set(layout, 0);
        {
          let x = 0;
          for (let i = 0; i < 70; ++i) x ^= layout[i];
          scratch[71] = x;
        }
        res[0] = 0x46;
        res[1] = 0;
        res[2] = 0;
        break;
      case 0xf0:
      case 0xf1:
      case 0xf2:
      case 0xf3:
        transfer = cmd;
        res[0] = cmd;
        res[1] = cmd;
        res[2] = cmd;
        break;
      case 0xf4:
        transfer = cmd;
        transferRemaining = transferLen + 1;
        res[0] = cmd;
        res[1] = cmd;
        res[2] = cmd;
        break;
      case 0xf5:
        transfer = cmd;
        transferRemaining = Math.ceil(transferLen / 4);
        res[0] = cmd;
        res[1] = cmd;
        res[2] = cmd;
        break;
      default:
        return null;
    }
    res[3] = cmd ^ res[0] ^ res[1] ^ res[2];
    return res;
  }

  return {
    comm,
    get layout() { return layout; },
    get committed() { return committed; },
    get stored() { return stored; },
  };
}

// ---------------------------------------------------------------------------
// Test 1: Page load (unconnected) -> matches docs/setting.md startup + Demo mode
// ---------------------------------------------------------------------------
async function testInitialUnconnectedAndDemoMode() {
  const env = createBrowserSandbox();
  await env.sandbox.Module.ready;
  await env.waitFor(() => env.postRuns.length >= 1, 'initial unconnected exit');

  const bootText = env.screenText();
  assert.match(bootText, /A>MSCONF\.X/);
  assert.match(bootText, /device not found, retrying with slow mode option/);
  assert.match(bootText, /still device not found/);
  assert.match(bootText, /A>/);

  // Now click "デモ" (same as docs/setting.md click handler!)
  env.sandbox.Module.io.demo = true;
  const demoPromise = env.sandbox.Module._main();

  await env.waitFor(
    () => env.screenText().includes('Welcome to Controller Layout Configurations!'),
    'Demo mode welcome screen'
  );

  const screen1 = env.screenText();
  assert.match(screen1, /\* Moonshot Layout Configurations \*/);
  assert.match(screen1, /MsConfig Version : 2\.00\.0/);
  assert.match(screen1, /Firmware Version : 1\.00\.0/); // Demo mode reports 1.00.0
  assert.match(screen1, /Cyber/);

  // Press 'L' to cycle label Cyber -> CPSF -> MD6B -> NORMAL
  await env.tapKey('KeyL');
  await env.waitFor(() => env.screenText().includes('CPSF'), 'CPSF label');
  await env.tapKey('KeyL');
  await env.waitFor(() => env.screenText().includes('MD6B'), 'MD6B label');
  await env.tapKey('KeyL');
  await env.waitFor(() => env.screenText().includes('NORMAL'), 'NORMAL label');

  // Press ArrowRight + Space to toggle a cell in Demo mode
  await env.tapKey('ArrowRight');
  await env.tapKey('Space');
  // Cell should flip from ○ to ● without hanging even though Demo mode doesn't implement 0x11
  await env.waitFor(() => env.screenLines()[6].includes('●'), 'flipped cell ● on row 7');

  // Restart session cleanly by clicking Demo a second time (previously broken in Emscripten!)
  const demoPromise2 = env.sandbox.Module._main();
  const code1 = await demoPromise;
  assert.equal(code1, 0, 'cancelled prior session resolves cleanly');

  await env.waitFor(
    () => env.screenText().includes('Cyber') && env.screenText().includes('Welcome to Controller Layout Configurations!'),
    'second Demo session clean restart'
  );

  // Cleanly quit with Q (not dirty yet) so the event loop exits
  await env.tapRawBit(2, 0x02); // Q
  const code2 = await demoPromise2;
  assert.equal(code2, 0, 'second Demo session exits cleanly on Q');
  assert.equal(env.sandbox.Module.console.escape, false, 'console escape parser must not stall after teardown');
  console.log('PASS: testInitialUnconnectedAndDemoMode');
}

// ---------------------------------------------------------------------------
// Test 2: Full Moonshot v2.00.0 WebSerial flow (edit, live save, status diff, dirty Q/N, S commit, Q)
// ---------------------------------------------------------------------------
async function testFullMoonshotDeviceFlow() {
  const dev = createVirtualMoonshotDevice();
  const env = createBrowserSandbox({ noInitialRun: true });
  await env.sandbox.Module.ready;

  env.sandbox.Module.io.connected = () => true;
  env.sandbox.Module.io.comm = async (cmd) => dev.comm(cmd);

  const session = env.sandbox.Module._main();
  await env.waitFor(
    () => env.screenText().includes('Firmware Version : 2.00.0') && env.screenText().includes('Welcome to Controller Layout Configurations!'),
    'Moonshot v2.00.0 screen'
  );

  // Live status polling should render raw analog values 12, 34, 56, 78, 9a, bc (lowercase %02x)
  await env.waitFor(
    () => env.screenText().includes('12') && env.screenText().includes('bc'),
    'live raw analog status rendered'
  );

  // Initial row 0 col 0 (UP->UP) has map1=0x20 -> ●; press Space to clear it (live save to device!)
  const storedBefore = dev.stored;
  await env.tapKey('Space');
  await env.waitFor(() => dev.stored > storedBefore, 'live STORE_LAYOUT on Space');
  assert.equal(dev.layout[0], 0x00, 'row 0 map1 cleared in device scratch/layout');
  assert.equal(dev.committed, 0, 'Space must not commit to flash yet');

  // Wrap up to last analog row (row 21 = Analog 5) and assign ch0 (+0)
  await env.tapKey('ArrowUp');
  await env.tapKey('ArrowRight');
  await env.tapKey('Space');
  await env.waitFor(() => dev.layout[69] === 0x00, 'analog 5 mapped to ch0 on device');

  // Press Q while dirty -> prompt should appear
  await env.tapRawBit(2, 0x02); // Q
  await env.waitFor(
    () => env.screenText().includes('Save to persistent memory before quitting? [Y/N]'),
    'dirty quit prompt'
  );

  // Press Y -> saves, commits (0x04), prints Done, and exits with code 0!
  await env.tapRawBit(2, 0x40); // Y
  const exitCode = await session;
  assert.equal(exitCode, 0, 'exit code 0 after Y commit-and-quit');
  assert.equal(dev.committed, 1, 'COMMIT_CONFIG (0x04) invoked once');
  assert.match(env.screenText(), /Save Layout to Device \.\.\. Done/);
  assert.equal(env.sandbox.Module.console.escape, false, 'console escape parser clean after Y quit');
  console.log('PASS: testFullMoonshotDeviceFlow');
}

await testInitialUnconnectedAndDemoMode();
await testFullMoonshotDeviceFlow();
console.log('ALL WASM E2E TESTS PASSED');
