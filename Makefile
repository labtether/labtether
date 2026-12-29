.PHONY: help fmt lint test audit check desktop hub-up hub-down push-relay-test check-docs check-line-limit

help:
	@echo "Targets:"
	@echo "  fmt              - Format Rust workspace (cargo fmt)"
	@echo "  lint             - Clippy check across Rust workspace (-D warnings)"
	@echo "  test             - Run Rust workspace tests"
	@echo "  audit            - Run workspace invariant and v3 cutover audit"
	@echo "  check            - Run fmt, clippy, tests, audit, line-limit, and privacy check"
	@echo "  desktop          - Launch GPUI desktop app (labtether-desktop)"
	@echo "  hub-up           - Build this checkout and start PostgreSQL 19 + the Hub"
	@echo "  hub-down         - Stop v3 Docker Compose stack"
	@echo "  push-relay-test  - Run Cloudflare Push Relay Worker tests"
	@echo "  check-docs       - Run markdown lint and local link checks"
	@echo "  check-line-limit - Enforce 500 code-line limit and personal-info scan"

fmt:
	@cd rust && cargo fmt --all

lint:
	@cd rust && cargo clippy --locked --workspace --all-targets -- -D warnings

test:
	@cd rust && cargo test --locked --workspace

audit:
	@cd rust && cargo xtask verify-workspace && cargo xtask cutover-audit

check: check-line-limit push-relay-test audit
	@cd rust && cargo fmt --all -- --check
	@cd rust && cargo clippy --locked --workspace --all-targets -- -D warnings
	@cd rust && cargo test --locked --workspace

desktop:
	@cd rust && cargo run --locked -p labtether-desktop

hub-up:
	@cd rust/deploy && docker compose -f docker-compose.v3.yml -f docker-compose.build.yml up -d --build

hub-down:
	@cd rust/deploy && docker compose -f docker-compose.v3.yml down

push-relay-test:
	@cd rust && cargo test --locked -p labtether-push-relay

check-docs:
	@./scripts/check-docs.sh

check-line-limit:
	@python3 scripts/ci/check-line-limit.py
	@python3 scripts/ci/check-private-info.py
