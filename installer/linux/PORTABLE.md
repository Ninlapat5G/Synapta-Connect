# Synapta Connect Portable for Linux

Extract the archive for your operating system's architecture. Open a UTF-8
terminal and run `./synapta-connect-portable`. Scan the QR in SynaptaCode
or enter the eight-digit pairing code. Use Ctrl+C to close the session.
Portable uses your account and its own temporary identity. Its paired
devices expire when the process exits.

If your device has multiple network interfaces, choose one with
`./synapta-connect-portable --address 192.0.2.24`, substituting an IPv4
address active on your machine. `--version` prints the artifact version.

Screen capture works on X11 and on Wayland compositors that offer
wlr-screencopy, such as labwc on Raspberry Pi OS, sway and Wayfire. On
Wayland it captures whole monitors only, with no per-window capture. If you
start Portable over SSH, it finds your desktop session when you are logged
in on the screen. Mouse and keyboard input on Wayland is not supported yet.

The archive needs the Linux runtime libraries used by the build platform.
Check them with `ldd ./synapta-connect-portable`. Automatic discovery
uses UDP 52403. Setup uses a dynamic TCP port for the Portable session.
