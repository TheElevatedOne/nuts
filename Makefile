# Needs Rust with the x86_64-pc-windows-gnu target and mingw-w64 gcc. With TOOLCHAIN set to a directory that
# holds its own rustup/, cargo/ and mingw/ (as .tools/rust on the author's PC), that one is used instead.
TOOLCHAIN    ?= $(CURDIR)/.tools/rust
ifneq ($(wildcard $(TOOLCHAIN)/cargo/bin/cargo),)
export RUSTUP_HOME := $(TOOLCHAIN)/rustup
export CARGO_HOME  := $(TOOLCHAIN)/cargo
export PATH  := $(TOOLCHAIN)/mingw/usr/bin:$(PATH)
CARGO        := $(CARGO_HOME)/bin/cargo
else
CARGO        := cargo
endif

# This machine's paths don't belong in files that other people download.
export RUSTFLAGS := --remap-path-prefix=$(HOME)=~

DLL          := target/x86_64-pc-windows-gnu/release/nuts.dll
GAME_DIR     ?= $(HOME)/.local/share/Steam/steamapps/common/Venineth
BIN_DIR      := $(GAME_DIR)/Game/Binaries/Win64
PAK_DIR      := $(GAME_DIR)/Game/Content/Paks
HOST         := $(shell rustc -vV 2>/dev/null | sed -n 's/^host: //p')

.PHONY: all build test install uninstall clean

all: build

build:
	$(CARGO) build --release

# The config tests run on this machine; the DLL itself only runs in the game.
test:
	$(CARGO) test --target $(HOST)

# New files only; nothing of the game is changed. Settings that the player has changed are kept.
AMD          := $(wildcard .tools/ffx/Kits/FidelityFX/signedbin/*.dll)
PAK          := Game-WindowsNoEditor_0_P.pak
TEXTURES     := $(wildcard work/$(PAK))
install: build
	@test -f "$(BIN_DIR)/Game-Win64-Shipping.exe" || { echo "no game in $(GAME_DIR)"; exit 1; }
	@if [ -f "$(BIN_DIR)/dxgi.dll" ] && ! grep -q 'nuts\.toml' "$(BIN_DIR)/dxgi.dll"; then echo "another mod's dxgi.dll is there"; exit 1; fi
	install -m644 "$(DLL)" "$(BIN_DIR)/dxgi.dll"
	install -m644 $(AMD) "$(BIN_DIR)/"
	@if [ ! -f "$(BIN_DIR)/nuts.toml" ] || cmp -s "$(BIN_DIR)/nuts.toml" .rig/installed.toml; then \
		install -m644 nuts.toml "$(BIN_DIR)/nuts.toml"; mkdir -p .rig; cp nuts.toml .rig/installed.toml; \
	else echo "kept the changed nuts.toml"; fi
	@off=""; if [ -f "$(PAK_DIR)/$(PAK).off" ]; then off=.off; fi; \
		if [ -n "$(TEXTURES)" ]; then install -m644 $(TEXTURES) "$(PAK_DIR)/$(PAK)$$off"; fi
	@echo "installed; Steam launch options: WINEDLLOVERRIDES=\"dxgi=n,b\" MANGOHUD=1 %command%"

uninstall:
	@if [ -f "$(BIN_DIR)/dxgi.dll" ] && grep -q 'nuts\.toml' "$(BIN_DIR)/dxgi.dll"; then rm -f "$(BIN_DIR)/dxgi.dll"; fi
	rm -f "$(BIN_DIR)"/nuts.toml "$(BIN_DIR)"/nuts.log "$(BIN_DIR)"/nuts.frames.csv \
		$(foreach dll,$(notdir $(AMD)),"$(BIN_DIR)/$(dll)") "$(PAK_DIR)/$(PAK)" "$(PAK_DIR)/$(PAK).off"

clean:
	$(CARGO) clean
