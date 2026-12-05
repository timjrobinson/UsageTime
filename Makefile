PREFIX ?= $(HOME)/.local
UNITS  ?= $(HOME)/.config/systemd/user

.PHONY: build web release test install uninstall demo android install-macos uninstall-macos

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

# The Android app. Needs a JDK (17 or newer) and the Android SDK, found through
# JAVA_HOME and ANDROID_HOME or android/local.properties.
android:
	cd android && ./gradlew testDebugUnitTest assembleDebug
	@echo
	@echo "Built android/app/build/outputs/apk/debug/app-debug.apk"
	@echo "Install it with: adb install -r android/app/build/outputs/apk/debug/app-debug.apk"

# The macOS client, as a menu bar app that starts at login. Run on the Mac.
# The server is not installed: point the client at one with Configure….
MAC_APP   = $(HOME)/Applications/UsageTime.app
MAC_AGENT = $(HOME)/Library/LaunchAgents/org.usagetime.client.plist

install-macos:
	cargo build --release -p usagetime-client
	-launchctl bootout gui/$$(id -u)/org.usagetime.client 2>/dev/null
	mkdir -p $(MAC_APP)/Contents/MacOS $(HOME)/Library/LaunchAgents $(HOME)/Library/Logs
	cp target/release/usagetime-client $(MAC_APP)/Contents/MacOS/usagetime-client
	cp contrib/macos/Info.plist $(MAC_APP)/Contents/Info.plist
	codesign --force --sign - $(MAC_APP)
	sed 's|@HOME@|$(HOME)|g' contrib/macos/org.usagetime.client.plist > $(MAC_AGENT)
	launchctl bootstrap gui/$$(id -u) $(MAC_AGENT)
	@echo
	@echo "Installed and started: look for the clock in the menu bar."
	@echo "Allow UsageTime under System Settings > Privacy & Security > Accessibility"
	@echo "so it can read window titles, then choose Configure… from its menu."

uninstall-macos:
	-launchctl bootout gui/$$(id -u)/org.usagetime.client
	rm -rf $(HOME)/Applications/UsageTime.app
	rm -f $(MAC_AGENT)
