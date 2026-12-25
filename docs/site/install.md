---
title: Install
search: Install the ground control station on macOS, Windows, Linux and Raspberry Pi
order: 2
group: Get started
summary: Install the UXDuck ground control station on macOS, Windows, Linux or Raspberry Pi and check that it is running.
---

Install UXDuck to connect real vehicles over USB, radio or your network. The installed app also keeps running without a browser tab.

Download for your computer from [uxduck.com/download](https://uxduck.com/download). Then:

## macOS

Open the `.dmg` and drag **UXDuck** onto **Applications**. Wait for copying to finish, then open the installed app. If you are reinstalling, quit UXDuck from its menu bar before replacing it. Closing its window leaves it running.

Without administrator access, copy the same app to the **Applications** folder inside your home folder (`~/Applications`). Create that folder if needed. Finder can open it with **Go › Go to Folder** and `~/Applications`. No administrator password is needed for that folder.

Existing 0.3.0 settings and data are not changed. If the old copy is in `/Applications` and you cannot replace it, copy UXDuck into your home Applications folder instead and open it from `~/Applications`.

The command-line tool is inside the app: use `~/Applications/UXDuck.app/Contents/MacOS/uxduck` in place of `uxduck` in the commands below.

## Windows

Download the Windows x64 `.msi` and run it. Setup offers two installation scopes:

- **Everyone on this computer** (the default) installs in Program Files. Installing and updating requires administrator approval.
- **Just me** installs in your account's `%LocalAppData%\Programs\UXDuck` folder. Installing and updating does not require administrator approval, unless your organisation's policy restricts it.

Choose whether to create a desktop shortcut. At Finish, leave **Open UXDuck** checked to start the app, or open **UXDuck** from the Start menu later. Updates keep the installation scope and shortcut choice. Removing the app keeps your settings and recordings.

## Linux and Raspberry Pi

```
sudo apt update
sudo apt install ./uxduck-*.deb
```

The `.deb` installs the desktop app as well as the daemon and command line. Open **UXDuck** from your applications menu, or run `uxduck open`. To run UXDuck without a window, use `systemctl --user start uxduck`.

The ARM64 `.deb` is for any 64-bit ARM Linux, such as a Raspberry Pi or an Ubuntu virtual machine on an Apple silicon Mac.

The desktop window needs no graphics card, so it works in a virtual machine too. To start it with other Chromium switches, such as `--ozone-platform=wayland`, put them in `~/.config/uxduck-flags.conf`, then open UXDuck again.

## Open the app

Open **UXDuck** from Applications, Spotlight or the Start menu. It starts UXDuck
in the background and follows your window preference. You can also use:

```
uxduck open
```

In **Settings › Connections › When I open UXDuck**, choose **Open a window**,
**Open in browser** or **Run in menu bar only**. The menu bar has the same
preference and separate **Open window** and **Open in browser** actions. Changing
the preference opens nothing.

Check UXDuck is running with:

```
uxduck status
```

## The menu bar

While UXDuck runs, its icon is in the menu bar on a Mac, the notification area on Windows and the tray on Linux. From its menu you can check UXDuck is running, open UXDuck or these docs, send feedback with a screenshot, or quit. On GNOME the icon needs the AppIndicator extension. **Show UXDuck in the menu bar** in **Settings › UXDuck on this computer** turns it off.

**Start UXDuck at login** in **Settings › UXDuck on this computer**, or `uxduck service install`, starts UXDuck when you log in, without a window. `uxduck service uninstall` turns it off.

## Updates

UXDuck checks for new app versions even with its window closed and asks before installing. Open **About › App updates** to check, install, or see what is ready to install. Installing closes and reopens UXDuck. Your computer doesn't restart. On macOS, downloading starts after approval and safe shutdown. Updates to your own `~/Applications/UXDuck.app` need no administrator password. Replacing a protected system installation may require administrator permission. Windows and Linux download updates in the background and may ask for authorization to install.

If vehicles, recordings, simulations or other work are active, About lists them. Finish that work to install, or choose **Install anyway**, which asks before interrupting it. A disconnected real vehicle last seen armed counts as active until it reconnects and confirms it is disarmed. Updates never restart your computer.

macOS uses Sparkle to replace the complete signed app, Windows uses Windows Installer, and Debian/Ubuntu Linux uses its `.deb` package and polkit. A headless Linux computer can download updates but needs a manual package installation when no desktop authorization agent is available. Interface updates continue separately: **Reload** applies them to an open page.
