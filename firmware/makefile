AUN      ?= ./chlib/third_party/aun/target/release/aun
# TODO(https://github.com/toyoshim-i/aun/issues/1035): Full firmware requires
# --release because --debug disables #[inline(always)] inlining and fails
# mcs51 reentrancy checks on command_execute helpers.
AUNFLAGS ?= --release
OUT_DIR  ?= build
TARGET   = moonshot

CHLIB_SRCS = \
	chlib/src/ch559_target.aun \
	chlib/src/io.aun \
	chlib/src/ch559.aun \
	chlib/src/gpio.aun \
	chlib/src/serial.aun \
	chlib/src/timer3.aun \
	chlib/src/flash.aun \
	chlib/src/led.aun \
	chlib/src/i2c.aun \
	chlib/src/usb/usb.aun \
	chlib/src/usb/usb_device.aun \
	chlib/src/usb/cdc_device.aun \
	chlib/src/usb/usb_host.aun \
	chlib/src/usb/hid/hid_types.aun \
	chlib/src/usb/hid/hid_keyboard.aun \
	chlib/src/usb/hid/hid_mouse.aun \
	chlib/src/usb/hid/hid_dualshock3.aun \
	chlib/src/usb/hid/hid_guncon3.aun \
	chlib/src/usb/hid/hid_switch.aun \
	chlib/src/usb/hid/hid_xbox.aun \
	chlib/src/usb/hid/hid.aun

APP_SRCS = \
	src/main.aun \
	src/version.aun \
	src/settings.aun \
	src/controller.aun \
	src/command.aun \
	src/atari.aun \
	src/grove.aun

.PHONY: all aun-cli test sim-test program program_proto1 run config prod clean

all: $(TARGET).bin $(TARGET)_proto1.bin

aun-cli:
	cargo build --manifest-path chlib/third_party/aun/Cargo.toml --bin aun --release

test:
	$(AUN) test aun.toml

sim-test:
	cargo test --manifest-path sim_tests/Cargo.toml --release -- --nocapture

program: $(TARGET).bin
	ch559flasher -e -w $<

program_proto1: $(TARGET)_proto1.bin
	ch559flasher -e -w $<

run: program
	ch559flasher -b

config:
	ch559flasher -g 46

prod:
	ch559flasher -g 46 -E -w ../docs/firmwares/ms2_v1_02_0.bin -b

clean:
	rm -rf $(OUT_DIR) $(TARGET).bin $(TARGET)_proto1.bin

$(OUT_DIR)/ms2 $(OUT_DIR)/proto1:
	mkdir -p $@

$(TARGET).bin: $(APP_SRCS) src/board/ms2/board.aun $(CHLIB_SRCS) | $(OUT_DIR)/ms2
	$(AUN) build $(AUNFLAGS) -o $(OUT_DIR)/ms2 $(APP_SRCS) src/board/ms2/board.aun $(CHLIB_SRCS)
	cp $(OUT_DIR)/ms2/main.bin $@

$(TARGET)_proto1.bin: $(APP_SRCS) src/board/proto1/board.aun $(CHLIB_SRCS) chlib/src/uart1.aun | $(OUT_DIR)/proto1
	$(AUN) build $(AUNFLAGS) -o $(OUT_DIR)/proto1 $(APP_SRCS) src/board/proto1/board.aun $(CHLIB_SRCS) chlib/src/uart1.aun
	cp $(OUT_DIR)/proto1/main.bin $@
