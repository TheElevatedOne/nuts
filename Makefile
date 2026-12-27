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

.PHONY: all build test textures install uninstall package clean

all: build

build:
	$(CARGO) build --release

# The config tests run on this machine; the DLL itself only runs in the game.
test:
	$(CARGO) test --target $(HOST)

# Without a texture pack in work/, takes a finished one from the address in NUTS_TEXTURES_URL or work/textures.url, if there is
# one. The address is private: it must not show up in the repository or in a log.
PAK          := Game-WindowsNoEditor_0_P.pak
PACKED       := work/nuts-textures.zip
PACKED_SUM   := 83c7535db8a09dcce291953f6626d308527aab6ccc39fd58de6bf28913a6dd56
textures:
	@if [ -f "work/$(PAK)" ]; then exit 0; fi; \
	url=$${NUTS_TEXTURES_URL:-$$(cat work/textures.url 2>/dev/null)}; \
	if [ -z "$$url" ]; then echo "no texture pack; the README says how to make one"; exit 0; fi; \
	mkdir -p work; good() { echo "$(PACKED_SUM)  $(PACKED)" | sha256sum -c --status 2>/dev/null; }; \
	if ! good; then \
		echo "getting the texture pack (1.3 GB)"; \
		printf 'url = "%s"\n' "$$url" | curl -fL -sS --retry 3 -C - -o "$(PACKED)" -K - || exit 1; \
		good || { echo "$(PACKED) is not the expected file; delete it and try again"; exit 1; }; \
	fi; \
	unzip -p "$(PACKED)" "work/$(PAK)" > "work/$(PAK).part" && mv "work/$(PAK).part" "work/$(PAK)" && rm "$(PACKED)"

# New files only; nothing of the game is changed. Settings that the player has changed are kept.
AMD          := $(wildcard .tools/ffx/Kits/FidelityFX/signedbin/*.dll)
install: build textures
	@test -f "$(BIN_DIR)/Game-Win64-Shipping.exe" || { echo "no game in $(GAME_DIR)"; exit 1; }
	@if [ -f "$(BIN_DIR)/dxgi.dll" ] && ! grep -q 'nuts\.toml' "$(BIN_DIR)/dxgi.dll"; then echo "another mod's dxgi.dll is there"; exit 1; fi
	install -m644 "$(DLL)" "$(BIN_DIR)/dxgi.dll"
	install -m644 $(AMD) "$(BIN_DIR)/"
	@if [ ! -f "$(BIN_DIR)/nuts.toml" ] || cmp -s "$(BIN_DIR)/nuts.toml" .rig/installed.toml; then \
		install -m644 nuts.toml "$(BIN_DIR)/nuts.toml"; mkdir -p .rig; cp nuts.toml .rig/installed.toml; \
	else echo "kept the changed nuts.toml"; fi
	@off=""; if [ -f "$(PAK_DIR)/$(PAK).off" ]; then off=.off; fi; \
		if [ -f "work/$(PAK)" ]; then install -m644 "work/$(PAK)" "$(PAK_DIR)/$(PAK)$$off"; fi
	@echo "installed; Steam launch options: WINEDLLOVERRIDES=\"dxgi=n,b\" MANGOHUD=1 %command%"

uninstall:
	@if [ -f "$(BIN_DIR)/dxgi.dll" ] && grep -q 'nuts\.toml' "$(BIN_DIR)/dxgi.dll"; then rm -f "$(BIN_DIR)/dxgi.dll"; fi
	rm -f "$(BIN_DIR)"/nuts.toml "$(BIN_DIR)"/nuts.log "$(BIN_DIR)"/nuts.frames.csv \
		$(foreach dll,$(notdir $(AMD)),"$(BIN_DIR)/$(dll)") "$(PAK_DIR)/$(PAK)" "$(PAK_DIR)/$(PAK).off"

# The archives for a release, in nexus/: the mod, and the texture pack if work/ has one.
package: build textures
	FFX="$(dir $(firstword $(AMD)))" CARGO="$(CARGO)" tools/package.sh

clean:
	$(CARGO) clean
