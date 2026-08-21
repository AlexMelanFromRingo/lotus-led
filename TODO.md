# TODO

Work that is planned but not started. Items here are described well enough to
pick up cold.

---

## Material Design 3 front ends, desktop and Android

**Requested by the owner. Not started.**

One design language across both, replacing the current bespoke web UI.

### What exists to build on

The hard part is already done and is UI-agnostic:

- `lotus_led.dll` / `liblotus_led.so` — the C ABI in [`src/ffi.rs`](src/ffi.rs).
  Connect, colour, brightness, speed, firmware animations, start/stop any mode
  by name, and `lotus_modes_json()` which describes every mode the build can
  run, with its adjustable parameters. A front end can build itself from that
  rather than hardcoding a list.
- `config.json` — every mode's settings, shared with the Python implementation.
- The mode set itself, including audio-reactive and ambilight, which need a host
  and therefore only exist on desktop.

### Desktop

The current `led_app` serves a hand-written page from an axum server and adds a
tray icon. Two ways to go MD3:

1. **Keep the server, replace the page.** Least disruption: the API and the
   WebSocket stay, `src/gui/index.html` is replaced by an MD3 front end (Material
   Web Components, or a small build step). Keeps the "open it from any device on
   the LAN" property.
2. **Native shell.** Tauri or egui with an MD3-styled theme, talking to the
   library directly instead of over HTTP. Loses LAN access, gains a real window
   and a smaller footprint.

Option 1 is probably right — LAN access from a phone is genuinely useful for a
light in the same room, and it keeps one UI codebase for both targets if the
Android app is a thin wrapper.

### Android

Jetpack Compose with Material 3, over the FFI through JNI. The Android targets
are already installed in this machine's rustup:

```bash
cargo build --release --target aarch64-linux-android --features full
```

Points to settle before starting:

- **JNI shim.** The C ABI is callable from Kotlin via JNA, but a small
  `#[cfg(target_os = "android")]` JNI module in this crate would be cleaner and
  avoids a JNA dependency.
- **Which modes make sense on a phone.** Firmware animations, colour, scenes and
  timers all do. Ambilight does not. Audio-reactive would capture the phone's
  own output, which is a different feature from the desktop one and worth
  designing separately — note that the vendor app's version of this is the
  reason the owner wants a replacement: it routes audio to the earpiece.
- **Background behaviour.** Firmware animations keep running after disconnect,
  which is the right default for a phone: set it and put the phone away. A
  foreground service is only needed for host-driven modes.
- **Permissions.** `BLUETOOTH_SCAN` / `BLUETOOTH_CONNECT` on API 31+, and the
  location permission below that.

### Design notes

The current web UI has one idea worth carrying over: it takes its accent colour
from whatever the strip is currently showing, so the interface is tinted by the
light it controls. That maps cleanly onto MD3 dynamic colour — the strip's
colour as the seed for the scheme, rather than the wallpaper.

The other thing worth keeping: firmware animations show their real opcode
(`0x95`), which is what you would pass to `led raw`. It is true information, not
decoration.

---

## Smaller things

- **`led_app` has no HTTPS and binds to localhost only.** Fine for one machine;
  LAN access from a phone needs a bind-address setting and a think about who
  else is on the network.
- **The schedule runs only while the process does.** The controller has its own
  clock and timer commands (`Packet::system_time`, `Packet::timer`), which would
  survive the PC being off. Nothing uses them yet.
- **`screenshots` 0.8 warns it will be rejected by a future Rust release.**
  Replace with `xcap`, its successor, before that lands.
- **Group support is connect-time only.** `device.group` in `config.json` is
  read once; there is no way to add or drop a strip while running.
