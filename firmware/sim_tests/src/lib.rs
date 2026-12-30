#[cfg(test)]
mod tests {
    use aun_mcs51::{CompileOptions, Mcs51Output, compile_mcs51};
    use sim559::peripherals::gpio::PinDrive;
    use sim559::peripherals::usb::UsbToken;
    use sim559::sim::{RunConfig, Simulator};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static INLINE_COUNTER: AtomicU64 = AtomicU64::new(0);

    const CHLIB_COMMON: &[&str] = &[
        "chlib/src/ch559_target.aun",
        "chlib/src/io.aun",
        "chlib/src/ch559.aun",
        "chlib/src/gpio.aun",
        "chlib/src/serial.aun",
        "chlib/src/timer3.aun",
        "chlib/src/flash.aun",
        "chlib/src/led.aun",
        "chlib/src/i2c.aun",
    ];

    const CHLIB_USB_HID: &[&str] = &[
        "chlib/src/usb/usb.aun",
        "chlib/src/usb/usb_device.aun",
        "chlib/src/usb/cdc_device.aun",
        "chlib/src/usb/usb_host.aun",
        "chlib/src/usb/hid/hid_types.aun",
        "chlib/src/usb/hid/hid_keyboard.aun",
        "chlib/src/usb/hid/hid_mouse.aun",
        "chlib/src/usb/hid/hid_dualshock3.aun",
        "chlib/src/usb/hid/hid_guncon3.aun",
        "chlib/src/usb/hid/hid_switch.aun",
        "chlib/src/usb/hid/hid_xbox.aun",
        "chlib/src/usb/hid/hid.aun",
    ];

    const MOONSHOT_APP_CORE: &[&str] = &[
        "src/version.aun",
        "src/settings.aun",
        "src/controller.aun",
        "src/command.aun",
        "src/atari.aun",
        "src/grove.aun",
    ];

    fn firmware_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf()
    }

    fn compile_files(rel_files: &[&str], release: bool) -> Mcs51Output {
        let root = firmware_root();
        let paths: Vec<PathBuf> = rel_files.iter().map(|p| root.join(p)).collect();
        let refs: Vec<&Path> = paths.iter().map(|p| p.as_path()).collect();
        let (_name, prog) = aun_front::compile_files(&refs).unwrap_or_else(|errs| {
            panic!("aun-front failed for {rel_files:?}:\n{errs:#?}");
        });
        let opts = if release {
            CompileOptions::release()
        } else {
            CompileOptions::debug()
        };
        compile_mcs51(&prog, opts).unwrap_or_else(|e| {
            panic!("aun-mcs51 failed for {rel_files:?}: {e}");
        })
    }

    fn compile_with_inline(
        rel_files: &[&str],
        inline_module_name: &str,
        inline_src: &str,
        release: bool,
    ) -> Mcs51Output {
        let root = firmware_root();
        let seq = INLINE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_dir = std::env::temp_dir().join(format!(
            "moonshot_sim_tests_{}_{}",
            std::process::id(),
            seq
        ));
        std::fs::create_dir_all(&tmp_dir).expect("create temp dir");
        let inline_path = tmp_dir.join(format!("{inline_module_name}.aun"));
        std::fs::write(&inline_path, inline_src).expect("write inline aun source");

        let mut paths: Vec<PathBuf> = vec![inline_path];
        paths.extend(rel_files.iter().map(|p| root.join(p)));
        let refs: Vec<&Path> = paths.iter().map(|p| p.as_path()).collect();
        let result = aun_front::compile_files(&refs);
        let _ = std::fs::remove_dir_all(&tmp_dir);

        let (_name, prog) = result.unwrap_or_else(|errs| {
            panic!("aun-front failed for inline `{inline_module_name}`:\n{errs:#?}");
        });
        let opts = if release {
            CompileOptions::release()
        } else {
            CompileOptions::debug()
        };
        compile_mcs51(&prog, opts).unwrap_or_else(|e| {
            panic!("aun-mcs51 failed for inline `{inline_module_name}`: {e}");
        })
    }

    fn full_firmware_files(proto1: bool) -> Vec<&'static str> {
        let mut files = vec!["src/main.aun"];
        files.extend_from_slice(MOONSHOT_APP_CORE);
        if proto1 {
            files.push("src/board/proto1/board.aun");
            files.push("chlib/src/uart1.aun");
        } else {
            files.push("src/board/ms2/board.aun");
        }
        files.extend_from_slice(CHLIB_COMMON);
        files.extend_from_slice(CHLIB_USB_HID);
        files
    }

    fn step_us(sim: &mut Simulator, us: f64) {
        sim.run(RunConfig {
            duration_us: Some(us),
            stop_on_halt: false,
            ..Default::default()
        });
    }

    fn usb_step(
        sim: &mut Simulator,
        token: UsbToken,
        ep: u8,
        data: &[u8],
    ) -> sim559::peripherals::usb::UsbDeviceTransferOutcome {
        let out = sim.peripherals.usb.device_transfer(
            sim.cpu.cycles,
            token,
            ep,
            data,
            &mut sim.memory.xram,
        );
        sim.run(RunConfig {
            max_cycles: Some(50_000),
            stop_on_halt: false,
            ..Default::default()
        });
        out
    }

    // Reverse MS2's SWAPL mapping (P2[3:0]) to recover the logical 4-bit CyberStick nibble.
    fn decode_ms2_nibble_from_p2(p2: u8) -> u8 {
        let b0 = (p2 >> 1) & 1; // logical bit 0 is on P2.1
        let b1 = p2 & 1;        // logical bit 1 is on P2.0
        let b2 = (p2 >> 2) & 1; // logical bit 2 is on P2.2
        let b3 = (p2 >> 3) & 1; // logical bit 3 is on P2.3
        b0 | (b1 << 1) | (b2 << 2) | (b3 << 3)
    }

    // Reverse MS2's SWAPH mapping (P3[7:6], P4_OUT[1:0]) to verify redundant port consistency.
    fn decode_ms2_nibble_from_p3_p4(p3: u8, p4: u8) -> u8 {
        let b0 = (p3 >> 7) & 1;
        let b1 = (p4 >> 1) & 1;
        let b2 = p4 & 1;
        let b3 = (p3 >> 6) & 1;
        b0 | (b1 << 1) | (b2 << 2) | (b3 << 3)
    }

    // =========================================================================
    // 1. Cycle-accurate timing primitive verification (MS2 and PROTO1)
    // =========================================================================

    #[test]
    fn timing_primitives_match_legacy_sdcc_cycles_ms2_and_proto1() {
        for (proto1, board_file, com_port, com_pin) in [
            (false, "src/board/ms2/board.aun", 1u8, 4u8),
            (true, "src/board/proto1/board.aun", 2u8, 6u8),
        ] {
            let mut files = vec![
                "chlib/src/ch559_target.aun",
                "chlib/src/io.aun",
                "chlib/src/ch559.aun",
                "chlib/src/gpio.aun",
                "chlib/src/serial.aun",
                board_file,
            ];
            if proto1 {
                files.push("chlib/src/uart1.aun");
            }

            // A) Verify board_atari_wait(100): target ~30 cycles/tick (0.625 us/tick) => ~3000 cycles (62.5 us)
            let wait_harness = r#"
use board::*;
use ch559::*;

pub fn main() {
    ch559_initialize();
    board_atari_wait(100u16);
}
"#;
            // B) Verify board_wait_com_high(150) stuck-LOW timeout: target ~23 cycles/tick => ~3450 cycles (~72 us)
            let wch_timeout_harness = r#"
use board::*;
use ch559::*;

pub fn main() {
    ch559_initialize();
    let _rem: u16 = board_wait_com_high(150u16);
}
"#;
            // C) Verify board_wait_com_low(2048) timeout (MD 6B): target ~23 cycles/tick => ~47104 cycles (~0.98 ms)
            let wcl_timeout_harness = r#"
use board::*;
use ch559::*;

pub fn main() {
    ch559_initialize();
    let _rem: u16 = board_wait_com_low(2048u16);
}
"#;
            // Baseline empty init to subtract ch559_initialize() cycles
            let base_harness = r#"
use ch559::*;

pub fn main() {
    ch559_initialize();
}
"#;
            for release in [false, true] {
                let out_base = compile_with_inline(&files, "t_base", base_harness, release);
                let out_wait = compile_with_inline(&files, "t_wait", wait_harness, release);
                let out_wch = compile_with_inline(&files, "t_wch", wch_timeout_harness, release);
                let out_wcl = compile_with_inline(&files, "t_wcl", wcl_timeout_harness, release);

                let run_to_halt = |hex: &str, pin_drive: PinDrive| -> u64 {
                    let mut sim = Simulator::new();
                    sim.load_intel_hex(hex, true).expect("load hex");
                    sim.peripherals.gpio.set_external(com_port, com_pin, pin_drive);
                    let outcome = sim.run(RunConfig {
                        max_cycles: Some(500_000),
                        stop_on_halt: true,
                        ..Default::default()
                    });
                    outcome.cycles_executed
                };

                let c_base = run_to_halt(&out_base.intel_hex, PinDrive::Floating);
                let c_wait = run_to_halt(&out_wait.intel_hex, PinDrive::Floating).saturating_sub(c_base);
                let c_wch = run_to_halt(&out_wch.intel_hex, PinDrive::Low).saturating_sub(c_base);
                let c_wcl = run_to_halt(&out_wcl.intel_hex, PinDrive::High).saturating_sub(c_base);

                eprintln!(
                    "[timing proto1={proto1} release={release}] wait(100)={c_wait} cyc ({:.2} us), wait_com_high(150)={c_wch} cyc ({:.2} us), wait_com_low(2048)={c_wcl} cyc ({:.2} us)",
                    c_wait as f64 / 48.0,
                    c_wch as f64 / 48.0,
                    c_wcl as f64 / 48.0,
                );

                // Legacy SDCC wait(100) = ~3050 cyc (~63.5 us); accept 2800..=3300 cyc
                assert!(
                    (2800..=3300).contains(&c_wait),
                    "proto1={proto1} release={release}: wait(100)={c_wait} out of expected 2800..=3300"
                );
                // Legacy SDCC CYBER_TIMEOUT(150) = ~3450 cyc (~72 us); accept 3200..=3800 cyc
                assert!(
                    (3200..=3800).contains(&c_wch),
                    "proto1={proto1} release={release}: wait_com_high(150)={c_wch} out of expected 3200..=3800"
                );
                // Legacy SDCC MD_STATE_TIMEOUT(2048) = ~47104 cyc (~981 us); accept 44000..=52000 cyc
                assert!(
                    (44_000..=52_000).contains(&c_wcl),
                    "proto1={proto1} release={release}: wait_com_low(2048)={c_wcl} out of expected 44000..=52000"
                );
            }
        }
    }

    // =========================================================================
    // 2. Full Firmware Boot (HOST mode) & ROM Size Budget (< 0xEC00)
    // =========================================================================
    // TODO(https://github.com/toyoshim-i/aun/issues/1035): Full firmware and
    // ISR simulation tests below compile with `release = true` because --debug
    // disables #[inline(always)] inlining and triggers false reentrancy errors.

    #[test]
    fn full_firmware_boots_into_host_mode_and_fits_flash_budget() {
        for (label, proto1) in [("MS2", false), ("PROTO1", true)] {
            let files = full_firmware_files(proto1);
            let out = compile_files(&files, true);
            let rom_size = out.resident_bin.len();
            eprintln!(
                "[Moonshot {label} --release] ROM={rom_size} B (limit 60416 B / 0xEC00), Data={} B, XData={} B, Stack={} B",
                out.data_bytes, out.xdata_bytes, out.idata_stack_bytes
            );
            assert!(
                rom_size <= 0xEC00,
                "{label} ROM size {rom_size} exceeds 0xEC00 (collides with DataFlash backup area!)"
            );

            let mut sim = Simulator::new();
            sim.load_intel_hex(&out.intel_hex, true).expect("load hex");
            // Wait > 768 ms (0x3000 / 16000 s = 768 ms) + 200 ms usb_host_reset()
            step_us(&mut sim, 1_100_000.0);

            let tx = String::from_utf8_lossy(&sim.peripherals.uart0.tx_log).to_string();
            assert!(
                tx.contains("MP14-Moonshot ver 1.02.0 - HOST mode"),
                "{label}: unexpected boot UART0 output:\n{tx}"
            );

            // Verify DataFlash magic "MS68" persisted at 0xF000
            let magic = [
                sim.memory.read_code(0xF000),
                sim.memory.read_code(0xF001),
                sim.memory.read_code(0xF002),
                sim.memory.read_code(0xF003),
            ];
            assert_eq!(&magic, b"MS68", "{label}: DataFlash magic mismatch");
            assert_eq!(sim.memory.read_code(0xF004), 1, "{label}: settings version=1");
            assert_eq!(sim.memory.read_code(0xF005), 0, "{label}: initial mode=MODE_NORMAL");

            // Verify USB Host mode enabled
            let usb_ctrl = sim.peripherals.read_sfr(0xE2, false, &sim.memory);
            assert_ne!(usb_ctrl & 0x80, 0, "{label}: expected B_UC_HOST_MODE set");

            if !proto1 {
                // Verify /OE on P4.2 is driven LOW
                assert!(!sim.peripherals.gpio.resolve_pin(4, 2).to_bool(), "MS2 /OE should be LOW");
            }
        }
    }

    // =========================================================================
    // 3. Full Firmware CDC Mode Enumeration & msconf Command Protocol
    // =========================================================================

    #[test]
    fn full_firmware_cdc_mode_enumeration_and_config_roundtrip() {
        let files = full_firmware_files(false);
        let out = compile_files(&files, true);

        let mut sim = Simulator::new();
        sim.load_intel_hex(&out.intel_hex, true).expect("load hex");
        // Boot ~50 ms (inside the 768 ms CDC detection window)
        step_us(&mut sim, 50_000.0);

        // Enumerate CDC device
        sim.peripherals.usb.trigger_bus_reset(sim.cpu.cycles);
        step_us(&mut sim, 2_000.0);

        // GET_DESCRIPTOR (Device)
        let setup_dev = [0x80u8, 0x06, 0x00, 0x01, 0x00, 0x00, 0x12, 0x00];
        assert_eq!(usb_step(&mut sim, UsbToken::Setup, 0, &setup_dev).handshake, "ACK");
        let r_dev = usb_step(&mut sim, UsbToken::In, 0, &[]);
        assert_eq!(r_dev.handshake, "ACK");
        assert_eq!(&r_dev.tx_data[8..12], &[0x83, 0x04, 0xC0, 0x16]); // VID 0x0483, PID 0x16C0
        assert_eq!(usb_step(&mut sim, UsbToken::Out, 0, &[]).handshake, "ACK");

        // GET_DESCRIPTOR (String 2 = "Moonshot", String 3 = "1.02.0")
        let setup_s2 = [0x80u8, 0x06, 0x02, 0x03, 0x09, 0x04, 0x40, 0x00];
        assert_eq!(usb_step(&mut sim, UsbToken::Setup, 0, &setup_s2).handshake, "ACK");
        let r_s2 = usb_step(&mut sim, UsbToken::In, 0, &[]);
        assert_eq!(r_s2.tx_data.len(), 18); // 2 + 8*2
        assert_eq!(r_s2.tx_data[2], b'M');
        assert_eq!(r_s2.tx_data[16], b't');
        assert_eq!(usb_step(&mut sim, UsbToken::Out, 0, &[]).handshake, "ACK");

        let setup_s3 = [0x80u8, 0x06, 0x03, 0x03, 0x09, 0x04, 0x40, 0x00];
        assert_eq!(usb_step(&mut sim, UsbToken::Setup, 0, &setup_s3).handshake, "ACK");
        let r_s3 = usb_step(&mut sim, UsbToken::In, 0, &[]);
        assert_eq!(r_s3.tx_data.len(), 14); // 2 + 6*2 ("1.02.0")
        assert_eq!(r_s3.tx_data[2], b'1');
        assert_eq!(r_s3.tx_data[12], b'0');
        assert_eq!(usb_step(&mut sim, UsbToken::Out, 0, &[]).handshake, "ACK");

        // SET_ADDRESS (2) & SET_CONFIGURATION (1) -> triggers CDC mode!
        let setup_addr = [0x00u8, 0x05, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(usb_step(&mut sim, UsbToken::Setup, 0, &setup_addr).handshake, "ACK");
        assert_eq!(usb_step(&mut sim, UsbToken::In, 0, &[]).handshake, "ACK");

        let setup_cfg = [0x00u8, 0x09, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(usb_step(&mut sim, UsbToken::Setup, 0, &setup_cfg).handshake, "ACK");
        assert_eq!(usb_step(&mut sim, UsbToken::In, 0, &[]).handshake, "ACK");

        step_us(&mut sim, 5_000.0);
        let tx = String::from_utf8_lossy(&sim.peripherals.uart0.tx_log).to_string();
        assert!(tx.contains("CDC mode"), "expected CDC mode in UART0:\n{tx}");

        // Helper: send 1-byte CDC command over EP2 OUT, receive 4-byte response on EP3 IN
        let mut cdc_cmd = |b: u8| -> [u8; 4] {
            assert_eq!(usb_step(&mut sim, UsbToken::Out, 2, &[b]).handshake, "ACK");
            step_us(&mut sim, 10_000.0);
            let r = usb_step(&mut sim, UsbToken::In, 3, &[]);
            assert_eq!(r.handshake, "ACK", "CDC IN EP3 for cmd 0x{b:02X}");
            assert_eq!(r.tx_data.len(), 4);
            [r.tx_data[0], r.tx_data[1], r.tx_data[2], r.tx_data[3]]
        };

        // 1. GET_VERSION (0x00)
        assert_eq!(cdc_cmd(0x00), [1, 2, 0, 3]);

        // 2. LOAD_LAYOUT_SETTINGS + TRANSFER_TO_HOST (70 bytes)
        assert_eq!(cdc_cmd(0x12), [70, 0, 0, 0x12 ^ 70]);
        assert_eq!(cdc_cmd(0xF0), [0xF0, 0xF0, 0xF0, 0x00]);
        assert_eq!(cdc_cmd(0x00), [0, 0, 0, 0]);
        assert_eq!(cdc_cmd(0xF1), [0xF1, 0xF1, 0xF1, 0x00]);
        assert_eq!(cdc_cmd(0x00), [0, 0, 0, 0]);
        assert_eq!(cdc_cmd(0xF2), [0xF2, 0xF2, 0xF2, 0x00]);
        assert_eq!(cdc_cmd(0x00), [0, 0, 0, 0]);
        assert_eq!(cdc_cmd(0xF3), [0xF3, 0xF3, 0xF3, 0x00]);
        assert_eq!(cdc_cmd(70), [70, 70, 70, 70]);
        assert_eq!(cdc_cmd(0xF5), [0xF5, 0xF5, 0xF5, 0x00]);
        let mut cfg = Vec::with_capacity(72);
        for _ in 0..18 {
            cfg.extend_from_slice(&cdc_cmd(0x0A));
        }
        let mut xor = 0u8;
        for &b in &cfg[0..70] {
            xor ^= b;
        }
        assert_eq!(cfg[70], xor);
        assert_eq!(cfg[71], xor);
        assert_eq!(cfg[64], 1); // analog[0] preset

        // 3. Modify analog[0] = 0x05 (ch 1 inverted), TRANSFER_TO_DEVICE + STORE + COMMIT
        cfg[64] = 0x05;
        cdc_cmd(0xF0);
        cdc_cmd(0x00);
        cdc_cmd(0xF1);
        cdc_cmd(0x00);
        cdc_cmd(0xF2);
        cdc_cmd(0x00);
        cdc_cmd(0xF3);
        cdc_cmd(70);
        cdc_cmd(0xF4);
        assert_eq!(cdc_cmd(0x0B), [0x0B, 0x0B, 0x0B, 0x0B]);
        for &b in &cfg[0..70] {
            assert_eq!(cdc_cmd(b), [b, b, b, b]);
        }
        assert_eq!(cdc_cmd(0x11), [70, 0, 0, 0x11 ^ 70]);
        assert_eq!(cdc_cmd(0x04), [70, 0, 0, 0x04 ^ 70]);

        // Verify DataFlash at 0xF008 + 64 == 0x05!
        assert_eq!(sim.memory.read_code(0xF008 + 64), 0x05, "committed analog[0] must persist in DataFlash");
    }

    // =========================================================================
    // 4. CyberStick Protocol (2us Star Cruiser, 30us pulse, Extended Commands)
    // =========================================================================

    #[test]
    fn cyberstick_protocol_2us_30us_and_extended_commands_on_sim559() {
        let harness = r#"
use atari::*;
use ch559::*;
use controller::*;
use hid_types::*;
use gpio::*;
use led::*;
use serial::*;
use settings::*;
use timer3::*;

pub fn main() {
    ch559_initialize();
    timer3_tick_init();
    led_init(1u8, 5u8, Level::Low);
    settings_init();
    atari_init();

    // Feed a synthetic controller state:
    //   buttons: B1 (A) + Select, axes: a0=0x4000, a1=0x8000, a2=0xAB00, a3=0xCD00
    //   Note default analog map swaps (0<->1, 2<->3):
    //     raw axis 0 -> ch1 = 0x8000, raw axis 1 -> ch0 = 0x4000
    //     raw axis 2 -> ch3 = 0xCD00, raw axis 3 -> ch2 = 0xAB00
    let mut info: HidInfo = HidInfo { .. };
    info.clear_fields();
    info.hid_state = HID_STATE_READY;
    for b in 0u8..12u8 {
        info.button[b as u16] = b as u16;
    }
    info.axis[0] = 16u16; info.axis_size[0] = 8u8;
    info.axis[1] = 24u16; info.axis_size[1] = 8u8;
    info.axis[2] = 32u16; info.axis_size[2] = 8u8;
    info.axis[3] = 40u16; info.axis_size[3] = 8u8;

    // btn0 (B1) = bit0, btn9 (entry 13 = Select 0x4000) = bit9 (byte1 bit1)
    let pkt: [u8; 6] = [0x01u8, 0x02u8, 0x80u8, 0x40u8, 0xCDu8, 0xABu8];
    controller_update(0u8, &info, &pkt, 6u16);

    atari_set_mode(MODE_CYBER);
    atari_poll();
    serial_println("CYBER:READY");

    loop {
        atari_poll();
    }
}
"#;
        let mut files = Vec::new();
        files.extend_from_slice(MOONSHOT_APP_CORE);
        files.push("src/board/ms2/board.aun");
        files.extend_from_slice(CHLIB_COMMON);
        files.push("chlib/src/usb/hid/hid_types.aun");

        let out = compile_with_inline(&files, "cyber_sim", harness, true);
        let mut sim = Simulator::new();
        sim.load_intel_hex(&out.intel_hex, true).expect("load hex");
        sim.peripherals.gpio.set_external(1, 4, PinDrive::Floating); // COM HIGH
        sim.peripherals.gpio.set_external(1, 0, PinDrive::Floating); // SDA HIGH
        sim.peripherals.gpio.set_external(0, 2, PinDrive::Floating); // P0.2 HIGH
        step_us(&mut sim, 30_000.0);
        let tx = String::from_utf8_lossy(&sim.peripherals.uart0.tx_log).to_string();
        assert!(tx.contains("CYBER:READY"), "missing CYBER:READY:\n{tx}");

        // Helper: perform one X68000 CyberStick / Moonshot extended transaction
        // Matches tools/mslib.has timing & handshake!
        let run_cyber_tx = |sim: &mut Simulator, req_low_us: f64, cmds: &[u8]| -> (Vec<u8>, Vec<u64>) {
            // Pull COM (P1.4) LOW for req_low_us
            sim.peripherals.gpio.set_external(1, 4, PinDrive::Low);
            step_us(sim, req_low_us);

            // Build bit stream: 12-bit header (0xFFF if cmds empty, else 0xA00 | cmds[0])
            let mut tx_bits: Vec<bool> = Vec::new();
            if cmds.is_empty() {
                for _ in 0..12 {
                    tx_bits.push(true);
                }
            } else {
                let hdr: u16 = 0x0A00 | (cmds[0] as u16);
                for bit in (0..12).rev() {
                    tx_bits.push(((hdr >> bit) & 1) != 0);
                }
                for &c in &cmds[1..] {
                    for bit in (0..8).rev() {
                        tx_bits.push(((c >> bit) & 1) != 0);
                    }
                }
                // Terminal 0xFF byte
                for _ in 0..8 {
                    tx_bits.push(true);
                }
            }

            let total_bytes = 6 + cmds.len() * 4;
            let mut rx_bytes = Vec::with_capacity(total_bytes);
            let mut ready_times_us = Vec::new();
            let mut bit_idx = 0usize;

            // Release COM to first bit (matching mslib.has: MSB is 1 -> REQ_H!)
            sim.peripherals.gpio.set_external(
                1,
                4,
                if tx_bits[0] { PinDrive::Floating } else { PinDrive::Low },
            );

            for _byte_i in 0..total_bytes {
                // LOW cycle (L/H on P2.5 == 0, READY on P2.4 == 0)
                let b_hi = tx_bits[bit_idx];
                bit_idx += 1;
                sim.peripherals.gpio.set_external(
                    1,
                    4,
                    if b_hi { PinDrive::Floating } else { PinDrive::Low },
                );

                // Wait for L/H == 0 (P2.5 == 0) AND READY == 0 (P2.4 == 0)
                let mut found = false;
                for _ in 0..5000 {
                    step_us(sim, 0.5);
                    let p2 = sim.peripherals.gpio.read_port_latch(2);
                    if (p2 & 0x20) == 0 && (p2 & 0x10) == 0 {
                        found = true;
                        break;
                    }
                }
                assert!(found, "timeout waiting for LOW cycle READY");
                ready_times_us.push(sim.time_ns() / 1_000);
                let p2 = sim.peripherals.gpio.read_port_latch(2);
                let p3 = sim.peripherals.gpio.read_port_latch(3);
                let p4 = sim.peripherals.gpio.read_port_latch(4);
                let nib_hi = decode_ms2_nibble_from_p2(p2);
                assert_eq!(nib_hi, decode_ms2_nibble_from_p3_p4(p3, p4), "MS2 P2 vs P3/P4 mismatch");

                // HIGH cycle (L/H on P2.5 == 1, READY on P2.4 == 0)
                let b_lo = tx_bits[bit_idx];
                bit_idx += 1;
                sim.peripherals.gpio.set_external(
                    1,
                    4,
                    if b_lo { PinDrive::Floating } else { PinDrive::Low },
                );

                let mut found_h = false;
                for _ in 0..5000 {
                    step_us(sim, 0.5);
                    let p2 = sim.peripherals.gpio.read_port_latch(2);
                    if (p2 & 0x20) != 0 && (p2 & 0x10) == 0 {
                        found_h = true;
                        break;
                    }
                }
                assert!(found_h, "timeout waiting for HIGH cycle READY");
                ready_times_us.push(sim.time_ns() / 1_000);
                let p2 = sim.peripherals.gpio.read_port_latch(2);
                let p3 = sim.peripherals.gpio.read_port_latch(3);
                let p4 = sim.peripherals.gpio.read_port_latch(4);
                let nib_lo = decode_ms2_nibble_from_p2(p2);
                assert_eq!(nib_lo, decode_ms2_nibble_from_p3_p4(p3, p4), "MS2 P2 vs P3/P4 mismatch");

                rx_bytes.push((nib_hi << 4) | nib_lo);
            }

            // Wait for final idle LOW cycle (P2.5 == 0)
            let mut idle_ok = false;
            for _ in 0..5000 {
                step_us(sim, 0.5);
                let p2 = sim.peripherals.gpio.read_port_latch(2);
                if (p2 & 0x20) == 0 && (p2 & 0x10) != 0 {
                    idle_ok = true;
                    break;
                }
            }
            assert!(idle_ok, "timeout waiting for final idle LOW cycle");
            sim.peripherals.gpio.set_external(1, 4, PinDrive::Floating);
            step_us(sim, 100.0);
            (rx_bytes, ready_times_us)
        };

        // Expected 6-byte CyberStick payload:
        // buttons = B1(0x0200) | Select(0x4000) = 0x4200 -> d = 0xBDFF (d0=0xBD, d1=0xFF)
        //   out[0] = ((0xBD<<6)&0xC0) | ((0xFF&0xF0)>>2) | (0xBD>>6) = 0x40 | 0x3C | 0x02 = 0x7E
        //   a0=0x40, a1=0x80, a2=0xAB, a3=0xCD
        //   out[1] = 0x48, out[2] = 0xAC, out[3] = 0x00, out[4] = 0xBD
        //   out[5] = (0xBD<<6) | ((0xFF&0x0C)<<2) | 0x0F = 0x40 | 0x30 | 0x0F = 0x7F
        let expected_cyber = [0x7Eu8, 0x48, 0xAC, 0x00, 0xBD, 0x7F];

        // Case A: Star Cruiser 2 us REQ LOW pulse (fastest ~20-25 us half-cycle mode)
        let (rx_2us, times_2us) = run_cyber_tx(&mut sim, 2.0, &[]);
        assert_eq!(rx_2us, expected_cyber, "2us Star Cruiser CyberStick frame mismatch");
        let dt_2us = times_2us[2] - times_2us[1];
        eprintln!("[CyberStick 2us REQ] half-cycle period = {dt_2us} us (target ~20-25 us)");
        assert!((16..=32).contains(&dt_2us), "2us REQ half-cycle {dt_2us} us out of range");

        // Case B: 30 us REQ LOW pulse (proportional slower speed mode)
        let (rx_30us, times_30us) = run_cyber_tx(&mut sim, 30.0, &[]);
        assert_eq!(rx_30us, expected_cyber, "30us CyberStick frame mismatch");
        let dt_30us = times_30us[2] - times_30us[1];
        eprintln!("[CyberStick 30us REQ] half-cycle period = {dt_30us} us (expected slower than 2us)");
        assert!(dt_30us > dt_2us * 3, "30us REQ should scale wait time proportionally ({dt_30us} vs {dt_2us})");

        // Case C: Extended protocol command (GET_VERSION 0x00 + COMMIT 0x04)
        let (rx_ext, _) = run_cyber_tx(&mut sim, 10.0, &[0x00, 0x04]);
        assert_eq!(&rx_ext[0..6], &expected_cyber);
        assert_eq!(&rx_ext[6..10], &[1, 2, 0, 3], "extended GET_VERSION response mismatch");
        assert_eq!(&rx_ext[10..14], &[70, 0, 0, 0x04 ^ 70], "extended COMMIT response mismatch");
    }

    // =========================================================================
    // 5. Mega Drive 6-Button TH Handshake & 3-Button Timeout
    // =========================================================================

    #[test]
    fn mega_drive_6b_handshake_and_timeout_on_sim559() {
        let harness = r#"
use atari::*;
use ch559::*;
use controller::*;
use hid_types::*;
use gpio::*;
use led::*;
use serial::*;
use settings::*;
use timer3::*;

pub fn main() {
    ch559_initialize();
    timer3_tick_init();
    led_init(1u8, 5u8, Level::Low);
    settings_init();
    atari_init();

    // Press Start (entry 12 = btn8), B3/C (entry 6 = btn2), B6/Z (entry 9 = btn5)
    // buttons = 0x8000 | 0x0080 | 0x0010 = 0x8090
    // Expected MD outputs:
    //   out[0] = 0x23 (D=1,U=1,Start=0,B1=1)
    //   out[1] = 0xD3 (B3=0)
    //   out[2] = 0x53 (B3=0, B6=0)
    let mut info: HidInfo = HidInfo { .. };
    info.clear_fields();
    info.hid_state = HID_STATE_READY;
    for b in 0u8..12u8 {
        info.button[b as u16] = b as u16;
    }
    // btn2=bit2 (0x04), btn5=bit5 (0x20), btn8=byte1 bit0 (0x01)
    let pkt: [u8; 2] = [0x24u8, 0x01u8];
    controller_update(0u8, &info, &pkt, 2u16);

    atari_set_mode(MODE_MD);
    atari_poll();
    serial_println("MD:READY");

    loop {
        atari_poll();
    }
}
"#;
        let mut files = Vec::new();
        files.extend_from_slice(MOONSHOT_APP_CORE);
        files.push("src/board/ms2/board.aun");
        files.extend_from_slice(CHLIB_COMMON);
        files.push("chlib/src/usb/hid/hid_types.aun");

        let out = compile_with_inline(&files, "md_sim", harness, true);
        let mut sim = Simulator::new();
        sim.load_intel_hex(&out.intel_hex, true).expect("load hex");
        // TH is wired to both P5.7 (rising-edge IRQ) and P1.4 (polled COM)
        sim.peripherals.gpio.set_external(5, 7, PinDrive::Low);
        sim.peripherals.gpio.set_external(1, 4, PinDrive::Low);
        sim.peripherals.gpio.set_external(1, 0, PinDrive::Floating);
        sim.peripherals.gpio.set_external(0, 2, PinDrive::Floating);
        step_us(&mut sim, 30_000.0);
        let tx = String::from_utf8_lossy(&sim.peripherals.uart0.tx_log).to_string();
        assert!(tx.contains("MD:READY"), "missing MD:READY:\n{tx}");

        // Idle state: P2=out[0]=0x23, P3=out[1]=0xD3, P4_OUT=out[1]=0xD3
        assert_eq!(sim.peripherals.gpio.read_port_latch(2), 0x23);
        assert_eq!(sim.peripherals.gpio.read_port_latch(3), 0xD3);
        assert_eq!(sim.peripherals.gpio.read_port_latch(4), 0xD3);

        let set_th = |sim: &mut Simulator, high: bool| {
            let d = if high { PinDrive::High } else { PinDrive::Low };
            sim.peripherals.gpio.set_external(5, 7, d);
            sim.peripherals.gpio.set_external(1, 4, d);
        };

        // Pulse 1: posedge -> triggers Gpio IRQ (B_IE_P5_7_HI)
        set_th(&mut sim, true);
        step_us(&mut sim, 10.0);
        // Negedge 1
        set_th(&mut sim, false);
        step_us(&mut sim, 10.0);
        // Posedge 2 -> firmware prepares special 6B low cycle: P2 = out[0] & 0xF0 = 0x20!
        set_th(&mut sim, true);
        step_us(&mut sim, 10.0);
        assert_eq!(sim.peripherals.gpio.read_port_latch(2), 0x20, "MD 6B special low-nibble 0x0 signature");

        // Negedge 2 -> firmware prepares X/Y/Z/Mode on P3 & P4_OUT = out[2] = 0x53!
        set_th(&mut sim, false);
        step_us(&mut sim, 10.0);
        assert_eq!(sim.peripherals.gpio.read_port_latch(3), 0x53, "MD 6B X/Y/Z/Mode on P3");
        assert_eq!(sim.peripherals.gpio.read_port_latch(4), 0x53, "MD 6B X/Y/Z/Mode on P4_OUT");

        // Posedge 3 -> firmware restores P2 = out[0] = 0x23, waits for Negedge 3 (short timeout),
        // then restores P3/P4 = out[1] = 0xD3. On real Mega Drive 6B protocol, the host drops TH
        // LOW immediately after reading state 7 (Posedge 3), so GPIO_COM is LOW when the latched
        // Posedge 2/3 edge re-enters the ISR (which immediately bails on `!board_com_is_high()`).
        set_th(&mut sim, true);
        step_us(&mut sim, 5.0);
        assert_eq!(sim.peripherals.gpio.read_port_latch(2), 0x23);
        // Negedge 3 (completes 6B read)
        set_th(&mut sim, false);
        step_us(&mut sim, 20.0);
        assert_eq!(sim.peripherals.gpio.read_port_latch(3), 0xD3, "MD 6B returns to idle P3");
        assert_eq!(sim.peripherals.gpio.read_port_latch(4), 0xD3, "MD 6B returns to idle P4");

        // 3-Button host timeout check: single rising edge held HIGH for > 1.2 ms.
        // Firmware must cleanly time out after MD_STATE_TIMEOUT (~0.98 ms) and restore idle outputs.
        set_th(&mut sim, true);
        step_us(&mut sim, 1_300.0);
        assert_eq!(sim.peripherals.gpio.read_port_latch(2), 0x23, "MD 3B timeout preserves idle P2");
        assert_eq!(sim.peripherals.gpio.read_port_latch(3), 0xD3, "MD 3B timeout preserves idle P3");
        assert_eq!(sim.peripherals.gpio.read_port_latch(4), 0xD3, "MD 3B timeout preserves idle P4");

        // Verify another 6B handshake works immediately after the 3B timeout.
        set_th(&mut sim, false);
        step_us(&mut sim, 20.0);
        set_th(&mut sim, true);
        step_us(&mut sim, 10.0);
        set_th(&mut sim, false);
        step_us(&mut sim, 10.0);
        set_th(&mut sim, true);
        step_us(&mut sim, 10.0);
        assert_eq!(sim.peripherals.gpio.read_port_latch(2), 0x20, "MD 6B still works after 3B timeout");
        set_th(&mut sim, false);
        step_us(&mut sim, 10.0);
        assert_eq!(sim.peripherals.gpio.read_port_latch(3), 0x53);
        set_th(&mut sim, true);
        step_us(&mut sim, 5.0);
        set_th(&mut sim, false);
        step_us(&mut sim, 20.0);
        assert_eq!(sim.peripherals.gpio.read_port_latch(3), 0xD3);
    }

    // =========================================================================
    // 6. Mode Switch Button (Short Press skips SAFE, 1s Hold enters SAFE) + Flash
    // =========================================================================

    #[test]
    fn mode_button_cycling_safe_mode_1s_hold_and_flash_persistence() {
        let harness = r#"
use atari::*;
use ch559::*;
use gpio::*;
use led::*;
use serial::*;
use settings::*;
use timer3::*;

pub fn main() {
    ch559_initialize();
    timer3_tick_init();
    led_init(1u8, 5u8, Level::Low);
    settings_init();
    atari_init();
    serial_print("BOOT_MODE:");
    serial_print_hex_u8(atari_get_mode());
    serial_println("");
    loop {
        atari_poll();
    }
}
"#;
        let mut files = Vec::new();
        files.extend_from_slice(MOONSHOT_APP_CORE);
        files.push("src/board/ms2/board.aun");
        files.extend_from_slice(CHLIB_COMMON);
        files.push("chlib/src/usb/hid/hid_types.aun");

        let out = compile_with_inline(&files, "mode_btn_sim", harness, true);
        let mut sim = Simulator::new();
        sim.load_intel_hex(&out.intel_hex, true).expect("load hex");
        sim.peripherals.gpio.set_external(4, 6, PinDrive::Floating); // button released
        step_us(&mut sim, 30_000.0);
        assert_eq!(sim.memory.read_code(0xF005), 0, "initial mode=NORMAL");

        // Short press (< 1s): NORMAL(0) -> CYBER(1)
        sim.peripherals.gpio.set_external(4, 6, PinDrive::Low);
        step_us(&mut sim, 50_000.0);
        sim.peripherals.gpio.set_external(4, 6, PinDrive::Floating);
        step_us(&mut sim, 40_000.0);
        assert_eq!(sim.memory.read_code(0xF005), 1, "short press -> CYBER(1)");

        // Short press from CYBER(1) must SKIP SAFE(2) -> MD(3)!
        sim.peripherals.gpio.set_external(4, 6, PinDrive::Low);
        step_us(&mut sim, 50_000.0);
        sim.peripherals.gpio.set_external(4, 6, PinDrive::Floating);
        step_us(&mut sim, 40_000.0);
        assert_eq!(sim.memory.read_code(0xF005), 3, "short press from CYBER skips SAFE -> MD(3)");

        // Short press MD(3) -> LR(4) -> NORMAL(0) -> CYBER(1)
        for expected in [4u8, 0u8, 1u8] {
            sim.peripherals.gpio.set_external(4, 6, PinDrive::Low);
            step_us(&mut sim, 50_000.0);
            sim.peripherals.gpio.set_external(4, 6, PinDrive::Floating);
            step_us(&mut sim, 40_000.0);
            assert_eq!(sim.memory.read_code(0xF005), expected);
        }

        // Now hold > 1.0s from CYBER(1) (crossing Timer3's 1s wrap boundary!) -> SAFE(2)!
        sim.peripherals.gpio.set_external(4, 6, PinDrive::Low);
        step_us(&mut sim, 1_100_000.0);
        sim.peripherals.gpio.set_external(4, 6, PinDrive::Floating);
        step_us(&mut sim, 40_000.0);
        assert_eq!(sim.memory.read_code(0xF005), 2, "1s hold from CYBER -> SAFE(2)");

        // Simulate power cycle preserving DataFlash (0xF000..0xF400) -> boots directly in SAFE(2)!
        let mut sim2 = Simulator::new();
        sim2.load_intel_hex(&out.intel_hex, true).expect("load hex");
        for addr in 0xF000u16..0xF400u16 {
            let b = sim.memory.read_code(addr);
            sim2.memory.write_code(addr, b);
        }
        sim2.peripherals.gpio.set_external(4, 6, PinDrive::Floating);
        step_us(&mut sim2, 30_000.0);
        let tx2 = String::from_utf8_lossy(&sim2.peripherals.uart0.tx_log).to_string();
        assert!(tx2.contains("BOOT_MODE:02"), "expected persisted SAFE(02) after reboot:\n{tx2}");
    }

    // =========================================================================
    // 7. Grove I2C Device (0x58 14-reg map + 0x08 FACES pad)
    // =========================================================================

    #[test]
    fn grove_i2c_moonshot_registers_and_faces_on_sim559() {
        let harness = r#"
use atari::*;
use ch559::*;
use controller::*;
use hid_types::*;
use gpio::*;
use led::*;
use serial::*;
use settings::*;
use timer3::*;

pub fn main() {
    ch559_initialize();
    timer3_tick_init();
    led_init(1u8, 5u8, Level::Low);
    settings_init();
    atari_init();

    // Populate controller 0 with known digital & analog inputs:
    //   dpad Up (0x8000 raw, 0x2000 mapped) + btn0/B1 (0x0800 raw, 0x0200 mapped) + btn8/Start (0x0008 raw, 0x8000 mapped)
    //   raw_analog[0..5] = 0x1100, 0x2200, 0x3300, 0x4400, 0x5500, 0x6600
    //   Note: raw_analog[0]=0x1100 (< 0x6000) also asserts Left (0x0800 mapped) and
    //         raw_analog[1]=0x2200 (< 0x6000) asserts Up (already set).
    //   raw_digital = 0x8808; mapped digital = 0xAA00 -> FACES = 0x6A (Start+Up+Left+B1 active-low)
    let mut info: HidInfo = HidInfo { .. };
    info.clear_fields();
    info.hid_state = HID_STATE_READY;
    info.dpad[0] = 0u16; // Up at bit 0
    info.button[0] = 1u16; // B1 at bit 1
    info.button[8] = 2u16; // Start at bit 2
    for a in 0u8..6u8 {
        info.axis[a as u16] = 8u16 +% ((a as u16) << 3u16);
        info.axis_size[a as u16] = 8u8;
    }
    let pkt: [u8; 7] = [0x07u8, 0x11u8, 0x22u8, 0x33u8, 0x44u8, 0x55u8, 0x66u8];
    controller_update(0u8, &info, &pkt, 7u16);

    serial_println("GROVE:READY");
    loop {
        atari_poll();
    }
}
"#;
        let mut files = Vec::new();
        files.extend_from_slice(MOONSHOT_APP_CORE);
        files.push("src/board/ms2/board.aun");
        files.extend_from_slice(CHLIB_COMMON);
        files.push("chlib/src/usb/hid/hid_types.aun");

        let out = compile_with_inline(&files, "grove_sim", harness, true);
        let mut sim = Simulator::new();
        sim.load_intel_hex(&out.intel_hex, true).expect("load hex");

        fn set_sda(sim: &mut Simulator, high: bool) {
            let d = if high { PinDrive::Floating } else { PinDrive::Low };
            sim.peripherals.gpio.set_external(1, 0, d);
            sim.peripherals.gpio.set_external(0, 2, d);
        }
        fn set_scl(sim: &mut Simulator, high: bool) {
            let d = if high { PinDrive::Floating } else { PinDrive::Low };
            sim.peripherals.gpio.set_external(0, 1, d);
        }
        fn wait_scl_high(sim: &mut Simulator) {
            set_scl(sim, true);
            for _ in 0..200 {
                step_us(sim, 1.0);
                if sim.peripherals.gpio.resolve_pin(0, 1).to_bool() {
                    return;
                }
            }
            panic!("Grove I2C clock-stretch timeout");
        }
        fn i2c_start(sim: &mut Simulator) {
            set_sda(sim, true);
            set_scl(sim, true);
            step_us(sim, 5.0);
            set_sda(sim, false);
            step_us(sim, 5.0);
            set_scl(sim, false);
            step_us(sim, 5.0);
        }
        fn i2c_stop(sim: &mut Simulator) {
            set_sda(sim, false);
            step_us(sim, 5.0);
            wait_scl_high(sim);
            step_us(sim, 5.0);
            set_sda(sim, true);
            step_us(sim, 10.0);
        }
        fn i2c_write(sim: &mut Simulator, byte: u8) -> bool {
            for bit in (0..8).rev() {
                set_sda(sim, ((byte >> bit) & 1) != 0);
                step_us(sim, 5.0);
                wait_scl_high(sim);
                step_us(sim, 5.0);
                set_scl(sim, false);
                step_us(sim, 5.0);
            }
            set_sda(sim, true);
            step_us(sim, 5.0);
            wait_scl_high(sim);
            step_us(sim, 5.0);
            let ack = !sim.peripherals.gpio.resolve_pin(1, 0).to_bool();
            set_scl(sim, false);
            step_us(sim, 5.0);
            ack
        }
        fn i2c_read(sim: &mut Simulator, master_ack: bool) -> u8 {
            set_sda(sim, true);
            let mut v = 0u8;
            for _ in 0..8 {
                step_us(sim, 5.0);
                wait_scl_high(sim);
                step_us(sim, 5.0);
                v = (v << 1) | u8::from(sim.peripherals.gpio.resolve_pin(1, 0).to_bool());
                set_scl(sim, false);
                step_us(sim, 5.0);
            }
            set_sda(sim, !master_ack);
            step_us(sim, 5.0);
            wait_scl_high(sim);
            step_us(sim, 5.0);
            set_scl(sim, false);
            step_us(sim, 5.0);
            set_sda(sim, true);
            v
        }

        set_sda(&mut sim, true);
        set_scl(&mut sim, true);
        step_us(&mut sim, 30_000.0);
        let tx = String::from_utf8_lossy(&sim.peripherals.uart0.tx_log).to_string();
        assert!(tx.contains("GROVE:READY"), "missing GROVE:READY:\n{tx}");

        // 1. Write reg=0x00 to 0x58, STOP, then read all 14 registers
        i2c_start(&mut sim);
        assert!(i2c_write(&mut sim, (0x58 << 1) | 0));
        assert!(i2c_write(&mut sim, 0x00));
        i2c_stop(&mut sim);

        i2c_start(&mut sim);
        assert!(i2c_write(&mut sim, (0x58 << 1) | 1));
        let mut regs = [0u8; 14];
        for i in 0..14 {
            regs[i] = i2c_read(&mut sim, i < 13);
        }
        i2c_stop(&mut sim);
        assert_eq!(
            regs,
            [
                0x88, 0x08, // raw_digital = 0x8808
                0x11, 0x00, // raw_analog[0]
                0x22, 0x00, // raw_analog[1]
                0x33, 0x00, // raw_analog[2]
                0x44, 0x00, // raw_analog[3]
                0x55, 0x00, // raw_analog[4]
                0x66, 0x00, // raw_analog[5]
            ],
            "Grove 0x58 14-register read mismatch"
        );

        // 2. Repeated-START register read from reg=0x04 (raw_analog[1..2])
        i2c_start(&mut sim);
        assert!(i2c_write(&mut sim, (0x58 << 1) | 0));
        assert!(i2c_write(&mut sim, 0x04));
        // Repeated START without STOP
        set_sda(&mut sim, true);
        step_us(&mut sim, 5.0);
        wait_scl_high(&mut sim);
        step_us(&mut sim, 5.0);
        set_sda(&mut sim, false);
        step_us(&mut sim, 5.0);
        set_scl(&mut sim, false);
        step_us(&mut sim, 5.0);
        assert!(i2c_write(&mut sim, (0x58 << 1) | 1));
        let rep = [
            i2c_read(&mut sim, true),
            i2c_read(&mut sim, true),
            i2c_read(&mut sim, true),
            i2c_read(&mut sim, false),
        ];
        i2c_stop(&mut sim);
        assert_eq!(rep, [0x22, 0x00, 0x33, 0x00], "Grove 0x58 Repeated-START read mismatch");

        // 3. Read FACES address 0x08 -> 0x6A (Start + Up + Left [from analog0=0x1100] + B1 active-low)
        i2c_start(&mut sim);
        assert!(i2c_write(&mut sim, (0x08 << 1) | 1));
        let faces = i2c_read(&mut sim, false);
        i2c_stop(&mut sim);
        assert_eq!(faces, 0x6A, "Grove 0x08 FACES read mismatch");
    }

    // =========================================================================
    // 8. PROTO1 Board: MODE_NORMAL & MODE_CYBER (P2.6 REQ, P2.4 L/H, P2.5 READY)
    // =========================================================================

    #[test]
    fn proto1_normal_and_cyberstick_on_sim559() {
        let harness = r#"
use atari::*;
use ch559::*;
use controller::*;
use gpio::*;
use hid_types::*;
use led::*;
use serial::*;
use settings::*;
use timer3::*;

pub fn main() {
    ch559_initialize();
    timer3_tick_init();
    led_init(1u8, 5u8, Level::Low);
    settings_init();
    atari_init();

    // Press Up (dpad[0]=bit0) + B1 (button[0]=bit1); axes neutral except a0=0x40, a1=0x80, a2=0xAB, a3=0xCD
    // Default analog map swaps (0<->1, 2<->3): raw[0]=0x80 -> a1=0x80, raw[1]=0x40 -> a0=0x40 (also asserts Up)
    let mut info: HidInfo = HidInfo { .. };
    info.clear_fields();
    info.hid_state = HID_STATE_READY;
    info.dpad[0] = 0u16;
    info.button[0] = 1u16;
    info.axis[0] = 8u16;  info.axis_size[0] = 8u8;
    info.axis[1] = 16u16; info.axis_size[1] = 8u8;
    info.axis[2] = 24u16; info.axis_size[2] = 8u8;
    info.axis[3] = 32u16; info.axis_size[3] = 8u8;
    let pkt: [u8; 5] = [0x03u8, 0x80u8, 0x40u8, 0xCDu8, 0xABu8];
    controller_update(0u8, &info, &pkt, 5u16);

    atari_set_mode(MODE_NORMAL);
    atari_poll();
    serial_println("P1:NORMAL");

    // Wait ~5ms then switch to MODE_CYBER directly.
    delay_ms(5u32);
    atari_set_mode(MODE_CYBER);
    atari_poll();
    serial_println("P1:CYBER");

    loop {
        atari_poll();
    }
}
"#;
        let mut files = Vec::new();
        files.extend_from_slice(MOONSHOT_APP_CORE);
        files.push("src/board/proto1/board.aun");
        files.push("chlib/src/uart1.aun");
        files.extend_from_slice(CHLIB_COMMON);
        files.push("chlib/src/usb/hid/hid_types.aun");

        let out = compile_with_inline(&files, "proto1_sim", harness, true);
        let mut sim = Simulator::new();
        sim.load_intel_hex(&out.intel_hex, true).expect("load hex");
        sim.peripherals.gpio.set_external(2, 6, PinDrive::Floating); // P2.6 COM HIGH
        sim.peripherals.gpio.set_external(1, 0, PinDrive::Floating);
        sim.peripherals.gpio.set_external(0, 2, PinDrive::Floating);
        sim.peripherals.gpio.set_external(4, 6, PinDrive::Floating);

        // Wait for P1:NORMAL
        let mut saw_normal = false;
        for _ in 0..40 {
            step_us(&mut sim, 1_000.0);
            let tx = String::from_utf8_lossy(&sim.peripherals.uart0.tx_log);
            if tx.contains("P1:NORMAL") {
                saw_normal = true;
                break;
            }
        }
        assert!(saw_normal, "PROTO1 did not reach P1:NORMAL");
        // PROTO1 NORMAL: Up(0x2000)->P2.0=0, B1(0x0200)->P2.4=0 => out[0] = 0x3F & ~0x11 = 0x2E
        assert_eq!(sim.peripherals.gpio.read_port_latch(2) & 0x3F, 0x2E, "PROTO1 NORMAL P2 output mismatch");

        // Wait for P1:CYBER
        step_us(&mut sim, 8_000.0);
        let tx = String::from_utf8_lossy(&sim.peripherals.uart0.tx_log).to_string();
        assert!(tx.contains("P1:CYBER"), "PROTO1 did not reach P1:CYBER:\n{tx}");

        // Send 2 us REQ LOW pulse on P2.6 (B_IE_RXD1_LO)
        sim.peripherals.gpio.set_external(2, 6, PinDrive::Low);
        step_us(&mut sim, 2.0);
        sim.peripherals.gpio.set_external(2, 6, PinDrive::Floating);

        // On PROTO1: L/H is P2.4 (0=LOW cycle, 1=HIGH cycle), READY is P2.5 (0=ready), nibble is P2[3:0]
        let mut rx_bytes = Vec::with_capacity(6);
        for _ in 0..6 {
            let mut found_l = false;
            for _ in 0..5000 {
                step_us(&mut sim, 0.5);
                let p2 = sim.peripherals.gpio.read_port_latch(2);
                if (p2 & 0x10) == 0 && (p2 & 0x20) == 0 {
                    found_l = true;
                    break;
                }
            }
            assert!(found_l, "PROTO1 timeout waiting for LOW cycle READY");
            let nib_hi = sim.peripherals.gpio.read_port_latch(2) & 0x0F;

            let mut found_h = false;
            for _ in 0..5000 {
                step_us(&mut sim, 0.5);
                let p2 = sim.peripherals.gpio.read_port_latch(2);
                if (p2 & 0x10) != 0 && (p2 & 0x20) == 0 {
                    found_h = true;
                    break;
                }
            }
            assert!(found_h, "PROTO1 timeout waiting for HIGH cycle READY");
            let nib_lo = sim.peripherals.gpio.read_port_latch(2) & 0x0F;
            rx_bytes.push((nib_hi << 4) | nib_lo);
        }

        // buttons = Up(0x2000) | B1(0x0200) = 0x2200 -> d = 0xDDFF -> out[0] = 0x7F, out[5] = 0x7F
        assert_eq!(rx_bytes, [0x7F, 0x48, 0xAC, 0x00, 0xBD, 0x7F], "PROTO1 CyberStick 6-byte frame mismatch");
    }

    // =========================================================================
    // 9. MS2 Board: MODE_NORMAL (Capcom 6B + Rapid Fire) & MODE_LR (Libble Rabble)
    // =========================================================================

    #[test]
    fn ms2_normal_rapid_fire_and_libble_rabble_on_sim559() {
        let harness = r#"
use atari::*;
use ch559::*;
use controller::*;
use gpio::*;
use hid_types::*;
use led::*;
use serial::*;
use settings::*;
use timer3::*;

pub fn main() {
    ch559_initialize();
    timer3_tick_init();
    led_init(1u8, 5u8, Level::Low);
    settings_init();
    atari_init();

    // Configure button[0] (entry 4) to rapid-fire sequence 1 (50% duty, 16ms frame)
    let mut cfg: [u8; 70] = [0u8; 70];
    critical {
        settings_load_map_locked(&mut cfg);
        cfg[4u16 * 4u16 +% 2u16] = 1u8; // entry 4 rapid_fire = 1
        settings_save_map_locked(&cfg);
    }

    // Feed: Up(dpad[0]=bit0) + btn0(B1 rapid, bit1) + btn2(B3, bit2) + Right stick right/down (a2=0xC0, a3=0xC0)
    // Default analog map: raw[2]->a3, raw[3]->a2, so raw[2]=0xC0, raw[3]=0xC0 gives rx=0xC000, ry=0xC000!
    // Keep raw[0]=0x80, raw[1]=0x80 (neutral left stick).
    let mut info: HidInfo = HidInfo { .. };
    info.clear_fields();
    info.hid_state = HID_STATE_READY;
    info.dpad[0] = 0u16;
    info.button[0] = 1u16;
    info.button[2] = 2u16;
    info.axis[0] = 8u16;  info.axis_size[0] = 8u8;
    info.axis[1] = 16u16; info.axis_size[1] = 8u8;
    info.axis[2] = 24u16; info.axis_size[2] = 8u8;
    info.axis[3] = 32u16; info.axis_size[3] = 8u8;
    let pkt: [u8; 5] = [0x07u8, 0x80u8, 0x80u8, 0xC0u8, 0xC0u8];
    controller_update(0u8, &info, &pkt, 5u16);

    atari_set_mode(MODE_NORMAL);
    atari_poll();
    serial_println("MS2:NORMAL");

    // Run ~80 ms of NORMAL mode polling with continuous HID reports so rapid-fire toggles across 16ms frames
    for _ in 0u16..250u16 {
        controller_update(0u8, &info, &pkt, 5u16);
        atari_poll();
        delay_us(200u32);
    }

    atari_set_mode(MODE_LR);
    atari_poll();
    serial_println("MS2:LR");

    loop {
        controller_update(0u8, &info, &pkt, 5u16);
        atari_poll();
    }
}
"#;
        let mut files = Vec::new();
        files.extend_from_slice(MOONSHOT_APP_CORE);
        files.push("src/board/ms2/board.aun");
        files.extend_from_slice(CHLIB_COMMON);
        files.push("chlib/src/usb/hid/hid_types.aun");

        let out = compile_with_inline(&files, "ms2_modes_sim", harness, true);
        let mut sim = Simulator::new();
        sim.load_intel_hex(&out.intel_hex, true).expect("load hex");
        sim.peripherals.gpio.set_external(4, 6, PinDrive::Floating);

        // Wait for MS2:NORMAL
        let mut saw_normal = false;
        for _ in 0..40 {
            step_us(&mut sim, 1_000.0);
            let tx = String::from_utf8_lossy(&sim.peripherals.uart0.tx_log);
            if tx.contains("MS2:NORMAL") {
                saw_normal = true;
                break;
            }
        }
        assert!(saw_normal, "MS2 did not reach MS2:NORMAL");

        // Sample P2.5 (B1 rapid-fire) across ~70 ms: should observe BOTH pressed (0x1D) and released (0x3D)
        // Meanwhile Up (P2.1=0) and B3 (P3.4=0 -> 0xE3) stay steady!
        let mut saw_b1_on = false;
        let mut saw_b1_off = false;
        for _ in 0..35 {
            step_us(&mut sim, 2_000.0);
            let p2 = sim.peripherals.gpio.read_port_latch(2);
            let p3 = sim.peripherals.gpio.read_port_latch(3);
            let p4 = sim.peripherals.gpio.read_port_latch(4);
            assert_eq!(p3, 0xE3, "MS2 NORMAL Capcom B3 (P3.4=0) mismatch");
            assert_eq!(p4, 0xE3, "MS2 NORMAL Capcom P4_OUT mismatch");
            if p2 == 0x1D {
                saw_b1_on = true;
            } else if p2 == 0x3D {
                saw_b1_off = true;
            }
        }
        assert!(saw_b1_on && saw_b1_off, "rapid-fire B1 did not toggle (on={saw_b1_on}, off={saw_b1_off})");

        // Wait for MS2:LR
        let mut saw_lr = false;
        for _ in 0..120 {
            step_us(&mut sim, 1_000.0);
            let tx = String::from_utf8_lossy(&sim.peripherals.uart0.tx_log);
            if tx.contains("MS2:LR") {
                saw_lr = true;
                break;
            }
        }
        let tx = String::from_utf8_lossy(&sim.peripherals.uart0.tx_log).to_string();
        assert!(saw_lr, "MS2 did not reach MS2:LR:\n{tx}");

        // Libble Rabble: Up(P2.1=0), Right-stick Right(P3.6=0) + Down(P4.1=0)
        // P2 has bit1=0 (and bit5 toggles with rapid B1 -> 0x1D or 0x3D)
        // P3 has bit6=0 (and bit4 toggles with rapid B1 -> 0xA0 or 0xB0)
        // P4_OUT has bit1=0 -> 0x01
        let p2_lr = sim.peripherals.gpio.read_port_latch(2);
        let p3_lr = sim.peripherals.gpio.read_port_latch(3);
        let p4_lr = sim.peripherals.gpio.read_port_latch(4);
        assert!(p2_lr == 0x1D || p2_lr == 0x3D, "MS2 LR P2=0x{p2_lr:02X}");
        assert!(p3_lr == 0xA0 || p3_lr == 0xB0, "MS2 LR P3=0x{p3_lr:02X}");
        assert_eq!(p4_lr, 0x01, "MS2 LR P4_OUT (right-stick down) mismatch");
    }
}
