AUN ?= ../firmware/chlib/third_party/aun/target/release/aun
AUN_FLAGS ?= --release --opt size

COMMON_SRCS = \
	src/msconf.aun \
	src/comm.aun \
	src/mscmd.aun \
	src/layout_config.aun

X68K_SRCS = \
	src/main_x68k.aun \
	$(COMMON_SRCS) \
	src/platform/x68k/ui_res.aun \
	src/platform/x68k/platform.aun

WASM_SRCS = \
	src/main_wasm.aun \
	$(COMMON_SRCS) \
	src/platform/utf8/ui_res.aun \
	src/platform/wasm/platform.aun

.PHONY: all x68k wasm test host-test sim-test wasm-test clean

all: msconf.x wasm

x68k: msconf.x

build/x68k/main_x68k.x: $(X68K_SRCS)
	@mkdir -p build/x68k
	$(AUN) build $(AUN_FLAGS) --format x -o build/x68k $(X68K_SRCS)

msconf.x: build/x68k/main_x68k.x
	cp $< $@

build/wasm/main_wasm.wasm: $(WASM_SRCS)
	@mkdir -p build/wasm
	$(AUN) build $(AUN_FLAGS) --format wasm -o build/wasm $(WASM_SRCS)

wasm: build/wasm/main_wasm.wasm wasm/msconf.js
	cp build/wasm/main_wasm.wasm ../docs/msconf.wasm
	cp wasm/msconf.js ../docs/msconf.js

host-test:
	$(AUN) test aun.toml

sim-test: build/x68k/main_x68k.x
	cd sim_tests && cargo test

wasm-test: build/wasm/main_wasm.wasm wasm/msconf.js
	node test/wasm_e2e.mjs

test: host-test sim-test wasm-test

clean:
	rm -rf build
