# Poltergeist Linux — Quick Start

## Launch

Open **Poltergeist** from your desktop application menu, or run:

```bash
poltergeist-gtk
```

## Understand input permissions

Before using real mouse or keyboard automation, make sure the installer has configured `/dev/uinput` access for your desktop user. If not, follow [Installation](INSTALLATION.md).

Use simulation mode when you want to inspect or understand an automation without sending real input.

## Record a workflow

1. Open the Workflows area and select or create a workflow.
2. Choose **Open app & preview** and approve the desktop capture prompt.
3. Wait for the desktop preview to appear.
4. Move inside the preview to position the virtual training cursor. Clicking inside the preview records a training click; it does not click the real desktop.
5. Use **Record** to capture physical mouse/keyboard activity and available accessibility events.
6. Use **Pause** when you need to pause interaction recording.
7. Choose **Stop** when finished.
8. Select the destination workflow and choose **Save recording to selected workflow**.

Avoid recording passwords or other sensitive information. Review the saved workflow before running it.

## Run a workflow

Select the workflow and start it. Configure repetition and any available duration limit, then monitor its execution status. Use Pause, Resume or Stop as needed.

The workflow engine executes saved steps sequentially. Always review actions before enabling real input.

See [Workflow automation](WORKFLOWS.md) for more detail.

## Screen capture

Use the capture or preview controls when you need to view a desktop source. On compatible Wayland desktops, the system portal opens a source-selection and permission dialog.

See [Screen capture and recording](SCREEN-RECORDING.md).

## Keep your desktop safe

- Start with harmless actions and a non-critical target.
- Avoid automating password fields or sensitive transactions.
- Do not leave unattended workflows running against destructive controls.
- Use a bounded repetition count or duration where appropriate.
- Keep the Stop control accessible.
