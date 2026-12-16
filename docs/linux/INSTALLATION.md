# Installing Poltergeist on Linux

## Supported package

The published self-extracting installer is:

`poltergeist-linux-x86_64.run`

It targets 64-bit Intel/AMD Linux systems. It installs files for the current user; it does not install the application binaries system-wide.

## 1. Install runtime dependencies

The GTK desktop application needs GTK4 and libadwaita runtime libraries.

Fedora:

```bash
sudo dnf install gtk4 libadwaita
```

Debian or Ubuntu:

```bash
sudo apt install libgtk-4-1 libadwaita-1-0
```

Arch Linux:

```bash
sudo pacman -S gtk4 libadwaita
```

openSUSE:

```bash
sudo zypper install libgtk-4-1 libadwaita-1-0
```

Package names can vary by distribution release.

## 2. Install the application

Download `poltergeist-linux-x86_64.run`, open a terminal in the download directory and run:

```bash
chmod +x poltergeist-linux-x86_64.run
./poltergeist-linux-x86_64.run
```

The installer places the GTK application and CLI in `~/.local/bin`, installs application icons and creates a desktop-menu entry.

Open the desktop application menu and search for **Poltergeist**.

You can also launch it from a terminal:

```bash
~/.local/bin/poltergeist-gtk
```

If `~/.local/bin` is in your `PATH`, use `poltergeist-gtk`.

## 3. Enable real mouse and keyboard automation

Real input uses the Linux `uinput` virtual input device. The installer can ask for permission to configure it. This step requires administrator authorization because it installs a udev rule and configures the `uinput` kernel module.

If you skipped the prompt, run the installer again:

```bash
./poltergeist-linux-x86_64.run
```

To install the application without attempting input-device setup:

```bash
./poltergeist-linux-x86_64.run --no-input-setup
```

After input setup, log out of your desktop session and log back in so the user-device permissions are refreshed.

Without access to `/dev/uinput`, real input automation may be unavailable. Do not run the whole desktop application as root to work around this.

## 4. Build and install from source

For contributors who want to build locally, install Rust and the development packages first.

Fedora example:

```bash
sudo dnf install gcc pkgconf-pkg-config gtk4-devel libadwaita-devel
```

Then, from the repository root:

```bash
cargo build --release -p poltergeist-gtk -p poltergeist-cli
```

To install the locally built binaries and desktop files:

```bash
./packaging/linux/install-app.sh
```

The source installer expects the GTK development packages and builds the binaries itself.

For real mouse and keyboard input after a source installation, run the repository's uinput setup script once:

```bash
./packaging/linux/setup-uinput.sh
```

This requires administrator authorization. Log out and back in afterward so device permissions are refreshed.

## 5. Verify the installation

```bash
~/.local/bin/poltergeist-gtk
~/.local/bin/poltergeist --help
```

The first command opens the desktop application. The second displays CLI help.

## Uninstall

Run the downloaded installer with:

```bash
./poltergeist-linux-x86_64.run --uninstall
```

This removes the installed application binaries, desktop entry and icons. It intentionally keeps user settings in `~/.config/poltergeist`.

The installer prints the commands needed to remove the udev rule and module configuration if you also want to revoke the input-device setup. Review those paths before removing them.

## Installer options

```text
--help                Show installer help
--version             Show packaged version
--no-input-setup      Skip the optional input-device setup prompt
--uninstall           Remove the user installation
```
