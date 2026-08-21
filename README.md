# lotus-led

Control **BLEDOM / ELK-BLEDOM / "Lotus Lantern"** LED strips from a PC over
Bluetooth LE. A Rust library, a CLI, a local web UI, and a C ABI for embedding
in a desktop or Android app.

There is a [Python twin](https://github.com/AlexMelanFromRingo/lotus-led-python)
with the same commands, the same mode names and the same `config.json`.

## What it does

| | |
|---|---|
| **Colour** | Any RGB value, hex or triplet. Brightness and animation speed. |
| **Firmware animations** | All 29 the controller has, by name. They keep running after the PC disconnects. |
| **Software animations** | pulse · rainbow · wave · fire · meteor · comet · sunrise · sunset · sleep timer · colour temperature · alarm |
| **Audio reactive** | Spectrum-to-colour and beat detection, from real system audio — see below. |
| **Ambilight** | Screen colour on the wall, with region and smoothing control. |
| **Automatic** | Switch modes when a game or a video player starts, colour by foreground app, time-of-day schedule, system load heatmap. |
| **Scenes** | Named presets in `config.json`. |
| **Multiple strips** | Driven in lockstep. |

The strip is **not addressable** — three PWM channels for the whole run. Every
"animation" here is a colour sequence over time, not over space. Effects that
travel along the strip are not possible on this hardware, whatever the listing
claimed.

## Install

Prebuilt Windows binaries are the point of this project; from Linux or WSL2:

```bash
rustup target add x86_64-pc-windows-gnu
sudo apt install gcc-mingw-w64-x86-64

cargo build --release --target x86_64-pc-windows-gnu --features app
```

That produces, in `target/x86_64-pc-windows-gnu/release/`:

| | |
|---|---|
| `led.exe` | the CLI |
| `led_app.exe` | the web UI, with a tray icon |
| `lotus_led.dll` | the C ABI, for embedding |

Natively:

```bash
cargo build --release --features app     # Linux/macOS; needs GTK for the tray
cargo build --release --features full    # no GUI, no tray
```

## Using it

```bash
led scan                     # find strips
led on
led color ff8800             # or: led color 255 136 0
led brightness 70

led mode rainbow --period 6
led mode music               # beat sync from system audio
led mode ambient             # match the screen
led mode strobe_7_color      # firmware animation; keeps going after we exit

led scene party
led modes                    # everything available
led probe                    # walk all 29 firmware animations, watch the strip
```

First run writes a `config.json` next to the binary. Put your MAC in it and you
can drop `--mac`:

```jsonc
{
  "device": { "mac": "BE:60:65:00:8E:F4" }
}
```

Every mode's settings live in that file too — periods, colours, frame rates,
audio bands, appwatch rules, the schedule. `led config` prints the active one.

### The web UI

`led_app.exe` serves a control panel on `http://localhost:7483` and puts an icon
in the tray. Built with `--features app` it can run every mode; built with only
`gui` the audio, ambilight and system modes are compiled out, and the page
greys them out rather than offering buttons that fail.

## System audio, properly

Audio-reactive modes capture the **output** you are actually listening to.

On Windows that needs WASAPI loopback, which `cpal` cannot do — ask it for
loopback and it quietly opens a microphone unless you have enabled the legacy
"Stereo Mix" device, off by default on Windows 11. Built with `loopback`
(included in `full` and `app`), this goes to WASAPI directly:

```
[audio] listening on WASAPI loopback: Headset Earphone
```

If it says `microphone (fallback)` instead, it is hearing the room, not the PC.

Nothing is *routed* anywhere, only observed — this cannot hijack an output
device the way the vendor phone app does.

## Feature flags

| Flag | Adds |
|---|---|
| `ble` *(default)* | Bluetooth, via btleplug |
| `audio` | Spectrum and beat modes — cpal + a real FFT |
| `loopback` | True system-audio capture on Windows |
| `ambient` | Screen capture for ambilight |
| `system` | CPU/RAM heatmap, game/video/app detection |
| `gui` | The `led_app` web server |
| `tray` | Tray icon for `led_app` |
| `ffi` | The C ABI |
| `full` | Everything except the GUI |
| `app` | Everything |

## As a library

```rust
use lotus_led::{BLEDOMDevice, HWMode};
use std::time::Duration;

let strip = BLEDOMDevice::connect("", Duration::from_secs(6)).await?;
strip.power_on().await?;
strip.set_color(255, 128, 0).await?;
strip.set_hw_mode(HWMode::CrossFade7Color, 60).await?;
```

Modes are separate from the device, so you can run one and stop it whenever:

```rust
use lotus_led::modes::{run_mode, ModeConfig};
use std::sync::{Arc, atomic::AtomicBool};

let running = Arc::new(AtomicBool::new(true));
run_mode(ModeConfig::rainbow_default(), Arc::new(strip), running).await?;
```

## From other languages

`lotus_led.dll` / `liblotus_led.so` exposes a plain C ABI — usable from JNA,
Kotlin/Native, P/Invoke, ctypes, or a hand-written JNI shim. For Android, build
for `aarch64-linux-android` and load the `.so`.

```c
LotusHandle *h = lotus_connect(NULL, 6.0f);   // NULL = nearest strip
lotus_power(h, 1);
lotus_color(h, 255, 128, 0);
lotus_start_mode(h, "music");
lotus_stop_mode(h);
lotus_free(h);
```

Every call returns `0` on success; `lotus_last_error()` explains a failure.
`lotus_modes_json()` lists what this build can run, so a UI can be generated
rather than hardcoded. Full surface in [`src/ffi.rs`](src/ffi.rs).

## Protocol

Nine-byte frames over service `FFF0`, write characteristic `FFF3`. Documented
in full at
[BLEDOM-Protocol-Reversing](https://github.com/AlexMelanFromRingo/BLEDOM-Protocol-Reversing),
recovered from the vendor Android app and verified on hardware.

Two things worth knowing before writing any client:

- **The strip reports nothing.** `FFF4` advertises notifications and never
  sends one. This library tracks what it has sent instead, and says so rather
  than inventing a reading.
- **Bad frames are ignored in silence.** Every version of this project before
  3.0 sent a malformed set-mode frame, so firmware animations appeared not to
  exist. `cargo test` now pins every frame byte-for-byte against the vendor app.

## Tests

```bash
cargo test --features full
```

No hardware needed — protocol, config, mode resolution, spectral analysis and
screen sampling are all covered. For the parts only a strip can answer, use
`led probe`.

## Licence

MIT
