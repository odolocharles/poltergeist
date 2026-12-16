# Linux Release Checklist

This checklist is for maintainers preparing a public Poltergeist Linux release.

## Version and source

- [ ] Confirm the version in the workspace `Cargo.toml`.
- [ ] Confirm the intended commit is pushed to `main`.
- [ ] Review the staged diff and exclude backups, diagnostics and local files.
- [ ] Confirm the release notes match the actual implementation.
- [ ] Confirm the Linux installer targets x86_64.

## Build and tests

- [ ] Install GTK4 and libadwaita development packages.
- [ ] Run `cargo fmt --check`.
- [ ] Run `cargo test -p poltergeist-core`.
- [ ] Run `cargo build --release -p poltergeist-gtk -p poltergeist-cli`.
- [ ] Run `./packaging/linux/make-run.sh`.
- [ ] Check the generated installer with `./poltergeist-linux-x86_64.run --version`.
- [ ] Check installer help with `./poltergeist-linux-x86_64.run --help`.
- [ ] Inspect the artifact size and verify it is executable.

## Installation tests

- [ ] Test installation on a clean supported x86_64 Linux environment.
- [ ] Verify application-menu entry and icon.
- [ ] Verify GTK application launch.
- [ ] Verify CLI launch and help output.
- [ ] Verify the optional uinput setup.
- [ ] Verify that real input works as the normal logged-in user.
- [ ] Verify simulation mode.
- [ ] Verify uninstall and confirm user settings are retained.

## Desktop and automation tests

- [ ] Test a supported X11 desktop session.
- [ ] Test a supported Wayland desktop session.
- [ ] Test workflow creation and execution.
- [ ] Test repetition, pause, resume and stop.
- [ ] Verify held input is released after completion or cancellation.
- [ ] Verify execution history and error reporting.
- [ ] Test AT-SPI discovery against at least one accessible application.
- [ ] Test screen capture with portal authorization on Wayland.
- [ ] Test available capture sources on X11.
- [ ] Test video recording start, pause/resume if exposed, stop and output finalization.
- [ ] Check behavior when capture permission is denied or the source ends.

## Release artifact

- [ ] Confirm the artifact is named `poltergeist-linux-x86_64.run`.
- [ ] Verify the artifact can be downloaded and installed.
- [ ] Generate and publish a SHA-256 checksum.
- [ ] Attach release notes and Linux guides.
- [ ] Verify the GitHub release contains the expected artifact.
- [ ] Confirm the README download link points to the intended release asset.

## Publish

The repository workflow publishes a release when a `v*` tag is pushed, after all configured platform jobs succeed. Do not tag a release until every required platform artifact is ready.

Example, after confirming the version and successful checks:

```bash
git tag v0.5.2
git push origin v0.5.2
```

Replace the example tag with the actual release version. Verify the GitHub Actions run and release assets after publishing.
