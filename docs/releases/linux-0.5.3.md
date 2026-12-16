# Poltergeist 0.5.3 — Linux Release

**Platform:** Linux x86_64
**Application:** GTK4 and libadwaita desktop application
**Project version:** 0.5.3
**Status:** Draft — pending final release validation and publication

## Overview

Poltergeist is a local desktop automation application. The Linux desktop build combines a native GTK interface with the shared workflow engine and Linux input, accessibility and capture backends.

## Included capabilities

- Keep-awake and desktop automation functionality from the shared engine.
- Mouse and keyboard automation through the Linux input backend.
- Workflow creation, execution, repetition, pause and stop controls.
- Workflow execution status and persistent execution history.
- Linux accessibility discovery and control actions through AT-SPI, where applications expose compatible controls.
- Screen capture through the native capture backend and desktop portal selection where supported.
- Shared video recording pipeline and recording session controls.
- A command-line executable alongside the GTK desktop application.
- Local configuration and workflow storage.

Feature availability depends on the desktop session, permissions, installed libraries and the target application's support.

## Installation

The packaging script produces `poltergeist-linux-x86_64.run`. The installer installs the application for the current user under `~/.local`, creates an application-menu entry and does not require root for the application files.

Real mouse and click control requires access to `/dev/uinput`. The installer can configure this using a one-time administrator authorization. See [Linux installation](../linux/INSTALLATION.md).

## System requirements

- 64-bit Intel/AMD Linux (`x86_64`).
- A graphical desktop session.
- GTK4 and libadwaita runtime libraries for the desktop interface.
- A working Rust build environment and GTK development packages when building from source.
- A compatible input-device setup for real mouse and keyboard automation.
- Desktop portal and PipeWire support for portal-based Wayland screen capture.

## Important notes

- The downloadable `.run` package is x86_64 only.
- Wayland screen capture is controlled by the desktop portal and requires the user to approve source selection.
- Window enumeration may not be available under Wayland; use the portal's source picker.
- AT-SPI actions depend on the target application's accessibility implementation.
- Without `/dev/uinput` permission, real input may be unavailable and the application may operate in simulation.
- Screen capture and recording can be affected by desktop compositor, portal and encoder support.

## Documentation

- [Installation](../linux/INSTALLATION.md)
- [Quick start](../linux/QUICKSTART.md)
- [Workflow automation](../linux/WORKFLOWS.md)
- [Screen capture and recording](../linux/SCREEN-RECORDING.md)
- [Troubleshooting](../linux/TROUBLESHOOTING.md)
- [Release checklist](LINUX-RELEASE-CHECKLIST.md)
