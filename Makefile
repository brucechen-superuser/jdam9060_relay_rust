.PHONY: build build-release clean check dist

BIN_DIR := target/debug
KEEP_BINS := jdam9060_relay pressure_test

build:
	cargo build --workspace
	@find "$(BIN_DIR)" -mindepth 1 -maxdepth 1 \
		! -name 'jdam9060_relay' \
		! -name 'pressure_test' \
		-exec rm -rf {} +

build-release:
	cargo build --workspace --release

clean:
	cargo clean
	rm -rf target

check:
	cargo check --workspace