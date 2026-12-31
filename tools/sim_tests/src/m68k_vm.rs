//! Lightweight built-in Motorola 68000 big-endian VM for `aun-m68k` E2E tests.
//!
//! Enforces real 68000 even-alignment on 16-bit/32-bit accesses, supports ROM (`$000000..`),
//! 64 KiB Work RAM (`$FF0000..$FFFFFF`), Mega Drive VDP/PSG/TMSS I/O capture, and Level 1..7 IRQs.
#![allow(dead_code)]

use std::cell::RefCell;

const FLAG_C: u16 = 0x0001;
const FLAG_V: u16 = 0x0002;
const FLAG_Z: u16 = 0x0004;
const FLAG_N: u16 = 0x0008;
const FLAG_X: u16 = 0x0010;

pub trait X68kBus {
    fn mmio_read8(&mut self, addr: u32, sr: u16, cycles: u64) -> u8 {
        let _ = (addr, sr, cycles);
        0xFF
    }
    fn mmio_read16(&mut self, addr: u32, sr: u16, cycles: u64) -> u16 {
        let hi = self.mmio_read8(addr, sr, cycles) as u16;
        let lo = self.mmio_read8(addr + 1, sr, cycles) as u16;
        (hi << 8) | lo
    }
    fn mmio_write8(&mut self, addr: u32, val: u8, sr: u16, cycles: u64) {
        let _ = (addr, val, sr, cycles);
    }
    fn mmio_write16(&mut self, addr: u32, val: u16, sr: u16, cycles: u64) {
        self.mmio_write8(addr, (val >> 8) as u8, sr, cycles);
        self.mmio_write8(addr + 1, (val & 0xFF) as u8, sr, cycles);
    }
    fn dos_call(
        &mut self,
        op: u16,
        sp: u32,
        sr: &mut u16,
        mem: &[u8],
        base: u32,
    ) -> Option<u32> {
        let _ = (op, sp, sr, mem, base);
        None
    }
    fn iocs_call(&mut self, func_no: u32, arg1: u32) -> Option<u32> {
        let _ = (func_no, arg1);
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    HaltLoop(u32),
    DosExit(u16),
    CycleLimit,
}

#[derive(Debug, Clone, Copy)]
pub struct X68kHeaderInfo {
    pub base_addr: u32,
    pub entry_addr: u32,
    pub text_size: u32,
    pub data_size: u32,
    pub bss_size: u32,
    pub reloc_size: u32,
    pub sym_size: u32,
}

pub struct M68kVm {
    pub d: [u32; 8],
    pub a: [u32; 8],
    pub pc: u32,
    pub sr: u16,
    pub rom: Vec<u8>,
    pub ram: [u8; 65536],
    pub x68k_base: u32,
    pub x68k_mem: Vec<u8>,
    pub x68k_mmio_writes: Vec<(u32, u32, u8)>,
    pub x68k_iocs_calls: Vec<(u32, u32)>,
    pub x68k_dos_calls: Vec<(u16, u32, u32)>,
    pub x68k_vectors: std::collections::HashMap<u16, u32>,
    pub vdp_writes: Vec<(u32, u32, u8)>, // (addr, val, size_bytes)
    pub psg_writes: Vec<u8>,
    pub tmss_written: bool,
    pub cycles: u64,
    pub bus: Option<RefCell<Box<dyn X68kBus>>>,
}

impl M68kVm {
    pub fn new() -> Self {
        Self {
            d: [0; 8],
            a: [0; 8],
            pc: 0,
            sr: 0x2700,
            rom: Vec::new(),
            ram: [0; 65536],
            x68k_base: 0,
            x68k_mem: Vec::new(),
            x68k_mmio_writes: Vec::new(),
            x68k_iocs_calls: Vec::new(),
            x68k_dos_calls: Vec::new(),
            x68k_vectors: std::collections::HashMap::new(),
            vdp_writes: Vec::new(),
            psg_writes: Vec::new(),
            tmss_written: false,
            cycles: 0,
            bus: None,
        }
    }

    pub fn set_bus(&mut self, bus: Box<dyn X68kBus>) {
        self.bus = Some(RefCell::new(bus));
    }

    pub fn load_rom(&mut self, rom: &[u8]) -> Result<(), String> {
        if rom.len() < 8 {
            return Err("ROM too small for 68000 vectors".to_string());
        }
        self.rom = rom.to_vec();
        self.ram = [0; 65536];
        self.x68k_base = 0;
        self.x68k_mem.clear();
        self.a[7] = self.read32(0);
        self.pc = self.read32(4);
        self.sr = 0x2700;
        Ok(())
    }

    /// Loads and relocates a Sharp X68000 Human68k `.X` executable at `load_base` (user mode,
    /// SR = 0x0000), intentionally pre-filling `.bss` with 0xAA to verify startup zero-clear.
    pub fn load_x68k_x(&mut self, x: &[u8], load_base: u32) -> Result<X68kHeaderInfo, String> {
        if x.len() < 64 || &x[0..2] != b"HU" {
            return Err("invalid Human68k .X header".to_string());
        }
        let rd32 = |off: usize| u32::from_be_bytes(x[off..off + 4].try_into().unwrap());
        let info = X68kHeaderInfo {
            base_addr: rd32(0x04),
            entry_addr: rd32(0x08),
            text_size: rd32(0x0C),
            data_size: rd32(0x10),
            bss_size: rd32(0x14),
            reloc_size: rd32(0x18),
            sym_size: rd32(0x1C),
        };
        let payload_len = (info.text_size + info.data_size) as usize;
        let reloc_end = 64 + payload_len + info.reloc_size as usize;
        if x.len() < reloc_end {
            return Err("truncated Human68k .X file".to_string());
        }
        let stack_len = 4096usize;
        let total_mem = payload_len + info.bss_size as usize + stack_len;
        let mut mem = vec![0xAAu8; total_mem];
        mem[..payload_len].copy_from_slice(&x[64..64 + payload_len]);

        // Apply Human68k .X relocation table.
        let slide = load_base.wrapping_sub(info.base_addr);
        let rtab = &x[64 + payload_len..reloc_end];
        let mut rpos = 0usize;
        let mut loc = 0usize;
        while rpos < rtab.len() {
            let w = u16::from_be_bytes([rtab[rpos], rtab[rpos + 1]]);
            rpos += 2;
            let delta = if w == 0x0001 {
                let d = u32::from_be_bytes(rtab[rpos..rpos + 4].try_into().unwrap());
                rpos += 4;
                assert_eq!(d & 1, 0, "unexpected odd 32-bit delta in .X reloc table");
                d as usize
            } else {
                assert_eq!(w & 1, 0, "unexpected odd 16-bit delta in .X reloc table");
                w as usize
            };
            loc += delta;
            let cur = u32::from_be_bytes(mem[loc..loc + 4].try_into().unwrap());
            mem[loc..loc + 4].copy_from_slice(&cur.wrapping_add(slide).to_be_bytes());
        }

        self.rom.clear();
        self.x68k_base = load_base;
        self.x68k_mem = mem;
        self.x68k_mmio_writes.clear();
        self.x68k_iocs_calls.clear();
        self.x68k_dos_calls.clear();
        self.x68k_vectors.clear();
        self.pc = load_base.wrapping_add(info.entry_addr.wrapping_sub(info.base_addr));
        self.a[7] = load_base.wrapping_add(total_mem as u32);
        self.sr = 0x0000; // User mode
        Ok(info)
    }

    /// Invokes a dynamically installed X68000 interrupt handler via hardware exception frame
    /// (pushes sentinel PC + SR, jumps to `x68k_vectors[&vec]`, runs until `RTE` returns).
    pub fn invoke_x68k_vector(&mut self, vec: u16, max_cycles: u64) {
        let handler = *self
            .x68k_vectors
            .get(&vec)
            .unwrap_or_else(|| panic!("X68000 vector 0x{vec:02X} not installed"));
        let sentinel_pc = 0x0000_0004u32;
        let saved_pc = self.pc;
        let saved_sr = self.sr;
        self.push32(sentinel_pc);
        self.push16(saved_sr);
        self.sr |= 0x2000; // supervisor during ISR
        self.pc = handler;
        let target = self.cycles.saturating_add(max_cycles);
        while self.cycles < target && self.pc != sentinel_pc {
            let stop = self.run(1);
            if matches!(stop, StopReason::DosExit(_) | StopReason::HaltLoop(_)) {
                panic!("X68000 ISR stopped unexpectedly with {stop:?}");
            }
        }
        assert_eq!(self.pc, sentinel_pc, "X68000 ISR did not return via RTE");
        assert_eq!(self.sr, saved_sr, "X68000 ISR did not restore SR via RTE");
        self.pc = saved_pc;
    }

    pub fn trigger_irq(&mut self, level: u8) {
        let mask = ((self.sr >> 8) & 7) as u8;
        if level != 7 && level <= mask {
            return;
        }
        let old_sr = self.sr;
        self.sr = (self.sr & !0x0700) | 0x2000 | ((level as u16) << 8);
        self.push32(self.pc);
        self.push16(old_sr);
        let vec_addr = (24 + level as u32) * 4;
        self.pc = self.read32(vec_addr);
    }

    pub fn read8(&self, addr: u32) -> u8 {
        let a = addr & 0x00FF_FFFF;
        if self.x68k_base != 0
            && a >= self.x68k_base
            && (a - self.x68k_base) < self.x68k_mem.len() as u32
        {
            self.x68k_mem[(a - self.x68k_base) as usize]
        } else if (0xE80000..=0xEFFFFF).contains(&a) {
            if let Some(bus) = &self.bus {
                bus.borrow_mut().mmio_read8(a, self.sr, self.cycles)
            } else {
                0xFF
            }
        } else if a >= 0xFF0000 {
            self.ram[(a - 0xFF0000) as usize]
        } else if (0xC00004..=0xC00007).contains(&a) {
            // VDP status: VBlank bit 3 ($0008) set for polling.
            if a & 1 == 1 { 0x08 } else { 0x34 }
        } else if (a as usize) < self.rom.len() {
            self.rom[a as usize]
        } else {
            0
        }
    }

    pub fn read16(&self, addr: u32) -> u16 {
        assert_eq!(
            addr & 1,
            0,
            "68000 address error: odd read16 at 0x{addr:08X}"
        );
        let a = addr & 0x00FF_FFFF;
        if (0xE80000..=0xEFFFFF).contains(&a)
            && let Some(bus) = &self.bus
        {
            return bus.borrow_mut().mmio_read16(a, self.sr, self.cycles);
        }
        let hi = self.read8(addr) as u16;
        let lo = self.read8(addr + 1) as u16;
        (hi << 8) | lo
    }

    pub fn read32(&self, addr: u32) -> u32 {
        assert_eq!(
            addr & 1,
            0,
            "68000 address error: odd read32 at 0x{addr:08X}"
        );
        let hi = self.read16(addr) as u32;
        let lo = self.read16(addr + 2) as u32;
        (hi << 16) | lo
    }

    pub fn write8(&mut self, addr: u32, val: u8) {
        let a = addr & 0x00FF_FFFF;
        if self.x68k_base != 0
            && a >= self.x68k_base
            && (a - self.x68k_base) < self.x68k_mem.len() as u32
        {
            self.x68k_mem[(a - self.x68k_base) as usize] = val;
        } else if (0xE80000..=0xEFFFFF).contains(&a) {
            self.x68k_mmio_writes.push((a, val as u32, 1));
            if let Some(bus) = &self.bus {
                bus.borrow_mut().mmio_write8(a, val, self.sr, self.cycles);
            }
        } else if a >= 0xFF0000 {
            self.ram[(a - 0xFF0000) as usize] = val;
        } else if a == 0xC00011 {
            self.psg_writes.push(val);
        } else if (0xC00000..=0xC0001F).contains(&a) {
            self.vdp_writes.push((a, val as u32, 1));
        } else if (0xA14000..=0xA14003).contains(&a) {
            self.tmss_written = true;
        }
    }

    pub fn write16(&mut self, addr: u32, val: u16) {
        assert_eq!(
            addr & 1,
            0,
            "68000 address error: odd write16 at 0x{addr:08X}"
        );
        let a = addr & 0x00FF_FFFF;
        if self.x68k_base != 0
            && a >= self.x68k_base
            && (a - self.x68k_base + 1) < self.x68k_mem.len() as u32
        {
            let off = (a - self.x68k_base) as usize;
            self.x68k_mem[off] = (val >> 8) as u8;
            self.x68k_mem[off + 1] = (val & 0xFF) as u8;
        } else if (0xE80000..=0xEFFFFF).contains(&a) {
            self.x68k_mmio_writes.push((a, val as u32, 2));
            if let Some(bus) = &self.bus {
                bus.borrow_mut().mmio_write16(a, val, self.sr, self.cycles);
            }
        } else if a >= 0xFF0000 {
            self.ram[(a - 0xFF0000) as usize] = (val >> 8) as u8;
            self.ram[(a + 1 - 0xFF0000) as usize] = (val & 0xFF) as u8;
        } else if (0xC00000..=0xC0001F).contains(&a) {
            self.vdp_writes.push((a, val as u32, 2));
        } else if (0xA14000..=0xA14003).contains(&a) {
            self.tmss_written = true;
        }
    }

    pub fn write32(&mut self, addr: u32, val: u32) {
        assert_eq!(
            addr & 1,
            0,
            "68000 address error: odd write32 at 0x{addr:08X}"
        );
        let a = addr & 0x00FF_FFFF;
        if self.x68k_base != 0
            && a >= self.x68k_base
            && (a - self.x68k_base + 3) < self.x68k_mem.len() as u32
        {
            let off = (a - self.x68k_base) as usize;
            self.x68k_mem[off..off + 4].copy_from_slice(&val.to_be_bytes());
        } else if (0xE80000..=0xEFFFFF).contains(&a) {
            self.x68k_mmio_writes.push((a, val, 4));
        } else if a >= 0xFF0000 {
            let b = val.to_be_bytes();
            let off = (a - 0xFF0000) as usize;
            self.ram[off..off + 4].copy_from_slice(&b);
        } else if (0xC00000..=0xC0001F).contains(&a) {
            self.vdp_writes.push((a, val, 4));
        } else if (0xA14000..=0xA14003).contains(&a) {
            self.tmss_written = true;
        }
    }

    fn fetch16(&mut self) -> u16 {
        let w = self.read16(self.pc);
        self.pc = self.pc.wrapping_add(2);
        w
    }

    fn fetch32(&mut self) -> u32 {
        let hi = self.fetch16() as u32;
        let lo = self.fetch16() as u32;
        (hi << 16) | lo
    }

    fn push16(&mut self, v: u16) {
        self.a[7] = self.a[7].wrapping_sub(2);
        self.write16(self.a[7], v);
    }

    fn push32(&mut self, v: u32) {
        self.a[7] = self.a[7].wrapping_sub(4);
        self.write32(self.a[7], v);
    }

    fn pop16(&mut self) -> u16 {
        let v = self.read16(self.a[7]);
        self.a[7] = self.a[7].wrapping_add(2);
        v
    }

    fn pop32(&mut self) -> u32 {
        let v = self.read32(self.a[7]);
        self.a[7] = self.a[7].wrapping_add(4);
        v
    }

    fn set_nz(&mut self, val: u32, sz: u8) {
        let (mask, sign) = match sz {
            1 => (0xFFu32, 0x80u32),
            2 => (0xFFFFu32, 0x8000u32),
            _ => (0xFFFF_FFFFu32, 0x8000_0000u32),
        };
        let v = val & mask;
        self.sr &= !(FLAG_N | FLAG_Z | FLAG_V | FLAG_C);
        if v == 0 {
            self.sr |= FLAG_Z;
        }
        if (v & sign) != 0 {
            self.sr |= FLAG_N;
        }
    }

    fn set_sub_flags(&mut self, lhs: u32, rhs: u32, sz: u8) -> u32 {
        let (mask, sign) = match sz {
            1 => (0xFFu32, 0x80u32),
            2 => (0xFFFFu32, 0x8000u32),
            _ => (0xFFFF_FFFFu32, 0x8000_0000u32),
        };
        let a = lhs & mask;
        let b = rhs & mask;
        let res = a.wrapping_sub(b) & mask;
        let borrow = a < b;
        let ovf = ((a ^ b) & (a ^ res) & sign) != 0;
        self.sr &= !(FLAG_N | FLAG_Z | FLAG_V | FLAG_C);
        if res == 0 {
            self.sr |= FLAG_Z;
        }
        if (res & sign) != 0 {
            self.sr |= FLAG_N;
        }
        if borrow {
            self.sr |= FLAG_C;
        }
        if ovf {
            self.sr |= FLAG_V;
        }
        res
    }

    fn set_add_flags(&mut self, lhs: u32, rhs: u32, sz: u8) -> u32 {
        let (mask, sign) = match sz {
            1 => (0xFFu32, 0x80u32),
            2 => (0xFFFFu32, 0x8000u32),
            _ => (0xFFFF_FFFFu32, 0x8000_0000u32),
        };
        let a = lhs & mask;
        let b = rhs & mask;
        let sum = (a as u64) + (b as u64);
        let res = (sum as u32) & mask;
        let carry = sum > mask as u64;
        let ovf = ((!(a ^ b)) & (a ^ res) & sign) != 0;
        self.sr &= !(FLAG_N | FLAG_Z | FLAG_V | FLAG_C | FLAG_X);
        if res == 0 {
            self.sr |= FLAG_Z;
        }
        if (res & sign) != 0 {
            self.sr |= FLAG_N;
        }
        if carry {
            self.sr |= FLAG_C | FLAG_X;
        }
        if ovf {
            self.sr |= FLAG_V;
        }
        res
    }

    fn eval_cond(&self, cond: u16) -> bool {
        let c = (self.sr & FLAG_C) != 0;
        let v = (self.sr & FLAG_V) != 0;
        let z = (self.sr & FLAG_Z) != 0;
        let n = (self.sr & FLAG_N) != 0;
        match cond {
            0x0 => true,
            0x2 => !c && !z,       // HI
            0x3 => c || z,         // LS
            0x4 => !c,             // CC
            0x5 => c,              // CS
            0x6 => !z,             // NE
            0x7 => z,              // EQ
            0x8 => !v,             // VC
            0x9 => v,              // VS
            0xA => !n,             // PL
            0xB => n,              // MI
            0xC => n == v,         // GE
            0xD => n != v,         // LT
            0xE => !z && (n == v), // GT
            0xF => z || (n != v),  // LE
            _ => false,
        }
    }

    fn resolve_ea_addr(&mut self, mode: u16, reg: u16, sz: u8) -> u32 {
        let r = reg as usize;
        let step = if sz == 1 && r == 7 { 2 } else { sz as u32 };
        match mode {
            2 => self.a[r],
            3 => {
                let a = self.a[r];
                self.a[r] = a.wrapping_add(step);
                a
            }
            4 => {
                self.a[r] = self.a[r].wrapping_sub(step);
                self.a[r]
            }
            5 => {
                let d = self.fetch16() as i16 as i32 as u32;
                self.a[r].wrapping_add(d)
            }
            6 => {
                let ext = self.fetch16();
                let is_a = (ext & 0x8000) != 0;
                let xn = ((ext >> 12) & 7) as usize;
                let is_long = (ext & 0x0800) != 0;
                let raw_idx = if is_a { self.a[xn] } else { self.d[xn] };
                let idx = if is_long {
                    raw_idx
                } else {
                    raw_idx as u16 as i16 as i32 as u32
                };
                let disp8 = (ext & 0xFF) as i8 as i32 as u32;
                self.a[r].wrapping_add(idx).wrapping_add(disp8)
            }
            7 if reg == 0 => self.fetch16() as i16 as i32 as u32,
            7 if reg == 1 => self.fetch32(),
            7 if reg == 2 => {
                let base_pc = self.pc;
                let d = self.fetch16() as i16 as i32 as u32;
                base_pc.wrapping_add(d)
            }
            _ => panic!("unsupported EA mode={mode} reg={reg}"),
        }
    }

    fn read_ea(&mut self, mode: u16, reg: u16, sz: u8) -> u32 {
        match mode {
            0 => self.d[reg as usize],
            1 => self.a[reg as usize],
            7 if reg == 4 => match sz {
                1 => (self.fetch16() & 0xFF) as u32,
                2 => self.fetch16() as u32,
                _ => self.fetch32(),
            },
            _ => {
                let addr = self.resolve_ea_addr(mode, reg, sz);
                match sz {
                    1 => self.read8(addr) as u32,
                    2 => self.read16(addr) as u32,
                    _ => self.read32(addr),
                }
            }
        }
    }

    fn write_ea(&mut self, mode: u16, reg: u16, sz: u8, val: u32) {
        let r = reg as usize;
        match mode {
            0 => match sz {
                1 => self.d[r] = (self.d[r] & 0xFFFF_FF00) | (val & 0xFF),
                2 => self.d[r] = (self.d[r] & 0xFFFF_0000) | (val & 0xFFFF),
                _ => self.d[r] = val,
            },
            1 => {
                self.a[r] = if sz == 2 {
                    val as u16 as i16 as i32 as u32
                } else {
                    val
                };
            }
            _ => {
                let addr = self.resolve_ea_addr(mode, reg, sz);
                match sz {
                    1 => self.write8(addr, val as u8),
                    2 => self.write16(addr, val as u16),
                    _ => self.write32(addr, val),
                }
            }
        }
    }

    fn rmw_ea(&mut self, mode: u16, reg: u16, sz: u8, f: impl FnOnce(&mut Self, u32) -> u32) {
        match mode {
            0 => {
                let cur = self.d[reg as usize];
                let res = f(self, cur);
                self.write_dreg(reg as usize, sz, res);
            }
            1 => {
                let cur = self.a[reg as usize];
                let res = f(self, cur);
                self.a[reg as usize] = res;
            }
            _ => {
                let addr = self.resolve_ea_addr(mode, reg, sz);
                let cur = match sz {
                    1 => self.read8(addr) as u32,
                    2 => self.read16(addr) as u32,
                    _ => self.read32(addr),
                };
                let res = f(self, cur);
                match sz {
                    1 => self.write8(addr, res as u8),
                    2 => self.write16(addr, res as u16),
                    _ => self.write32(addr, res),
                }
            }
        }
    }

    fn write_dreg(&mut self, r: usize, sz: u8, val: u32) {
        match sz {
            1 => self.d[r] = (self.d[r] & 0xFFFF_FF00) | (val & 0xFF),
            2 => self.d[r] = (self.d[r] & 0xFFFF_0000) | (val & 0xFFFF),
            _ => self.d[r] = val,
        }
    }

    pub fn run(&mut self, max_cycles: u64) -> StopReason {
        let target = self.cycles.saturating_add(max_cycles);
        while self.cycles < target {
            let start_pc = self.pc;
            let op = self.fetch16();
            self.cycles += 4;
            let top4 = op >> 12;

            // MOVE / MOVEA (.B=1, .W=3, .L=2)
            if matches!(top4, 1..=3) {
                let sz = match top4 {
                    1 => 1u8,
                    3 => 2u8,
                    _ => 4u8,
                };
                let src_m = (op >> 3) & 7;
                let src_r = op & 7;
                let dst_m = (op >> 6) & 7;
                let dst_r = (op >> 9) & 7;
                let val = self.read_ea(src_m, src_r, sz);
                self.write_ea(dst_m, dst_r, sz, val);
                if dst_m != 1 {
                    self.set_nz(val, sz);
                }
                continue;
            }

            // MOVEQ
            if top4 == 7 && (op & 0x0100) == 0 {
                let dn = ((op >> 9) & 7) as usize;
                let v = (op as u8 as i8 as i32) as u32;
                self.d[dn] = v;
                self.set_nz(v, 4);
                continue;
            }

            // Bcc / BRA / BSR
            if top4 == 6 {
                let cond = (op >> 8) & 0xF;
                let disp8 = (op & 0xFF) as i8;
                let base_pc = self.pc;
                let disp = if disp8 == 0 {
                    self.fetch16() as i16 as i32
                } else {
                    disp8 as i32
                };
                let dst = base_pc.wrapping_add(disp as u32);
                if cond == 1 {
                    self.push32(self.pc);
                    self.pc = dst;
                } else if self.eval_cond(cond) {
                    if dst == start_pc {
                        self.pc = start_pc;
                        return StopReason::HaltLoop(start_pc);
                    }
                    self.pc = dst;
                }
                continue;
            }

            // ORI / ANDI / SUBI / ADDI / EORI / CMPI / BTST / BCHG / BCLR / BSET
            if top4 == 0 {
                if op == 0x007C {
                    assert_ne!(
                        self.sr & 0x2000,
                        0,
                        "68000 privilege violation: ORI to SR in user mode at 0x{start_pc:06X}"
                    );
                    let imm = self.fetch16();
                    self.sr |= imm;
                    continue;
                }
                if op == 0x027C {
                    assert_ne!(
                        self.sr & 0x2000,
                        0,
                        "68000 privilege violation: ANDI to SR in user mode at 0x{start_pc:06X}"
                    );
                    let imm = self.fetch16();
                    self.sr &= imm;
                    continue;
                }
                let is_static_bit = (op & 0xFF00) == 0x0800;
                let is_dyn_bit = (op & 0x0100) != 0 && ((op >> 3) & 7) != 1;
                if is_static_bit || is_dyn_bit {
                    let bit_num = if is_static_bit {
                        (self.fetch16() & 0xFF) as u32
                    } else {
                        self.d[((op >> 9) & 7) as usize]
                    };
                    let sub = (op >> 6) & 3;
                    let m = (op >> 3) & 7;
                    let r = op & 7;
                    if m == 0 {
                        let mask = 1u32 << (bit_num & 31);
                        let cur = self.d[r as usize];
                        if (cur & mask) == 0 {
                            self.sr |= FLAG_Z;
                        } else {
                            self.sr &= !FLAG_Z;
                        }
                        match sub {
                            1 => self.d[r as usize] = cur ^ mask,
                            2 => self.d[r as usize] = cur & !mask,
                            3 => self.d[r as usize] = cur | mask,
                            _ => {}
                        }
                    } else {
                        let mask = 1u8 << (bit_num & 7);
                        let addr = self.resolve_ea_addr(m, r, 1);
                        let cur = self.read8(addr);
                        if (cur & mask) == 0 {
                            self.sr |= FLAG_Z;
                        } else {
                            self.sr &= !FLAG_Z;
                        }
                        match sub {
                            1 => self.write8(addr, cur ^ mask),
                            2 => self.write8(addr, cur & !mask),
                            3 => self.write8(addr, cur | mask),
                            _ => {}
                        }
                    }
                    continue;
                }
                let kind = (op >> 9) & 7;
                let sz = 1u8 << ((op >> 6) & 3);
                let imm = match sz {
                    1 => (self.fetch16() & 0xFF) as u32,
                    2 => self.fetch16() as u32,
                    _ => self.fetch32(),
                };
                let m = (op >> 3) & 7;
                let r = op & 7;
                match kind {
                    0 => self.rmw_ea(m, r, sz, |vm, cur| {
                        let res = cur | imm;
                        vm.set_nz(res, sz);
                        res
                    }),
                    1 => self.rmw_ea(m, r, sz, |vm, cur| {
                        let res = cur & imm;
                        vm.set_nz(res, sz);
                        res
                    }),
                    2 => self.rmw_ea(m, r, sz, |vm, cur| vm.set_sub_flags(cur, imm, sz)),
                    3 => self.rmw_ea(m, r, sz, |vm, cur| vm.set_add_flags(cur, imm, sz)),
                    5 => self.rmw_ea(m, r, sz, |vm, cur| {
                        let res = cur ^ imm;
                        vm.set_nz(res, sz);
                        res
                    }),
                    6 => {
                        let cur = self.read_ea(m, r, sz);
                        let _ = self.set_sub_flags(cur, imm, sz);
                    }
                    _ => panic!("unsupported m68k group-0 opcode 0x{op:04X} at 0x{start_pc:06X}"),
                }
                continue;
            }

            // Group 4 (LEA, CLR, NEG, NOT, TST, EXT, SWAP, MOVEM, JMP, JSR, RTS, RTE, NOP)
            if top4 == 4 {
                if op == 0x4E71 {
                    continue;
                }
                if op == 0x4E75 {
                    self.pc = self.pop32();
                    continue;
                }
                if op == 0x4E73 {
                    self.sr = self.pop16();
                    self.pc = self.pop32();
                    continue;
                }
                if (op & 0xFFF0) == 0x4E40 {
                    // TRAP #vec (TRAP #15 = Human68k IOCS)
                    let vec = op & 0xF;
                    if vec == 15 && self.x68k_base != 0 {
                        let func_no = self.d[0];
                        let arg1 = self.d[1];
                        self.x68k_iocs_calls.push((func_no, arg1));
                        if let Some(bus) = &self.bus
                            && let Some(ret) = bus.borrow_mut().iocs_call(func_no, arg1)
                        {
                            self.d[0] = ret;
                            continue;
                        }
                        self.d[0] = ((func_no & 0xFFFF) << 16) | (arg1 & 0xFFFF);
                        continue;
                    }
                    panic!("unhandled TRAP #{vec} at 0x{start_pc:06X}");
                }
                if (op & 0xFFC0) == 0x40C0 {
                    // MOVE SR, <ea>
                    let m = (op >> 3) & 7;
                    let r = op & 7;
                    let v = self.sr as u32;
                    self.write_ea(m, r, 2, v);
                    continue;
                }
                if (op & 0xFFC0) == 0x46C0 {
                    // MOVE <ea>, SR (privileged)
                    assert_ne!(
                        self.sr & 0x2000,
                        0,
                        "68000 privilege violation: MOVE to SR in user mode at 0x{start_pc:06X}"
                    );
                    let m = (op >> 3) & 7;
                    let r = op & 7;
                    let v = self.read_ea(m, r, 2) as u16;
                    self.sr = v;
                    continue;
                }
                if (op & 0xFFC0) == 0x4840 && ((op >> 3) & 7) != 0 {
                    // PEA <ea>
                    let addr = self.resolve_ea_addr((op >> 3) & 7, op & 7, 4);
                    self.push32(addr);
                    continue;
                }
                if op == 0x48E7 {
                    let mask = self.fetch16();
                    // Pre-decrement mask order: bit 0 = A7 .. bit 7 = A0, bit 8 = D7 .. bit 15 = D0.
                    for bit in 0..16 {
                        if (mask & (1 << bit)) != 0 {
                            let val = if bit < 8 {
                                self.a[7 - bit]
                            } else {
                                self.d[15 - bit]
                            };
                            self.push32(val);
                        }
                    }
                    continue;
                }
                if op == 0x4CDF {
                    let mask = self.fetch16();
                    // Post-increment mask order: bit 0 = D0 .. bit 7 = D7, bit 8 = A0 .. bit 15 = A7.
                    for bit in 0..16 {
                        if (mask & (1 << bit)) != 0 {
                            let val = self.pop32();
                            if bit < 8 {
                                self.d[bit] = val;
                            } else {
                                self.a[bit - 8] = val;
                            }
                        }
                    }
                    continue;
                }
                if (op & 0xF1C0) == 0x41C0 {
                    // LEA
                    let an = ((op >> 9) & 7) as usize;
                    let addr = self.resolve_ea_addr((op >> 3) & 7, op & 7, 4);
                    self.a[an] = addr;
                    continue;
                }
                if (op & 0xFFC0) == 0x4E80 {
                    // JSR
                    let dst = self.resolve_ea_addr((op >> 3) & 7, op & 7, 4);
                    self.push32(self.pc);
                    self.pc = dst;
                    continue;
                }
                if (op & 0xFFC0) == 0x4EC0 {
                    // JMP
                    let dst = self.resolve_ea_addr((op >> 3) & 7, op & 7, 4);
                    if dst == start_pc {
                        self.pc = start_pc;
                        return StopReason::HaltLoop(start_pc);
                    }
                    self.pc = dst;
                    continue;
                }
                if (op & 0xFFF8) == 0x4840 {
                    // SWAP
                    let r = (op & 7) as usize;
                    self.d[r] = self.d[r].rotate_right(16);
                    self.set_nz(self.d[r], 4);
                    continue;
                }
                if (op & 0xFFF8) == 0x4880 {
                    // EXT.W
                    let r = (op & 7) as usize;
                    let v = (self.d[r] as u8 as i8 as i16) as u16 as u32;
                    self.write_dreg(r, 2, v);
                    self.set_nz(v, 2);
                    continue;
                }
                if (op & 0xFFF8) == 0x48C0 {
                    // EXT.L
                    let r = (op & 7) as usize;
                    let v = (self.d[r] as u16 as i16 as i32) as u32;
                    self.d[r] = v;
                    self.set_nz(v, 4);
                    continue;
                }
                let sub = (op >> 8) & 0xF;
                let sz = 1u8 << ((op >> 6) & 3);
                let m = (op >> 3) & 7;
                let r = op & 7;
                match sub {
                    0x2 => {
                        self.write_ea(m, r, sz, 0);
                        self.set_nz(0, sz);
                    }
                    0x4 => self.rmw_ea(m, r, sz, |vm, v| vm.set_sub_flags(0, v, sz)),
                    0x6 => self.rmw_ea(m, r, sz, |vm, v| {
                        let res = !v;
                        vm.set_nz(res, sz);
                        res
                    }),
                    0xA => {
                        let v = self.read_ea(m, r, sz);
                        self.set_nz(v, sz);
                    }
                    _ => panic!("unsupported m68k group-4 opcode 0x{op:04X} at 0x{start_pc:06X}"),
                }
                continue;
            }

            // ADDQ / SUBQ / Scc / DBcc
            if top4 == 5 {
                if (op & 0xF0F8) == 0x50C8 {
                    let dn = (op & 7) as usize;
                    let cond = (op >> 8) & 0xF;
                    let base_pc = self.pc;
                    let disp = self.fetch16() as i16 as i32;
                    if !self.eval_cond(cond) {
                        let next = (self.d[dn] as u16).wrapping_sub(1);
                        self.write_dreg(dn, 2, next as u32);
                        if next != 0xFFFF {
                            self.pc = base_pc.wrapping_add(disp as u32);
                        }
                    }
                    continue;
                }
                if (op & 0xF0C0) == 0x50C0 {
                    // Scc <ea> (flags unaffected on 68000)
                    let cond = (op >> 8) & 0xF;
                    let m = (op >> 3) & 7;
                    let r = op & 7;
                    let val = if self.eval_cond(cond) { 0xFFu32 } else { 0u32 };
                    self.write_ea(m, r, 1, val);
                    continue;
                }
                let mut q = ((op >> 9) & 7) as u32;
                if q == 0 {
                    q = 8;
                }
                let is_sub = (op & 0x0100) != 0;
                let sz = 1u8 << ((op >> 6) & 3);
                let m = (op >> 3) & 7;
                let r = op & 7;
                self.rmw_ea(m, r, sz, |vm, cur| {
                    if is_sub {
                        vm.set_sub_flags(cur, q, sz)
                    } else {
                        vm.set_add_flags(cur, q, sz)
                    }
                });
                continue;
            }

            // OR / DIVU / DIVS (8), SUB / SUBA (9), CMP / EOR (B), AND / MULU / MULS (C), ADD / ADDA (D)
            if matches!(top4, 0x8 | 0x9 | 0xB | 0xC | 0xD) {
                let dn = ((op >> 9) & 7) as usize;
                let opmode = (op >> 6) & 7;
                let m = (op >> 3) & 7;
                let r = op & 7;
                if top4 == 0xC && (opmode == 3 || opmode == 7) {
                    // MULU.W / MULS.W
                    let rhs = self.read_ea(m, r, 2) as u16;
                    let lhs = self.d[dn] as u16;
                    let res = if opmode == 7 {
                        ((lhs as i16 as i32) * (rhs as i16 as i32)) as u32
                    } else {
                        (lhs as u32) * (rhs as u32)
                    };
                    self.d[dn] = res;
                    self.set_nz(res, 4);
                    continue;
                }
                if top4 == 0x8 && (opmode == 3 || opmode == 7) {
                    // DIVU.W / DIVS.W
                    let rhs = self.read_ea(m, r, 2) as u16;
                    assert_ne!(rhs, 0, "68000 division by zero at 0x{start_pc:06X}");
                    let res = if opmode == 7 {
                        let lhs = self.d[dn] as i32;
                        let d = rhs as i16 as i32;
                        let q = (lhs / d) as u16 as u32;
                        let rem = (lhs % d) as u16 as u32;
                        (rem << 16) | q
                    } else {
                        let lhs = self.d[dn];
                        let d = rhs as u32;
                        let q = (lhs / d) & 0xFFFF;
                        let rem = (lhs % d) & 0xFFFF;
                        (rem << 16) | q
                    };
                    self.d[dn] = res;
                    self.set_nz(res & 0xFFFF, 2);
                    continue;
                }
                if (top4 == 0xD || top4 == 0x9) && (opmode == 3 || opmode == 7) {
                    // ADDA / SUBA
                    let sz = if opmode == 7 { 4 } else { 2 };
                    let mut rhs = self.read_ea(m, r, sz);
                    if sz == 2 {
                        rhs = rhs as u16 as i16 as i32 as u32;
                    }
                    self.a[dn] = if top4 == 0xD {
                        self.a[dn].wrapping_add(rhs)
                    } else {
                        self.a[dn].wrapping_sub(rhs)
                    };
                    continue;
                }
                if top4 == 0xB && (opmode == 3 || opmode == 7) {
                    // CMPA
                    let sz = if opmode == 7 { 4 } else { 2 };
                    let mut rhs = self.read_ea(m, r, sz);
                    if sz == 2 {
                        rhs = rhs as u16 as i16 as i32 as u32;
                    }
                    let _ = self.set_sub_flags(self.a[dn], rhs, 4);
                    continue;
                }
                let sz = 1u8 << (opmode & 3);
                let ea_is_dst = (opmode & 4) != 0;
                if top4 == 0xB && !ea_is_dst {
                    // CMP
                    let rhs = self.read_ea(m, r, sz);
                    let _ = self.set_sub_flags(self.d[dn], rhs, sz);
                    continue;
                }
                if top4 == 0xB && ea_is_dst {
                    // EOR
                    let rhs = self.d[dn];
                    self.rmw_ea(m, r, sz, |vm, lhs| {
                        let res = lhs ^ rhs;
                        vm.set_nz(res, sz);
                        res
                    });
                    continue;
                }
                if ea_is_dst {
                    let rhs = self.d[dn];
                    self.rmw_ea(m, r, sz, |vm, lhs| match top4 {
                        0xD => vm.set_add_flags(lhs, rhs, sz),
                        0x9 => vm.set_sub_flags(lhs, rhs, sz),
                        0xC => {
                            let v = lhs & rhs;
                            vm.set_nz(v, sz);
                            v
                        }
                        0x8 => {
                            let v = lhs | rhs;
                            vm.set_nz(v, sz);
                            v
                        }
                        _ => unreachable!(),
                    });
                } else {
                    let lhs = self.d[dn];
                    let rhs = self.read_ea(m, r, sz);
                    let res = match top4 {
                        0xD => self.set_add_flags(lhs, rhs, sz),
                        0x9 => self.set_sub_flags(lhs, rhs, sz),
                        0xC => {
                            let v = lhs & rhs;
                            self.set_nz(v, sz);
                            v
                        }
                        0x8 => {
                            let v = lhs | rhs;
                            self.set_nz(v, sz);
                            v
                        }
                        _ => unreachable!(),
                    };
                    self.write_dreg(dn, sz, res);
                }
                continue;
            }

            // Shifts (LSL / LSR / ASL / ASR)
            if top4 == 0xE {
                let sz = 1u8 << ((op >> 6) & 3);
                let dir_left = (op & 0x0100) != 0;
                let is_reg = (op & 0x0020) != 0;
                let kind = (op >> 3) & 3; // 0=AS, 1=LS
                let dn = (op & 7) as usize;
                let cnt = if is_reg {
                    self.d[((op >> 9) & 7) as usize] & 63
                } else {
                    let c = ((op >> 9) & 7) as u32;
                    if c == 0 { 8 } else { c }
                };
                let mask = match sz {
                    1 => 0xFFu32,
                    2 => 0xFFFFu32,
                    _ => 0xFFFF_FFFFu32,
                };
                let cur = self.d[dn] & mask;
                let res = if cnt >= (sz as u32 * 8) {
                    if !dir_left && kind == 0 {
                        let sign = 1u32 << (sz as u32 * 8 - 1);
                        if (cur & sign) != 0 { mask } else { 0 }
                    } else {
                        0
                    }
                } else if dir_left {
                    (cur << cnt) & mask
                } else if kind == 0 {
                    match sz {
                        1 => ((cur as u8 as i8) >> cnt) as u8 as u32,
                        2 => ((cur as u16 as i16) >> cnt) as u16 as u32,
                        _ => ((cur as i32) >> cnt) as u32,
                    }
                } else {
                    cur >> cnt
                };
                self.write_dreg(dn, sz, res);
                self.set_nz(res, sz);
                // Nonzero AS/LS counts copy the last shifted bit to C and X.
                if cnt != 0 && kind <= 1 {
                    let width = u32::from(sz) * 8;
                    let carry = if cnt > width {
                        !dir_left && kind == 0 && cur >> (width - 1) != 0
                    } else {
                        let bit = if dir_left { width - cnt } else { cnt - 1 };
                        cur & (1 << bit) != 0
                    };
                    self.sr &= !FLAG_X;
                    if carry {
                        self.sr |= FLAG_X | FLAG_C;
                    }
                }
                continue;
            }

            // Human68k F-Line DOS calls ($FF00..$FFFF)
            if top4 == 0xF && (op & 0xFF00) == 0xFF00 && self.x68k_base != 0 {
                match op {
                    0xFF00 => return StopReason::DosExit(0),
                    0xFF4C => {
                        let code = self.read16(self.a[7]);
                        return StopReason::DosExit(code);
                    }
                    0xFF25 => {
                        // _INTVCS: -(sp) = handler.L, -(sp) = vec_no.W -> d0 = old vector
                        let vec = self.read16(self.a[7]);
                        let handler = self.read32(self.a[7] + 2);
                        let old = self.x68k_vectors.insert(vec, handler).unwrap_or(0);
                        self.x68k_dos_calls.push((op, vec as u32, handler));
                        self.d[0] = old;
                    }
                    _ => {
                        let a0 = self.read16(self.a[7]) as u32;
                        let a1 = self.read32(self.a[7] + 2);
                        self.x68k_dos_calls.push((op, a0, a1));
                        if let Some(bus) = &self.bus
                            && let Some(ret) = bus.borrow_mut().dos_call(
                                op,
                                self.a[7],
                                &mut self.sr,
                                &self.x68k_mem,
                                self.x68k_base,
                            )
                        {
                            self.d[0] = ret;
                        } else {
                            self.d[0] = 0;
                        }
                    }
                }
                continue;
            }

            panic!("unsupported m68k opcode 0x{op:04X} at 0x{start_pc:06X}");
        }
        StopReason::CycleLimit
    }
}
