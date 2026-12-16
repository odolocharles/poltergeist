# Workflow Automation on Linux

## What a workflow does

A workflow is a saved sequence of actions. Poltergeist's workflow engine validates the configured steps, executes them in order and records execution results.

The available actions depend on the action types exposed by the installed application and the capabilities of the Linux backend.

## Creating a workflow with visual training

The Linux Workflows page includes a Visual workflow training panel.

1. Select or create the workflow that will receive the recorded actions.
2. Choose **Open app & preview**.
3. Approve the desktop screen-sharing prompt and wait for the preview.
4. Move the pointer inside the preview to position the virtual training cursor.
5. Click inside the preview to record virtual training clicks. These clicks do not click the real desktop.
6. Choose **Record** to capture physical mouse/keyboard activity and available accessibility events.
7. Use **Pause** and **Stop** to control the recording.
8. Choose **Save recording to selected workflow** to store the recorded interactions in the selected workflow.

The preview's virtual cursor is separate from the real desktop pointer. Do not enter passwords or sensitive information while recording.

Prefer short recordings while learning the application. Review the saved actions and their coordinates before running the workflow.

## Running

Select the saved workflow and configure its available execution limits:

- **Repetitions:** how many complete times to execute the sequence.
- **Duration limit:** an optional time limit, where exposed by the interface.

Start the workflow and watch its status, current action and execution history. The duration limit is checked between complete repetitions.

## Pause, resume and stop

- **Pause** suspends execution between actions until resumed.
- **Resume** continues a paused workflow.
- **Stop** requests cancellation of the running workflow.

The engine attempts to release held mouse buttons and keys when a workflow ends. Still, do not use automation in a situation where an unexpected input could cause damage.

## Execution history

The application records execution status and step results. Use the history view to identify successful actions and failures.

A failed action may be caused by invalid parameters, unavailable input permissions, an inaccessible target or an application that does not expose the expected control.

## Accessibility actions

On Linux, Poltergeist can discover accessible applications and inspect controls through AT-SPI.

Accessibility actions depend on the target application exposing the required accessibility information and advertised actions. Not every application or custom-drawn control exposes usable controls.

When an accessibility action cannot uniquely identify a target control, Poltergeist should not guess which control to activate.

## Coordinate-based input

Coordinate-based mouse actions depend on the active desktop layout, display scaling, window position and selected capture source. Recheck coordinates after changing resolution, scaling or monitor arrangement.

## Safety

Test with simulation or a harmless target first. Avoid workflows that can delete files, submit payments, publish content or change security settings unless you have deliberately reviewed every step.
