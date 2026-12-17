# 👻 Poltergeist

<p align="center">
  <img src="assets/poltergeist-ghost-animation.gif"
       alt="Poltergeist 3D ghost mascot animation"
       width="720">
</p>


**Keep your computer awake. Move the mouse. Automate clicks.**

Poltergeist is a desktop utility for keeping your computer active and automating simple mouse actions.

- Keep your screen awake.
- Move the mouse automatically.
- Automatically click a selected position.
- Configure how frequently actions happen and when they stop.

**Current release:** v0.5.5
**Supported platforms:** Linux (x86_64) and Windows 10/11 (64-bit).

[GitHub Releases](https://github.com/odolocharles/poltergeist/releases)

---

## 1. Download and install

### Linux — Fedora, Ubuntu and compatible distributions

Open Terminal and run these commands:

**Step 1: Download the installer**

```bash
cd ~/Downloads

curl -fLO https://github.com/odolocharles/poltergeist/releases/download/v0.5.5/poltergeist-linux-x86_64.run
```

**Step 2: Make it executable**

```bash
chmod +x poltergeist-linux-x86_64.run
```

**Step 3: Run the installer**

```bash
./poltergeist-linux-x86_64.run
```

Follow the installer's instructions. If it asks to configure mouse-control permissions, approve the setup if you want real mouse movement and clicking.

You may be asked for your password to configure system-level input permissions.

**Step 4: Open Poltergeist**

After installation, find **Poltergeist** in your desktop application menu and launch it.

If you have just configured input permissions and mouse control is unavailable, log out and log back in before trying again.

**Useful Linux installer commands**

Check installer version:

```bash
~/Downloads/poltergeist-linux-x86_64.run --version
```

Show installer options:

```bash
~/Downloads/poltergeist-linux-x86_64.run --help
```

Uninstall Poltergeist:

```bash
~/Downloads/poltergeist-linux-x86_64.run --uninstall
```

The uninstall option removes the installed application files and desktop entry. It does not automatically remove the system-level mouse-control permission configuration.

Only if you also want to remove that permission configuration, run:

```bash
sudo rm -f /etc/udev/rules.d/99-poltergeist-uinput.rules
sudo rm -f /etc/modules-load.d/poltergeist-uinput.conf
sudo udevadm control --reload-rules
```

### Windows — Windows 10 and Windows 11 (64-bit)

**Step 1: Download Poltergeist**

Open the [Poltergeist v0.5.5 release page](https://github.com/odolocharles/poltergeist/releases/tag/v0.5.5).

Download `Poltergeist-Setup.exe` and run it.

Follow the installation wizard:

1. Click **Next**.
2. Click **Install**.
3. Wait for installation to finish.
4. Click **Finish**.

**Step 2: Configure the PowerShell commands**

Open **PowerShell**, copy the entire script below, paste it, and press **Enter**.

This creates two commands for opening and closing Poltergeist.

```powershell
$bin = "$env:LOCALAPPDATA\Poltergeist"
$exe = "$env:LOCALAPPDATA\Programs\Poltergeist\poltergeist-app.exe"

if (-not (Test-Path $exe)) {
    Write-Host "Poltergeist was not found. Please install it first."
} else {
    New-Item -ItemType Directory -Force -Path $bin | Out-Null

    @'
Set shell = CreateObject("WScript.Shell")
exe = shell.ExpandEnvironmentStrings("%LOCALAPPDATA%\Programs\Poltergeist\poltergeist-app.exe")
shell.Run Chr(34) & exe & Chr(34), 0, False
'@ | Set-Content -Path "$bin\poltergeist.vbs" -Encoding ASCII

    @'
@echo off
wscript.exe //B //Nologo "%LOCALAPPDATA%\Poltergeist\poltergeist.vbs"
'@ | Set-Content -Path "$bin\poltergeist.cmd" -Encoding ASCII

    @'
@echo off
taskkill /F /IM poltergeist-app.exe >nul 2>&1
'@ | Set-Content -Path "$bin\poltergeist-stop.cmd" -Encoding ASCII

    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")

    if (($userPath -split ';') -notcontains $bin) {
        $newPath = if ([string]::IsNullOrWhiteSpace($userPath)) {
            $bin
        } else {
            "$userPath;$bin"
        }
        [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
    }

    $env:Path = "$bin;$env:Path"

    Write-Host "Poltergeist commands are ready!"
    Write-Host "Use poltergeist to open the application."
    Write-Host "Use poltergeist-stop to close it."
}
```

**Step 3: Use Poltergeist**

Open:

```powershell
poltergeist
```

Close:

```powershell
poltergeist-stop
```

The commands are saved permanently for your Windows user. If they are not recognized in a later session, open a new PowerShell window.

**Uninstall on Windows**

1. Open **Settings**.
2. Select **Apps → Installed apps**.
3. Find **Poltergeist**.
4. Select **Uninstall**.

---

## 2. How to use Poltergeist

1. Open Poltergeist.
2. Under **What should it do?**, choose:
   - **Keep awake** — prevent inactivity.
   - **Move cursor** — move the mouse automatically.
   - **Both** — keep awake and move the cursor.
3. To enable automatic clicking, turn on **Click automatically**.
4. Click inside the preview to choose the click position.
5. Choose the clicking interval.
6. Optionally configure how many clicks should happen before stopping.
7. Press **Start**.

Press **Stop** whenever you want to end an active task.

### Test automatic clicking

Use the built-in **Test pad** to check whether automatic clicking works.

Place the click position over the test pad and observe its counter.

**Safety:** Automatic clicking affects whatever is underneath the pointer. Test it on a harmless area before using it elsewhere.

---

## 3. Troubleshooting

### Linux: The application does not appear in the application menu

Try running the installed desktop application directly:

```bash
~/.local/bin/poltergeist-gtk
```

If the command reports a missing library or dependency, install the dependency indicated by the error and try again.

### Linux: Mouse movement or clicking does not work

The application may not have access to `/dev/uinput`.

Run the installer again and follow its input-permission setup instructions. If permissions were just configured, log out and log back in.

Check whether the device exists:

```bash
ls -l /dev/uinput
```

### Linux: The installer is missing

Download it again:

```bash
cd ~/Downloads

curl -fLO https://github.com/odolocharles/poltergeist/releases/download/v0.5.5/poltergeist-linux-x86_64.run
```

### Windows: Poltergeist installs but does not open

1. Try launching it from the Windows Start menu.
2. Restart Windows and try again.
3. If it still does not open, report the error and your Windows version through the project's GitHub Issues page.

### Windows: Mouse automation does not work in an elevated application

Windows may restrict interaction with programs running with administrator privileges. If necessary, run Poltergeist with an appropriate privilege level.

### The application says Simulation

Simulation means the requested mouse action is not being performed as real input. Check your platform's input permissions and configuration.

---

## 4. Privacy

Poltergeist is designed to run locally on your computer. Your settings are stored on your device.

Do not use automatic clicking on sensitive controls, financial transactions, or other actions where an unintended click could cause harm.

---

## 5. Get help and report problems

For bugs, installation problems, or feature requests:

[Poltergeist GitHub Issues](https://github.com/odolocharles/poltergeist/issues)

For downloads and release notes:

[Poltergeist GitHub Releases](https://github.com/odolocharles/poltergeist/releases)

---

## License

All rights reserved. © Sorabbyngo.
