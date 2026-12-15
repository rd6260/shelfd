# Install shelfd as a systemd service on this machine.
#
#   make install                first install: user, config, service, started
#   make update                 rebuild and restart with the current checkout
#   make uninstall              remove the service and binary, keep data and config
#   make uninstall PURGE=1      also delete the config, the data (database,
#                               reading progress) and the shelfd user
#
# Run as your own user, not with sudo: it builds with your cargo and calls
# sudo only for the steps that need root.

BIN     := /usr/local/bin/shelfd
CONFDIR := /etc/shelfd
CONFIG  := $(CONFDIR)/config.toml
UNIT    := /etc/systemd/system/shelfd.service
DATADIR := /var/lib/shelfd
USER_   := shelfd
BUILT   := target/release/shelfd

SUDO := sudo

.PHONY: help build install update uninstall not-root check-libraries wait-started

help:
	@sed -n '3,7p' Makefile | sed 's/^# //'

not-root:
	@if [ "$$(id -u)" = 0 ]; then \
		echo "Run make as your own user (without sudo); it asks for sudo when it needs it."; \
		exit 1; \
	fi

build: not-root
	cargo build --release --locked

install: build
	@if [ -e $(UNIT) ]; then echo "shelfd is already installed: use 'make update'."; exit 1; fi
	$(SUDO) install -m755 $(BUILT) $(BIN)
	@id $(USER_) >/dev/null 2>&1 || \
		$(SUDO) useradd --system --no-create-home --shell /usr/sbin/nologin $(USER_)
	$(SUDO) install -d -m755 $(CONFDIR)
	@if [ -e $(CONFIG) ]; then \
		echo "Keeping the existing $(CONFIG)."; \
	else \
		$(BUILT) --print-config | $(SUDO) tee $(CONFIG) >/dev/null && \
		$(SUDO) chmod 644 $(CONFIG) && \
		echo "Wrote a demo config to $(CONFIG): add your [[library]] blocks with" && \
		echo "'sudoedit $(CONFIG)', then 'sudo systemctl restart shelfd'."; \
	fi
	$(SUDO) install -m644 deploy/shelfd.service $(UNIT)
	$(SUDO) systemctl daemon-reload
	$(SUDO) systemctl enable --now shelfd
	@$(MAKE) --no-print-directory wait-started check-libraries

update: build
	@if [ ! -e $(UNIT) ]; then echo "shelfd is not installed: use 'make install'."; exit 1; fi
	$(SUDO) install -m755 $(BUILT) $(BIN)
	$(SUDO) install -m644 deploy/shelfd.service $(UNIT)
	$(SUDO) systemctl daemon-reload
	$(SUDO) systemctl restart shelfd
	@$(MAKE) --no-print-directory wait-started check-libraries

uninstall: not-root
	-$(SUDO) systemctl disable --now shelfd
	$(SUDO) rm -f $(UNIT) $(BIN)
	$(SUDO) systemctl daemon-reload
ifeq ($(PURGE),1)
	$(SUDO) rm -rf $(CONFDIR) $(DATADIR)
	-$(SUDO) userdel $(USER_)
	@echo "shelfd removed, with its config, data and user."
else
	@echo "shelfd removed. Kept: $(CONFIG), $(DATADIR) (database, reading progress)"
	@echo "and the $(USER_) user. 'make uninstall PURGE=1' deletes them too."
endif

# Fails with the service's last log lines if it didn't stay up.
wait-started:
	@sleep 2
	@if systemctl is-active --quiet shelfd; then \
		echo "shelfd is running ($$($(BIN) --version 2>/dev/null || echo started))."; \
		echo "Logs: journalctl -u shelfd -f"; \
	else \
		echo "shelfd failed to start:"; \
		$(SUDO) journalctl -u shelfd -n 30 --no-pager; \
		exit 1; \
	fi

# Warns about library folders the service user can't read (see README).
check-libraries:
	@sed -n 's/^[[:space:]]*path[[:space:]]*=[[:space:]]*"\(.*\)"[[:space:]]*$$/\1/p' $(CONFIG) | \
	while IFS= read -r dir; do \
		if ! $(SUDO) -u $(USER_) test -r "$$dir" -a -x "$$dir"; then \
			echo "Warning: the $(USER_) user can't read $$dir. Grant it with:"; \
			echo "  sudo setfacl -R -m u:$(USER_):rX '$$dir' && sudo setfacl -R -d -m u:$(USER_):rX '$$dir'"; \
		fi; \
	done
