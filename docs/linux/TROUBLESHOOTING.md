# Poltergeist Linux Troubleshooting

## The application does not open

Check that GTK4 and libadwaita runtime libraries are installed.

Fedora:

```bash
sudo dnf install gtk4 libadwaita
```

Debian or Ubuntu:

```bash
sudo apt install libgtk-4-1 libadwaita-1-0
```

Launch from a terminal to see diagnostic messages:

```bash
~/.local/bin/poltergeist-gtk
```

## The app runs, but the mouse does not move

Check whether the current user can access `/dev/uinput`:

```bash
ls -l /dev/uinput
test -w /dev/uinput && echo "Writable" || echo "Not writable"
```

If permission is missing, run the installer again and accept input-device setup:

```bash
./poltergeist-linux-x86_64.run
```

Then log out and back in. Do not run the GUI as root.

## The app only simulates input

Simulation can be used when real input is unavailable or deliberately disabled. Confirm that the application is configured for real input and that `/dev/uinput` is accessible.

## Screen capture does not start

On Wayland, capture requires desktop portal authorization. Start capture again and approve the source-selection dialog.

Check session details:

```bash
echo "$XDG_SESSION_TYPE"
echo "$XDG_CURRENT_DESKTOP"
```

For PipeWire-based sessions:

```bash
systemctl --user --no-pager status pipewire
systemctl --user --no-pager status wireplumber
```

Service names and portal implementations vary by distribution.

## No windows are listed

Wayland intentionally delegates source selection to the desktop portal. Use the portal dialog to choose a display or window rather than relying on a manually enumerated window list.

## Accessibility controls cannot be found

AT-SPI discovery requires a working accessibility bus. The target application must expose accessible controls and actions. Some applications, games and custom-rendered interfaces do not expose all controls.

Try a different target or use a supported coordinate/input action.

## Workflow fails

Review the failed action and its error message in the workflow status or execution history.

Check:
- The workflow is enabled and contains steps.
- Every step has valid parameters.
- The target application is open and in the expected state.
- Real input permissions are available if the workflow sends physical input.
- Accessibility targets expose the expected role, name and action.

## CLI command not found

The binaries are installed in `~/.local/bin`. Run them by full path:

```bash
~/.local/bin/poltergeist --help
~/.local/bin/poltergeist-gtk
```

Add `~/.local/bin` to your shell's `PATH` if you want to use the commands without a full path.

## Uninstall

```bash
./poltergeist-linux-x86_64.run --uninstall
```

The uninstall operation keeps user settings under `~/.config/poltergeist`.
