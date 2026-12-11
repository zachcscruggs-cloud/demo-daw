# Demo DAW

A simple recorder for song ideas: program a beat on the drum machine, record guitar, bass and
vocals over it, play synths from your keyboard, add effects, and export a mix.

This is the desktop version. Its audio engine is native (Rust) and talks to your interface
through **ASIO** on Windows, so you can hear yourself through the amp and effects with only a
few milliseconds of delay.

## Install

Open the latest release under **Releases**, download `Demo DAW_…_x64-setup.exe`, and run it.
Windows may warn about an unknown publisher the first time, because the app isn't code-signed:
choose **More info → Run anyway**.

Install your interface's ASIO driver first (for a UA Volt, that's the UA Volt driver from
Universal Audio). Then open the **Recording** tab, pick **ASIO** and your interface, and set the
buffer size in the interface's control panel (64 or 128 samples is a good start).

Ideas and recordings are saved in `Documents\Demo DAW`. To bring in ideas from the browser
version, use Export → Project file there, then Ideas → Open project file here.

## Layout

| Folder | What's in it |
| --- | --- |
| `ui/` | The screen (one HTML file). It also runs on its own in a browser using Web Audio. |
| `engine/` | Audio engine: drum synthesis, synth voices, effects, clip playback, recording, offline mixdown. No platform code, so it builds and tests anywhere. |
| `src-tauri/` | The desktop app: sound card I/O (cpal with ASIO/WASAPI), saving ideas, file dialogs. |

## Build

Every push to `main` builds the Windows installer on GitHub Actions and publishes it as a release.

Locally (needs Rust and Node; on Windows also LLVM for the ASIO bindings):

```
npm ci
cargo test -p daw-engine
npx tauri dev      # run the app
npx tauri build    # make an installer
```

`cargo run --release -p daw-engine --example render -- project.json out.wav` renders a saved
idea to a WAV file without opening the app.
