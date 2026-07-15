# timedated-shim

`timedated-shim` provides the `org.freedesktop.timedate1` interface on Linux
systems without systemd. It allows desktop settings panels such as KDE Plasma
to manage automatic time synchronization, the system clock, the timezone, and
the hardware clock through the system's existing services.

## Why

KDE does not control `chronyd`, `ntpd`, or an init system directly. Its Date &
Time settings use `org.freedesktop.timedate1`, which is normally provided by
`systemd-timedated`. On systems without systemd the interface may be missing,
causing KDE to report:

```text
Unable to change NTP settings
```

This project supplies that interface without replacing the init system or the
NTP daemon.

## Support

The following init systems are detected automatically:

| Init system | Service tools |
| --- | --- |
| dinit | `dinitctl` |
| OpenRC | `rc-service`, `rc-update` |
| runit | `sv` |
| s6/s6-rc | `s6` |

Service definitions for chrony, ntp, and openntpd are recognized. The NTP
daemon and the matching service package must already be installed.

For example, chrony on Artix with dinit can be installed with:

```sh
sudo pacman -S --needed chrony chrony-dinit
```

Use `chrony-openrc`, `chrony-runit`, or `chrony-s6` for the corresponding init
system.

## Requirements

- Linux
- system D-Bus
- polkit and a graphical authentication agent
- tzdata and util-linux
- Rust 1.87 or newer and Cargo for building

## Build

```sh
cargo build --release --locked
cargo test --locked
```

The resulting executable is written to `target/release/timedated-shim`.

Before installing, the detected init system and NTP service can be checked
without changing the system:

```sh
./target/release/timedated-shim --check
```

Use `sudo` if the service manager does not expose its state to regular users.
Detection can also be overridden when diagnosing an unusual setup:

```sh
./target/release/timedated-shim --check --init dinit --service chrony
```

## Install on Artix

The included PKGBUILD creates a package from the current source checkout:

```sh
cd packaging/artix
makepkg -si
```

Only one service can provide `org.freedesktop.timedate1`. Remove another
provider, such as `openrc-settingsd`, before installing `timedated-shim`.

To install without a package:

```sh
make build
sudo make install

sudo dbus-send --system --type=method_call \
  --dest=org.freedesktop.DBus \
  /org/freedesktop/DBus \
  org.freedesktop.DBus.ReloadConfig
```

## Usage

There is no init service to enable. The system D-Bus starts `timedated-shim`
when an application first requests `org.freedesktop.timedate1`. Opening KDE's
Date & Time settings is enough to activate it.

Activation can be tested manually:

```sh
dbus-send --system --print-reply \
  --dest=org.freedesktop.timedate1 \
  /org/freedesktop/timedate1 \
  org.freedesktop.DBus.Peer.Ping
```

The daemon may also be run in the foreground for debugging:

```sh
sudo /usr/lib/timedated-shim
```

## How it works

KDE sends time-related requests over the system D-Bus. D-Bus activates
`timedated-shim`, and polkit checks whether the calling user is allowed to make
the requested change.

The daemon detects the active init system and its installed NTP service. It
then translates `SetNTP` calls into the native enable, disable, start, and stop
operations. Other calls update the system clock, `/etc/localtime`,
`/etc/adjtime`, and the hardware clock as appropriate.

The synchronization state is read from the Linux kernel rather than from the
output of a particular NTP client. Service names and timezone paths are
validated before use, and external commands are executed without a shell.

## Uninstall

For the Artix package:

```sh
sudo pacman -Rns timedated-shim
```

For a manual installation:

```sh
sudo pkill -x timedated-shim || true
sudo make uninstall

sudo dbus-send --system --type=method_call \
  --dest=org.freedesktop.DBus \
  /org/freedesktop/DBus \
  org.freedesktop.DBus.ReloadConfig
```

## License

Licensed under the GNU General Public License, version 3 or any later version.
See [LICENSE](LICENSE).
