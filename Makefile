PREFIX ?= /usr
LIBEXECDIR ?= $(PREFIX)/lib
DATADIR ?= $(PREFIX)/share
DESTDIR ?=

.PHONY: build check test install uninstall

build:
	cargo build --release --locked

test:
	cargo test --locked

check:
	target/release/timedated-shim --check

install:
	@test -x target/release/timedated-shim || { echo "Run 'make build' first"; exit 1; }
	@if test -e $(DESTDIR)$(DATADIR)/dbus-1/system-services/org.freedesktop.timedate1.service \
	  && ! grep -q '/timedated-shim' $(DESTDIR)$(DATADIR)/dbus-1/system-services/org.freedesktop.timedate1.service; then \
		echo "Another timedate1 provider is installed; refusing to overwrite it"; exit 1; \
	fi
	install -Dm755 target/release/timedated-shim $(DESTDIR)$(LIBEXECDIR)/timedated-shim
	install -Dm644 data/org.freedesktop.timedate1.service $(DESTDIR)$(DATADIR)/dbus-1/system-services/org.freedesktop.timedate1.service
	install -Dm644 data/org.freedesktop.timedate1.conf $(DESTDIR)$(DATADIR)/dbus-1/system.d/org.freedesktop.timedate1.conf
	install -Dm644 data/org.freedesktop.timedate1.policy $(DESTDIR)$(DATADIR)/polkit-1/actions/org.freedesktop.timedate1.policy
	install -Dm644 LICENSE $(DESTDIR)$(DATADIR)/licenses/timedated-shim/LICENSE
	install -Dm644 README.md $(DESTDIR)$(DATADIR)/doc/timedated-shim/README.md

uninstall:
	@if test -z "$(DESTDIR)"; then pkill -x timedated-shim 2>/dev/null || true; fi
	rm -f $(DESTDIR)$(LIBEXECDIR)/timedated-shim
	rm -f $(DESTDIR)$(DATADIR)/dbus-1/system-services/org.freedesktop.timedate1.service
	rm -f $(DESTDIR)$(DATADIR)/dbus-1/system.d/org.freedesktop.timedate1.conf
	rm -f $(DESTDIR)$(DATADIR)/polkit-1/actions/org.freedesktop.timedate1.policy
	rm -f $(DESTDIR)$(DATADIR)/licenses/timedated-shim/LICENSE
	rm -f $(DESTDIR)$(DATADIR)/doc/timedated-shim/README.md
