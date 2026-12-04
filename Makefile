PREFIX ?= $(HOME)/.local
UNITS  ?= $(HOME)/.config/systemd/user

.PHONY: build web release test install uninstall demo

build: web release

# The web UI is embedded into the server binary, so it is built first.
web:
	cd web && npm ci && npm run build

release:
	cargo build --release

test:
	cargo test --workspace
	cd web && npm run check

install: build
	install -Dm755 target/release/usagetime-server $(PREFIX)/bin/usagetime-server
	install -Dm755 target/release/usagetime-client $(PREFIX)/bin/usagetime-client
	install -Dm644 contrib/systemd/usagetime-server.service $(UNITS)/usagetime-server.service
	install -Dm644 contrib/systemd/usagetime-client.service $(UNITS)/usagetime-client.service
	@echo
	@echo "Installed. To start now and on every login:"
	@echo "  systemctl --user daemon-reload"
	@echo "  systemctl --user enable --now usagetime-server usagetime-client"

uninstall:
	-systemctl --user disable --now usagetime-server usagetime-client
	rm -f $(PREFIX)/bin/usagetime-server $(PREFIX)/bin/usagetime-client
	rm -f $(UNITS)/usagetime-server.service $(UNITS)/usagetime-client.service

# Throwaway server on port 7879 filled with sample data, for exploring the UI.
demo: build
	rm -f /tmp/usagetime-demo.db*
	target/release/usagetime-server --db /tmp/usagetime-demo.db --bind 127.0.0.1:7879 & \
	sleep 1 && node scripts/seed-demo.mjs http://127.0.0.1:7879 && wait
