// Copyright 2026 Takashi Toyoshima <toyoshim@gmail.com>. All rights reserved.
// Use of this source code is governed by a BSD-style license that can be found
// in the LICENSE file.
//
// Real Motorola 68000 machine-code simulation tests for the Aun-compiled
// Sharp X68000 Human68k executable (`tools/build/x68k/main_x68k.x`).

use moonshot_tools_sim_tests::m68k_vm::{M68kVm, StopReason, X68kBus};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn load_x68k_binary() -> Vec<u8> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let path = manifest_dir.join("../build/x68k/main_x68k.x");
    std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "failed to read compiled X68000 binary at {}: {e} (run `make -C tools msconf.x` first)",
            path.display()
        )
    })
}

/// Decodes the exact CP932 Shift-JIS glyphs used by msconf (plus ASCII/ESC) back to UTF-8
/// so tests can assert both raw CP932 bytes AND human-readable screen contents.
fn decode_msconf_cp932(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i];
        if b0 < 0x80 {
            out.push(b0 as char);
            i += 1;
            continue;
        }
        assert!(
            i + 1 < bytes.len(),
            "truncated Shift-JIS lead byte 0x{b0:02X} at offset {i}"
        );
        let b1 = bytes[i + 1];
        let ch = match (b0, b1) {
            (0x81, 0x9B) => '○',
            (0x81, 0x9C) => '●',
            (0x81, 0xA8) => '→',
            (0x81, 0xA9) => '←',
            (0x81, 0xAA) => '↑',
            (0x81, 0xAB) => '↓',
            (0x82, 0x60..=0x79) => char::from_u32(0xFF21 + (b1 - 0x60) as u32).unwrap(),
            (0x84, 0xA0) => '│',
            (0x84, 0xAA) => '━',
            (0x84, 0xAB) => '┃',
            (0x84, 0xAC) => '┏',
            (0x84, 0xAD) => '┓',
            (0x84, 0xAE) => '┛',
            (0x84, 0xAF) => '┗',
            (0x84, 0xB0) => '┣',
            (0x84, 0xB2) => '┫',
            _ => panic!("unexpected CP932 byte pair 0x{b0:02X} 0x{b1:02X} at offset {i}"),
        };
        out.push(ch);
        i += 2;
    }
    out
}

/// Bit-level Sharp X68000 8255 PPI ($E9A001 / $E9A007) + Moonshot v2.00.0 firmware simulator.
#[derive(Debug)]
enum PpiPhase {
    Idle,
    /// Saw REQ=H then REQ=L; waiting for first command bit write on $E9A007.
    ReqTriggered { low_cycle: u64 },
    /// Inside a 1-byte (2-nibble) transfer cycle; host polls LH, ACK, reads nibble.
    Nibble {
        high_half: bool,
        step: u8, // 0=return LH edge (ACK=1), 1=return ACK=0 + nibble, 2=data read
        nibble: u8,
    },
    /// Waiting for final LH == 0 after all bytes are sent.
    EndWait { step: u8 },
}

#[derive(Debug)]
struct VirtualMoonshotPpi {
    enabled: bool,
    req_high: bool,
    phase: PpiPhase,
    tx_bits: u16,
    tx_bit_count: u8,
    bytes_left_in_block: u8,
    in_extended: bool,
    resp_queue: VecDeque<u8>,
    // Protocol device state
    layout: [u8; 70],
    scratch: [u8; 128],
    transfer: u8,
    transfer_addr: usize,
    transfer_len: usize,
    transfer_rem: usize,
    // Verification counters
    transactions: usize,
    min_req_low_insts: u64,
    stored_count: usize,
    committed_count: usize,
    raw_digital: [u8; 2],
    raw_analog: [u8; 6],
}

impl VirtualMoonshotPpi {
    fn new(enabled: bool) -> Self {
        let mut layout = [0u8; 70];
        layout[0] = 0x20; // UP -> Up
        for i in 0..6 {
            layout[64 + i] = if i == 0 { 0x00 } else { 0xFF };
        }
        Self {
            enabled,
            req_high: true,
            phase: PpiPhase::Idle,
            tx_bits: 0,
            tx_bit_count: 0,
            bytes_left_in_block: 0,
            in_extended: false,
            resp_queue: VecDeque::new(),
            layout,
            scratch: [0; 128],
            transfer: 0,
            transfer_addr: 0,
            transfer_len: 0,
            transfer_rem: 0,
            transactions: 0,
            min_req_low_insts: u64::MAX,
            stored_count: 0,
            committed_count: 0,
            raw_digital: [0x80, 0x01],
            raw_analog: [0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC],
        }
    }

    fn exec_command(&mut self, cmd: u8) -> [u8; 4] {
        let mut res = [0u8; 4];
        if self.transfer != 0 {
            match self.transfer {
                0xF0 => {
                    res = [cmd; 4];
                    self.transfer = 0;
                }
                0xF1 => {
                    self.transfer_addr = (self.transfer_addr & 0xFF00) | (cmd as usize);
                    res = [cmd; 4];
                    self.transfer = 0;
                }
                0xF2 => {
                    self.transfer_addr = (self.transfer_addr & 0x00FF) | ((cmd as usize) << 8);
                    res = [cmd; 4];
                    self.transfer = 0;
                }
                0xF3 => {
                    self.transfer_len = cmd as usize;
                    res = [cmd; 4];
                    self.transfer = 0;
                }
                0xF4 => {
                    if self.transfer_rem <= self.transfer_len {
                        let idx = self.transfer_len - self.transfer_rem;
                        self.scratch[self.transfer_addr + idx] = cmd;
                    }
                    res = [cmd; 4];
                    self.transfer_rem -= 1;
                    if self.transfer_rem == 0 {
                        self.transfer = 0;
                    }
                }
                0xF5 => {
                    let total_chunks = self.transfer_len.div_ceil(4);
                    let chunk_idx = total_chunks - self.transfer_rem;
                    let base = self.transfer_addr + chunk_idx * 4;
                    for i in 0..4 {
                        res[i] = *self.scratch.get(base + i).unwrap_or(&0);
                    }
                    self.transfer_rem -= 1;
                    if self.transfer_rem == 0 {
                        self.transfer = 0;
                    }
                }
                other => panic!("unexpected transfer state 0x{other:02X}"),
            }
            return res;
        }

        match cmd {
            0x00 => {
                // GET_VERSION -> 2.00.0
                res[0] = 2;
                res[1] = 0;
                res[2] = 0;
            }
            0x01 => {
                res[0] = self.raw_digital[0];
                res[1] = self.raw_digital[1];
                res[2] = 0x20;
            }
            0x02 => {
                res[0] = self.raw_analog[0];
                res[1] = self.raw_analog[1];
                res[2] = self.raw_analog[2];
            }
            0x03 => {
                res[0] = self.raw_analog[3];
                res[1] = self.raw_analog[4];
                res[2] = self.raw_analog[5];
            }
            0x04 => {
                self.committed_count += 1;
                res[0] = 0;
                res[1] = 0;
                res[2] = 0;
            }
            0x11 => {
                self.stored_count += 1;
                self.layout.copy_from_slice(&self.scratch[0..70]);
                res[0] = 0x46;
                res[1] = 0;
                res[2] = 0;
            }
            0x12 => {
                self.scratch.fill(0);
                self.scratch[0..70].copy_from_slice(&self.layout);
                let mut x = 0u8;
                for &b in &self.layout {
                    x ^= b;
                }
                self.scratch[71] = x;
                res[0] = 0x46;
                res[1] = 0;
                res[2] = 0;
            }
            0xF0..=0xF3 => {
                self.transfer = cmd;
                res = [cmd, cmd, cmd, 0];
            }
            0xF4 => {
                self.transfer = cmd;
                self.transfer_rem = self.transfer_len + 1;
                res = [cmd, cmd, cmd, 0];
            }
            0xF5 => {
                self.transfer = cmd;
                self.transfer_rem = self.transfer_len.div_ceil(4);
                res = [cmd, cmd, cmd, 0];
            }
            other => panic!("unexpected Moonshot command 0x{other:02X}"),
        }
        res[3] = cmd ^ res[0] ^ res[1] ^ res[2];
        res
    }

    fn start_next_half(&mut self, bit: u16, high_half: bool) {
        self.tx_bits = (self.tx_bits << 1) | bit;
        self.tx_bit_count += 1;
        let byte = if !high_half {
            *self.resp_queue.front().expect("response byte missing")
        } else {
            self.resp_queue.pop_front().expect("response byte missing")
        };
        let nibble = if !high_half { (byte >> 4) & 0x0F } else { byte & 0x0F };
        self.phase = PpiPhase::Nibble {
            high_half,
            step: 0,
            nibble,
        };
    }

    fn write_ctrl(&mut self, val: u8, sr: u16, cycles: u64) {
        assert_eq!(
            sr & 0x2700,
            0x2700,
            "8255 PPI accessed without supervisor+IRQ mask (SR=0x{sr:04X})"
        );
        let new_req_high = match val {
            0x09 => true,
            0x08 => false,
            _ => panic!("unexpected PPI_CTRL write 0x{val:02X}"),
        };
        if !self.enabled {
            self.req_high = new_req_high;
            return;
        }
        match self.phase {
            PpiPhase::Idle => {
                if self.req_high && !new_req_high {
                    self.phase = PpiPhase::ReqTriggered { low_cycle: cycles };
                    self.tx_bits = 0;
                    self.tx_bit_count = 0;
                    self.in_extended = false;
                    self.resp_queue.clear();
                    // Initial 6 CyberStick bytes
                    self.resp_queue.extend([0xFF, 0x80, 0x80, 0x00, 0x00, 0xFF]);
                    self.bytes_left_in_block = 6;
                }
            }
            PpiPhase::ReqTriggered { low_cycle } => {
                // First bit of the 12-bit CyberStick/Moonshot header written to REQ!
                let held = cycles.saturating_sub(low_cycle);
                if held < self.min_req_low_insts {
                    self.min_req_low_insts = held;
                }
                self.transactions += 1;
                self.start_next_half(u16::from(new_req_high), false);
            }
            PpiPhase::Nibble {
                high_half, step, ..
            } => {
                assert_eq!(
                    step, 3,
                    "host changed REQ before completing current nibble (high_half={high_half}, step={step})"
                );
                if !high_half {
                    // Transition low nibble -> high nibble of the same byte
                    self.start_next_half(u16::from(new_req_high), true);
                } else {
                    // Completed a full byte; check if block finished!
                    self.bytes_left_in_block -= 1;
                    if self.bytes_left_in_block == 0 {
                        if !self.in_extended {
                            if (self.tx_bits >> 8) == 0x0A {
                                self.in_extended = true;
                                let cmd = (self.tx_bits & 0xFF) as u8;
                                let resp = self.exec_command(cmd);
                                self.resp_queue.extend(resp);
                                self.bytes_left_in_block = 4;
                                self.tx_bits = 0;
                                self.tx_bit_count = 0;
                                self.start_next_half(u16::from(new_req_high), false);
                            } else {
                                self.phase = PpiPhase::EndWait { step: 0 };
                            }
                        } else {
                            let next_cmd = (self.tx_bits & 0xFF) as u8;
                            if self.transfer != 0 || next_cmd != 0xFF {
                                let resp = self.exec_command(next_cmd);
                                self.resp_queue.extend(resp);
                                self.bytes_left_in_block = 4;
                                self.tx_bits = 0;
                                self.tx_bit_count = 0;
                                self.start_next_half(u16::from(new_req_high), false);
                            } else {
                                self.phase = PpiPhase::EndWait { step: 0 };
                            }
                        }
                    } else {
                        self.start_next_half(u16::from(new_req_high), false);
                    }
                }
            }
            PpiPhase::EndWait { .. } => {
                assert!(new_req_high, "expected REQ=HIGH at transaction end");
                self.phase = PpiPhase::Idle;
            }
        }
        self.req_high = new_req_high;
    }

    fn read_port_a(&mut self, sr: u16) -> u8 {
        assert_eq!(
            sr & 0x2700,
            0x2700,
            "8255 PPI Port A read without supervisor+IRQ mask (SR=0x{sr:04X})"
        );
        if !self.enabled {
            return 0xFF; // Pulled high -> LH=1, ACK=1 -> timeout cleanly
        }
        match &mut self.phase {
            PpiPhase::Nibble {
                high_half,
                step,
                nibble,
            } => {
                let lh_bit = if *high_half { 0x20 } else { 0x00 };
                let val = match *step {
                    0 => {
                        // First poll: LH valid, ACK still HIGH (1)
                        *step = 1;
                        lh_bit | 0x40 | *nibble
                    }
                    1 => {
                        // Second poll: ACK drops LOW (0)
                        *step = 2;
                        lh_bit | *nibble
                    }
                    2 => {
                        // Data read: return nibble with ACK=0, ready for next REQ write
                        *step = 3;
                        let out = lh_bit | *nibble;
                        // If this was the very last high nibble of the last extended block
                        // AND tx_bits == 0xFF with transfer == 0, transition to EndWait immediately
                        // because x68k_ms_comm does NOT write REQ before __ms_end_lh!
                        if *high_half
                            && self.bytes_left_in_block == 1
                            && self.in_extended
                            && self.transfer == 0
                            && (self.tx_bits & 0xFF) == 0xFF
                        {
                            self.bytes_left_in_block = 0;
                            self.phase = PpiPhase::EndWait { step: 0 };
                        }
                        return out;
                    }
                    _ => lh_bit | *nibble,
                };
                val
            }
            PpiPhase::EndWait { step } => {
                if *step == 0 {
                    *step = 1;
                    0x6F // LH=1 briefly
                } else {
                    0x4F // LH=0 -> triggers __ms_end_ok!
                }
            }
            _ => 0xFF,
        }
    }
}

/// Virtual X68000 Z Joypad Mapper Z MMIO ($ECD000..$ECD006).
#[derive(Debug)]
struct VirtualMapperZ {
    enabled: bool,
    feature: u16,
    addr: u16,
    regs: [u16; 128],
    commit_count: usize,
}

impl VirtualMapperZ {
    fn new(enabled: bool) -> Self {
        let mut regs = [0u16; 128];
        regs[0] = 2; // Cyber layout mode
        regs[16] = 0x2000; // Digital row 0 (UP) -> map1=0x20, map2=0x00
        for i in 0..6 {
            regs[48 + i] = if i == 0 { 0x0000 } else { 0x00FF };
        }
        regs[64] = 0x8001; // raw digital UP + DigC
        regs[96] = 0xFFFF; // cyber output idle
        regs[104] = 0x12;
        regs[105] = 0x34;
        regs[106] = 0x56;
        regs[107] = 0x78;
        Self {
            enabled,
            feature: if enabled { 0x5112 } else { 0xFFFF }, // v1.01.2
            addr: 0,
            regs,
            commit_count: 0,
        }
    }
}

#[derive(Debug)]
struct SharedState {
    ppi: VirtualMoonshotPpi,
    mapper: VirtualMapperZ,
    stdout_raw: Vec<u8>,
    stderr_raw: Vec<u8>,
    super_enters: usize,
    super_leaves: usize,
    kflush_calls: usize,
    // Scripted key presses: each entry is (group, mask) held for 1 full poll cycle, then released
    key_script: VecDeque<Option<(u8, u8)>>,
    active_key: Option<(u8, u8)>,
    polls_in_frame: u8,
}

struct X68kTestBus {
    state: Arc<Mutex<SharedState>>,
}

impl X68kBus for X68kTestBus {
    fn mmio_read8(&mut self, addr: u32, sr: u16, _cycles: u64) -> u8 {
        let mut st = self.state.lock().unwrap();
        match addr {
            0x00E9_A001 => st.ppi.read_port_a(sr),
            _ => 0xFF,
        }
    }

    fn mmio_read16(&mut self, addr: u32, _sr: u16, _cycles: u64) -> u16 {
        let st = self.state.lock().unwrap();
        match addr {
            0x00EC_D000 => st.mapper.feature,
            0x00EC_D004 => {
                if st.mapper.enabled {
                    st.mapper.regs[(st.mapper.addr as usize) & 0x7F]
                } else {
                    0xFFFF
                }
            }
            _ => 0xFFFF,
        }
    }

    fn mmio_write8(&mut self, addr: u32, val: u8, sr: u16, cycles: u64) {
        let mut st = self.state.lock().unwrap();
        if addr == 0x00E9_A007 {
            st.ppi.write_ctrl(val, sr, cycles);
        }
    }

    fn mmio_write16(&mut self, addr: u32, val: u16, _sr: u16, _cycles: u64) {
        let mut st = self.state.lock().unwrap();
        if !st.mapper.enabled {
            return;
        }
        match addr {
            0x00EC_D002 => st.mapper.addr = val,
            0x00EC_D004 => {
                let a = (st.mapper.addr as usize) & 0x7F;
                st.mapper.regs[a] = val;
            }
            0x00EC_D006 => {
                if val == 1 {
                    st.mapper.commit_count += 1;
                }
            }
            _ => {}
        }
    }

    fn dos_call(
        &mut self,
        op: u16,
        sp: u32,
        sr: &mut u16,
        mem: &[u8],
        base: u32,
    ) -> Option<u32> {
        let rd16 = |addr: u32| -> u16 {
            let off = (addr - base) as usize;
            u16::from_be_bytes([mem[off], mem[off + 1]])
        };
        let rd32 = |addr: u32| -> u32 {
            let off = (addr - base) as usize;
            u32::from_be_bytes([mem[off], mem[off + 1], mem[off + 2], mem[off + 3]])
        };
        let mut st = self.state.lock().unwrap();
        match op {
            0xFF20 => {
                // _SUPER(ssp)
                let arg = rd32(sp);
                if arg == 0 {
                    st.super_enters += 1;
                    *sr |= 0x2000;
                    Some(0x0001_0000) // non-zero saved SSP
                } else {
                    st.super_leaves += 1;
                    *sr &= !0x2000;
                    Some(0)
                }
            }
            0xFF40 => {
                // _WRITE(handle: u16, buf: u32, len: u32)
                let handle = rd16(sp);
                let ptr = rd32(sp + 2);
                let len = rd32(sp + 6) as usize;
                let off = (ptr - base) as usize;
                let slice = &mem[off..off + len];
                match handle {
                    1 => st.stdout_raw.extend_from_slice(slice),
                    2 => st.stderr_raw.extend_from_slice(slice),
                    _ => {}
                }
                Some(len as u32)
            }
            0xFF0C => {
                // _KFLUSH(mode: u16)
                st.kflush_calls += 1;
                Some(0)
            }
            _ => None,
        }
    }

    fn iocs_call(&mut self, func_no: u32, arg1: u32) -> Option<u32> {
        let mut st = self.state.lock().unwrap();
        if func_no == 0x04 {
            // _BITSNS(group): poll_bitsns_packed queries 6 groups per frame (7, 6, 5, 4, 3, 2)
            let group = arg1 as u8;
            if group == 7 {
                // Start of a new frame: advance scripted key queue
                st.active_key = st.key_script.pop_front().flatten();
                st.polls_in_frame = 0;
            }
            st.polls_in_frame += 1;
            let ret = match st.active_key {
                Some((g, mask)) if g == group => mask as u32,
                _ => 0,
            };
            return Some(ret);
        }
        None
    }
}

fn run_msconf_x(
    load_base: u32,
    ppi_enabled: bool,
    mapper_enabled: bool,
    keys: &[Option<(u8, u8)>],
    max_cycles: u64,
) -> (StopReason, u16, SharedState) {
    let x = load_x68k_binary();
    let state = Arc::new(Mutex::new(SharedState {
        ppi: VirtualMoonshotPpi::new(ppi_enabled),
        mapper: VirtualMapperZ::new(mapper_enabled),
        stdout_raw: Vec::new(),
        stderr_raw: Vec::new(),
        super_enters: 0,
        super_leaves: 0,
        kflush_calls: 0,
        key_script: keys.iter().copied().collect(),
        active_key: None,
        polls_in_frame: 0,
    }));

    let mut vm = M68kVm::new();
    vm.load_x68k_x(&x, load_base)
        .expect("load & relocate main_x68k.x");
    vm.set_bus(Box::new(X68kTestBus {
        state: Arc::clone(&state),
    }));

    let stop = vm.run(max_cycles);
    let final_sr = vm.sr;
    drop(vm);
    let final_state = Arc::try_unwrap(state).unwrap().into_inner().unwrap();
    (stop, final_sr, final_state)
}

#[test]
fn test_no_device_exits_with_code_1_and_restores_supervisor() {
    let (stop, final_sr, st) = run_msconf_x(0x0004_2000, false, false, &[], 5_000_000);
    assert_eq!(stop, StopReason::DosExit(1));
    assert_eq!(st.super_enters, 1, "must enter supervisor mode once");
    assert_eq!(st.super_leaves, 1, "must restore user mode before exit");
    assert_eq!(final_sr & 0x2000, 0, "must return to user mode");

    let stderr = decode_msconf_cp932(&st.stderr_raw);
    assert!(
        stderr.contains("Moonshot (1): device not found, retrying with slow mode option\r\n"),
        "stderr was: {stderr:?}"
    );
    assert!(
        stderr.contains("Moonshot (1): still device not found\r\n"),
        "stderr was: {stderr:?}"
    );
}

#[test]
fn test_moonshot_ppi_extended_protocol_edit_save_commit_and_quit() {
    // Key sequence (each key press followed by None release for edge detection):
    //   Space (flip UP->Up off + live save to device),
    //   L (Cyber -> CPSF),
    //   Q (dirty prompt),
    //   Y (save + commit 0x04 + quit)
    let keys = [
        None,
        Some((6, 0x20)), // Space
        None,
        Some((4, 0x40)), // L
        None,
        Some((2, 0x02)), // Q
        None,
        Some((2, 0x40)), // Y
        None,
    ];
    let (stop, final_sr, st) = run_msconf_x(0x0004_2000, true, false, &keys, 5_000_000);
    assert_eq!(stop, StopReason::DosExit(0));
    assert_eq!(st.super_enters, 1);
    assert_eq!(st.super_leaves, 1);
    assert_eq!(final_sr & 0x2000, 0);
    assert_eq!(st.kflush_calls, 1, "teardown must call DOS _KFLUSH");

    // Verify real 8255 PPI hardware timing and protocol operations!
    assert!(
        st.ppi.transactions >= 5,
        "expected >=5 PPI transactions, got {}",
        st.ppi.transactions
    );
    assert!(
        st.ppi.min_req_low_insts >= 10,
        "REQ LOW trigger pulse too short: {} instructions",
        st.ppi.min_req_low_insts
    );
    assert_eq!(st.ppi.layout[0], 0x00, "Space must have cleared UP->Up bit");
    assert_eq!(
        st.ppi.stored_count, 2,
        "expected 2 STORE_LAYOUT calls (live Space + Y commit)"
    );
    assert_eq!(
        st.ppi.committed_count, 1,
        "expected 1 COMMIT_CONFIG (0x04) call on Y"
    );

    // Verify CP932 Shift-JIS stdout bytes!
    assert!(
        st.stdout_raw.windows(2).any(|w| w == [0x84, 0xAC]),
        "stdout must contain CP932 ┏ (0x84 0xAC)"
    );
    assert!(
        st.stdout_raw.windows(2).any(|w| w == [0x81, 0x9C]),
        "stdout must contain CP932 ● (0x81 0x9C)"
    );
    assert!(
        st.stdout_raw.windows(2).any(|w| w == [0x81, 0xAA]),
        "stdout must contain CP932 ↑ (0x81 0xAA)"
    );
    let stdout = decode_msconf_cp932(&st.stdout_raw);
    assert!(stdout.contains("* Moonshot Layout Configurations *"));
    assert!(stdout.contains("2.00.0"));
    assert!(stdout.contains("CPSF >"));
    assert!(stdout.contains("Save to persistent memory before quitting? [Y/N]"));
    assert!(stdout.contains("Save Layout to Device ... Done"));
    assert!(stdout.contains("\x1b[>5l"), "teardown must re-enable cursor");
}

#[test]
fn test_joypad_mapper_z_fallback_and_mmio_roundtrip() {
    // PPI silent -> falls back to Joypad Mapper Z ($ECD000 = 0x5112 -> v1.01.2).
    // Keys: Up (wrap to Ana6), Space (flip polarity + -> -), Right + Space (map to ch0),
    //       L (layout mode 2 -> 3 MagPad), S (commit via $ECD006=1), Q (clean quit)
    let keys = [
        None,
        Some((7, 0x10)), // Up -> wrap to Ana6 (index 5)
        None,
        Some((6, 0x20)), // Space -> flip polarity bit 2 (0xFF ^ 4 = 0xFB)
        None,
        Some((7, 0x20)), // Right -> col 1 (ch0)
        None,
        Some((6, 0x20)), // Space -> assign ch0 (0x00)
        None,
        Some((4, 0x40)), // L -> layout mode 2 -> 3 (MagPad)
        None,
        Some((3, 0x80)), // S -> commit
        None,
        Some((2, 0x02)), // Q -> clean quit (dirty cleared by S)
        None,
    ];
    let (stop, final_sr, st) = run_msconf_x(0x0004_2000, false, true, &keys, 5_000_000);
    assert_eq!(stop, StopReason::DosExit(0));
    assert_eq!(st.super_enters, 1);
    assert_eq!(st.super_leaves, 1);
    assert_eq!(final_sr & 0x2000, 0);
    assert_eq!(st.mapper.regs[0], 3, "layout mode updated to 3 (MagPad)");
    assert_eq!(
        st.mapper.regs[48 + 5],
        0x0000,
        "Ana6 mapped to ch0 in Mapper Z MMIO"
    );
    assert_eq!(st.mapper.commit_count, 1, "S must trigger $ECD006 = 1");

    let stdout = decode_msconf_cp932(&st.stdout_raw);
    assert!(stdout.contains("* X68000 Z Layout Configurations *"));
    assert!(stdout.contains("1.01.2"));
    assert!(stdout.contains("MagPad>"));
    assert!(stdout.contains("Save Layout to Device ... Done"));
    assert!(stdout.contains("Quit"));
}

#[test]
fn test_relocation_at_multiple_load_bases() {
    let keys = [None, Some((2, 0x02)), None]; // Immediate Q quit
    for load_base in [0x0004_2000u32, 0x000A_8000u32] {
        let (stop, final_sr, st) = run_msconf_x(load_base, true, false, &keys, 5_000_000);
        assert_eq!(
            stop,
            StopReason::DosExit(0),
            "load_base=0x{load_base:08X} failed"
        );
        assert_eq!(final_sr & 0x2000, 0);
        assert!(st.ppi.transactions >= 2);
        let stdout = decode_msconf_cp932(&st.stdout_raw);
        assert!(stdout.contains("* Moonshot Layout Configurations *"));
        assert!(stdout.contains("Quit"));
    }
}

fn extract_byte_string_literals(src: &str) -> Vec<Vec<u8>> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < bytes.len() {
        // Skip line comments
        if bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'b' && bytes[i + 1] == b'"' {
            i += 2;
            let mut lit = Vec::new();
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' {
                    i += 1;
                    match bytes[i] {
                        b'r' => {
                            lit.push(b'\r');
                            i += 1;
                        }
                        b'n' => {
                            lit.push(b'\n');
                            i += 1;
                        }
                        b'"' => {
                            lit.push(b'"');
                            i += 1;
                        }
                        b'\\' => {
                            lit.push(b'\\');
                            i += 1;
                        }
                        b'x' => {
                            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap();
                            lit.push(u8::from_str_radix(hex, 16).unwrap());
                            i += 3;
                        }
                        other => panic!("unexpected escape \\{}", other as char),
                    }
                } else {
                    lit.push(bytes[i]);
                    i += 1;
                }
            }
            i += 1; // closing '"'
            out.push(lit);
        } else {
            i += 1;
        }
    }
    out
}

#[test]
fn test_x68k_cp932_resources_match_utf8_resources_exactly() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let utf8_src = std::fs::read_to_string(manifest_dir.join("../src/platform/utf8/ui_res.aun"))
        .expect("read utf8/ui_res.aun");
    let x68k_src = std::fs::read_to_string(manifest_dir.join("../src/platform/x68k/ui_res.aun"))
        .expect("read x68k/ui_res.aun");

    let utf8_lits = extract_byte_string_literals(&utf8_src);
    let x68k_lits = extract_byte_string_literals(&x68k_src);
    assert_eq!(
        utf8_lits.len(),
        x68k_lits.len(),
        "resource literal count mismatch between utf8 and x68k ui_res.aun"
    );
    assert!(utf8_lits.len() >= 35, "expected all UI resource literals");

    for (idx, (u_bytes, x_bytes)) in utf8_lits.iter().zip(x68k_lits.iter()).enumerate() {
        let u_str = std::str::from_utf8(u_bytes).unwrap();
        let expected_crlf = u_str.replace('\n', "\r\n");
        let decoded_x = decode_msconf_cp932(x_bytes);
        assert_eq!(
            decoded_x, expected_crlf,
            "UI resource literal #{idx} mismatch between utf8 and x68k"
        );
    }
}
