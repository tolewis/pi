# Pi Roam for Linux

An unofficial Linux desktop app of Pi Roam, in Rust: a native window (GTK 3 and WebKitGTK) that shows the page of a
Pi on this machine or on another one. It is the counterpart of `apps/roam-mac` and `apps/roam-windows`. The page is
Pi Roam's own, served by the Pi. This app is the host around it and speaks the host bridge
(`apps/roam/plugins/host-bridge/spec/README.md`). It does not use Radius.

## Install

You need Rust and WebKitGTK 4.1 with its headers (Arch: `rust webkit2gtk-4.1`).

```sh
./install.sh            # build, then install under ~/.local
./install.sh <binary>   # install a binary built on another machine with the same distribution
```

It adds **Pi Roam** to the app launcher and the command `pi-roam-desktop`.

## Choose the Pi

Without a file, the app shows the default Pi on this machine. To show a Pi on another machine, write
`~/.config/pi-roam-desktop/config.json`:

```json
{
  "url": "https://pi.example/",
  "ownerLinkCommand": ["ssh", "-o", "BatchMode=yes", "my-server", "~/.local/bin/pi-roam login --link"]
}
```

- `url`: the address of the Pi. The Pi must allow that host name (`pi-roam --public-host`, or Public address).
- `ownerLinkCommand`: prints a one-time owner link. The app runs it when the page has no sign-in. The app uses only
  the path and the token of the link, so the link may name `127.0.0.1`.

## What it does

- Signs in by itself, and keeps the sign-in between starts in `~/.local/share/pi-roam-desktop` (mode 700).
- Opens where you were, with the same zoom.
- When the Pi is not reachable, it tries again every 5 seconds.
- Opens links to other sites in the default browser, and saves downloads in the Downloads folder.
- Follows the light or dark setting of the desktop.
- Shows the notifications of the page.

| Key | Action |
| --- | --- |
| Ctrl+Shift+N | New window |
| Ctrl+Shift+R | Reload |
| Ctrl+Plus, Ctrl+Minus, Ctrl+0 | Zoom |
| F11 | Full screen |
| Ctrl+Shift+I | Web inspector |

## Not there yet

- The bridge capabilities `pointer` (the window manager draws the frame, so there is nothing to drag) and `fileDrag`
  (drag files out of the page).
- Microphone and camera requests are refused.
- Updates: pull, then run `./install.sh` again.

## Test

`cargo test` runs the conformance cases of the host bridge (messages, route keys and handshake traces) against
`src/bridge.rs`. The window traces are not run: this app has a simpler recovery.
