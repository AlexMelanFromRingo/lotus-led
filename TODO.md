# TODO

Work that is planned but not started. Items here are described well enough to
pick up cold.

---

## Material Design 3 front end — Android: **done**

Built as [Cove](../cove-android), a separate app in Kotlin, Compose and
Material 3. It does not use this crate: `btleplug` on Android needs the
poorly-documented `droidplug` Java companion, while Android's own `BluetoothGatt`
gives proper lifecycle, connection priority and background behaviour. The
protocol is nine-byte frames, so it is reimplemented there and pinned against
the same expectations as `src/protocol.rs`.

Worth stealing from it if the desktop front end gets rebuilt:

- **An effect is a pure function of time.** `colorAt(seconds, settings, audio)`
  holds no state, so a tile in the grid animates its own preview by calling
  exactly what the runner calls. A preview cannot drift from what the strip will
  do, and the whole catalogue is testable with no hardware.
- **Each effect carries its own defaults and its own cycle length.** One global
  default cannot suit both a candle and an aurora, and a preview that does not
  know an effect's period shows a three-minute drift as a solid colour.
- **The interface takes its accent from the strip's current colour**, hue only,
  with saturation and lightness pinned so contrast never depends on what the
  light is doing.
- Nine effects there do not exist here: candle, drift, aurora, meter, daylight
  and the rest. Porting them is mostly copying the maths.

## Material Design 3 front end — desktop: still to do

The current `led_app` serves a hand-written page from an axum server and adds a
tray icon. Two ways to go MD3:

1. **Keep the server, replace the page.** Least disruption: the API and the
   WebSocket stay, `src/gui/index.html` is replaced by an MD3 front end. Keeps
   the "open it from any device on the LAN" property.
2. **Native shell.** Tauri or egui with an MD3-styled theme, talking to the
   library directly. Loses LAN access, gains a real window and a smaller
   footprint.

Option 1 is probably right — reaching the light from a phone on the same network
is genuinely useful, and it keeps one page to maintain.

## The C ABI still has no consumer

`src/ffi.rs` and the `cdylib` were built for the Android app that ended up not
needing them. They are still the right surface for a native desktop shell, or
for anyone embedding this in another language, and the tests cover them — but
nothing exercises them in anger yet, so treat the first real use as a shakedown.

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
