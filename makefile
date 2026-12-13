.PHONY: test example
test:
	cargo test --workspace --all-targets

archives:
	cargo run --example archives

basic:
	cargo run --example basic
