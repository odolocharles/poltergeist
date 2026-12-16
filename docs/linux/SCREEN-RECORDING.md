# Screen Capture and Video Recording on Linux

## Overview

Poltergeist includes a native screen-capture backend and a shared video-recording pipeline. The desktop environment controls which sources can be captured and what permissions are required.

## Wayland

On compatible Wayland desktops, screen capture is mediated by the desktop portal.

1. Start the capture or recording action in Poltergeist.
2. Wait for the desktop's screen-sharing dialog.
3. Select the display or window offered by the portal.
4. Approve the request.
5. Return to Poltergeist and confirm that frames are arriving in the preview.

The portal owns source selection. Direct window enumeration is intentionally unavailable in this Wayland path, so an empty window list does not necessarily mean capture is broken.

The portal may ask for permission again in a later session, depending on the desktop and portal implementation.

## X11

On X11, source discovery depends on the capture backend and the desktop environment. Available windows may be enumerated where the platform exposes them.

If a source is missing, try selecting the display through the supported capture flow.

## PipeWire and portals

Wayland capture commonly relies on the desktop portal and PipeWire. Ensure the distribution has a working portal implementation and PipeWire session.

Useful diagnostic commands:

```bash
echo "$XDG_SESSION_TYPE"
echo "$XDG_CURRENT_DESKTOP"
systemctl --user --no-pager status pipewire
systemctl --user --no-pager status wireplumber
```

Some distributions use different service arrangements. A missing service name should be investigated using that distribution's documentation.

## Video and interaction recording

The Linux Visual workflow training panel combines screen preview, video recording and interaction capture.

1. Choose **Open app & preview** and authorize a capture source.
2. Wait for the preview to start.
3. Choose **Record** to begin video capture and interaction recording.
4. Use **Pause** and **Resume** as needed.
5. Choose **Stop** to finish the recording.
6. The video is written as an MP4 in the application's recordings directory. The UI reports the saved path.
7. To turn captured interactions into automation steps, select a workflow and use **Save recording to selected workflow**.

The preview's virtual cursor can record training clicks without clicking the real desktop. Physical mouse/keyboard events and available accessibility events are captured separately.

Avoid entering passwords or sensitive information while recording. Capture errors, permission denials, stream termination and output errors can interrupt a recording.

## Troubleshooting

- **No portal dialog:** check that the desktop portal services are installed and running.
- **Permission denied:** retry capture and approve the desktop's sharing prompt.
- **No windows listed on Wayland:** use the portal picker; this is expected.
- **Black or frozen preview:** verify the selected source and PipeWire/portal session.
- **Recording stops unexpectedly:** inspect the error displayed by Poltergeist and check available disk space.
- **Capture fails after changing sessions:** restart the capture flow and authorize the source again.

Do not assume that every desktop environment exposes identical portal features or source-selection options.
