# ziti

[日本語版 README](README.ja.md)

A small Rust CLI that recognizes the currently playing song with
[songrec](https://github.com/marin-m/SongRec) and forwards it as an OSC message
to any destination.

```
system audio (e.g. VB-Cable)
        │
        ▼
   songrec recognize / listen  (-j JSON)
        │   track.subtitle = artist, track.title = title
        ▼
   ziti  ──(OSC string)──▶  udp://host:port  /cannelloni/search
```

By default it sends `"artist - title"` as a single OSC string argument to
`udp://127.0.0.1:9100` at the address `/cannelloni/search`. The destination,
address, and string format are all configurable via flags.

## How it works

`ziti` launches the external `songrec` binary as a child process and parses its
`-j` output (compact single-line JSON) to extract the track. Linking songrec as
a library would drag in heavy native dependencies such as `soup3` (libsoup), so
the subprocess approach is used instead: dependencies stay light, and although
songrec itself is GPL, this CLI only invokes its binary, so GPL does not
propagate here.

songrec's own log output (the `INFO …` lines it writes to stderr) is suppressed,
so you only see `ziti`'s own status output.

## Requirements

- A Rust toolchain (edition 2021 / rustc 1.70+)
- The `songrec` binary on your `PATH`

```sh
# Example: install on macOS with the FFmpeg feature, no GUI
cargo install songrec --no-default-features --features ffmpeg
```

On Windows, see [Using on Windows](#using-on-windows).

### Patching songrec

songrec 0.7.4 keeps only the left channel when it downmixes stereo input to mono. If the app
feeding the device outputs to the right channel only, songrec treats the input as silence: it
reports no error, and ziti simply never recognizes anything.

`patches/songrec-0.7.4-downmix.patch` makes songrec average the channels before downmixing. It
works the same for input with identical channels, ordinary stereo, and 1-channel microphones.

```sh
curl -sL https://static.crates.io/crates/songrec/songrec-0.7.4.crate | tar xz
cd songrec-0.7.4
patch -p1 < <path to your ziti checkout>/patches/songrec-0.7.4-downmix.patch
cargo install --locked --path . --no-default-features --features ffmpeg
```

- The patch targets songrec 0.7.4.
- Running `cargo install songrec` again overwrites it with the unpatched build.
- The [Docker](#docker-recommended) image applies this patch automatically at build time.

## Build

```sh
# Fetch dependencies and build (binary: target/debug/ziti)
cargo build

# Optimized release build (binary: target/release/ziti)
cargo build --release

# Run without building a standalone binary (args go after --)
cargo run -- --list
cargo run --release -- --watch -d "<device name>"
```

The built binary is self-contained and can be copied anywhere on your `PATH`:

```sh
cp target/release/ziti /usr/local/bin/
```

## Install

You can also install it straight onto your `PATH` with cargo:

```sh
cargo install --path .    # installs to ~/.cargo/bin/ziti
```

## Using on Windows

`ziti` itself is plain Rust and builds with any Windows Rust toolchain, but
`songrec` depends on a few GNOME-stack native libraries (glib, libsoup3,
gettext) even for a CLI-only build, and it ships no prebuilt Windows binaries.
There are two routes: run everything in a Docker container (recommended —
songrec builds natively on Linux, its mainline platform), or build natively
with MSYS2.

### Docker (recommended)

Audio enters the container through WSLg's PulseAudio bridge, and OSC leaves it
as plain UDP — no code changes, no MSYS2.

Prerequisites:

- Docker — Docker Desktop with the WSL2 backend, or Docker Engine installed
  inside a WSL2 distro.
- [VB-CABLE](https://vb-audio.com/Cable/) on the Windows host. Loopback is
  still the host's job; the container only reads what WSLg forwards.

Windows audio setup (Settings > System > Sound):

- Default **playback** device → "CABLE Input", so everything you play flows
  into the cable.
- Default **recording** device → "CABLE Output" — WSLg's RDPSource captures
  the default recording device and exposes it to Linux.

```
Windows audio (default playback)
        │
        ▼
   VB-CABLE  (CABLE Input → CABLE Output, default recording)
        │
        ▼
   WSLg PulseAudio  (/mnt/wslg/PulseServer)
        │   volume mount + PULSE_SERVER
        ▼
   container:  songrec ──▶ ziti
        │
        ▼  (UDP OSC)
   host.docker.internal (Windows host)  /  any LAN host
```

Usage (from the repo checkout, inside the WSL2 distro):

```sh
# Build the image and list the audio devices the container sees
docker compose run --rm ziti --list

# Watch and send OSC to a program on the Windows host
docker compose run --rm ziti --watch --osc-host host.docker.internal

# Or uncomment `command:` in compose.yaml and just
docker compose up
```

To reach a receiver on the Windows host, use `--osc-host
host.docker.internal`; hosts elsewhere on the LAN work directly with
`--osc-host <ip>`. All other flags, the config file, and interactive mode are
identical. If songrec does not pick the Pulse source automatically, add
`-d alsa:pulse`.

Caveats:

- The `/mnt/wslg` mount follows Microsoft's official WSLg container sample and
  is most reliable with Docker Engine running inside a WSL2 distro; Docker
  Desktop's own VM may not see your distro's `/mnt/wslg`.
- The audio path has not been verified on a real Windows machine.
- The image build is smoke-tested on linux/arm64 only.

### Native build with MSYS2

The MSYS2 UCRT64 environment is upstream SongRec's official Windows setup and
provides all the native libraries songrec needs.

1. Install [MSYS2](https://www.msys2.org/) and open the **UCRT64** shell.

2. Install the build dependencies (upstream SongRec's UCRT64 list minus the
   GUI-only packages):

   ```sh
   pacman -S mingw-w64-ucrt-x86_64-rust mingw-w64-ucrt-x86_64-gcc \
             mingw-w64-ucrt-x86_64-pkgconf mingw-w64-ucrt-x86_64-glib2 \
             mingw-w64-ucrt-x86_64-libsoup3 mingw-w64-ucrt-x86_64-gettext-runtime \
             mingw-w64-ucrt-x86_64-openssl mingw-w64-ucrt-x86_64-ffmpeg
   ```

3. Install songrec (CLI only, no GUI). If your input carries sound on one channel only, install
   the build from [Patching songrec](#patching-songrec) instead:

   ```sh
   cargo install songrec --no-default-features --features ffmpeg
   ```

4. From the ziti checkout, install ziti in the same shell:

   ```sh
   cargo install --path .
   ```

5. Set up audio loopback. Install [VB-CABLE](https://vb-audio.com/Cable/) and
   set the Windows default playback device to "CABLE Input" (Settings > System
   > Sound), then list devices and pass the "CABLE Output" entry to `-d`:

   ```sh
   ziti --list
   ziti --watch -d "<CABLE Output device from --list>"
   ```

   If your sound driver provides "Stereo Mix", that works as an alternative to
   VB-CABLE. Device names on Windows come from WASAPI, so they look different
   from the macOS `coreaudio:...` form — always pick from the `--list` output.

All flags, the config file, and interactive mode work the same as on
macOS/Linux. Note that these steps follow upstream SongRec's official MSYS2
instructions but have not yet been verified on a real Windows machine.

## Usage

```sh
# List available audio devices and exit
ziti --list

# One-shot: recognize a single song, send OSC, exit
# (exits non-zero if nothing is recognized)
ziti -d "<device name / UID>"

# Interactive menu (no arguments, in a terminal)
ziti

# Watch: send each newly recognized song; the same song is not resent within 60 s.
# Stop with Ctrl-C.
ziti --watch -d "<device name / UID>"

# Print what would be sent without sending OSC
ziti --dry-run

# Change OSC destination, address, and string format
ziti --osc-host 192.168.1.10 --osc-port 9000 \
     --osc-address /myapp/nowplaying \
     --format "{title} / {artist}"
```

Pick a device name from the `--list` output (macOS + VB-Cable example:
`coreaudio:com.vbaudio.vbcable:XXXXXXXX-...`). UIDs change per machine and on
reinstall, so checking `--list` each time is more robust than hardcoding one.

The config file `$XDG_CONFIG_HOME/ziti/config.toml` (`~/.config/ziti/config.toml`
when `XDG_CONFIG_HOME` is unset, on macOS too) is used only by the interactive
menu, which opens when `ziti` runs with no arguments on a terminal: the menu
starts from the saved settings and saves them again when you choose to run.
With any argument, or when stdin is not a terminal, the config file is neither
read nor written; every setting comes from the flags and their defaults. In
particular the offset float is sent unless `--no-osc-offset` is passed, even if
the config file turns it off.

## Options

| Flag | Default | Description |
|------|---------|-------------|
| `-l, --list` | — | List audio devices and exit |
| `-V, --version` | — | Print the version and exit |
| `-d, --device <NAME>` | system default | Audio device to use (passed to songrec `-d`) |
| `--watch` | off | Keep listening; send each newly recognized song (the same song at most once per 60 s) |
| `-i, --interval <SEC>` | 10 | Seconds between Shazam requests (songrec `-i`) |
| `--format <TMPL>` | `{artist} - {title}` | Template for the sent string (`{artist}`, `{title}`, `{offset}` are substituted) |
| `--osc-host <HOST>` | 127.0.0.1 | OSC destination host |
| `--osc-port <PORT>` | 9100 | OSC destination port |
| `--osc-address <ADDR>` | /cannelloni/search | OSC address pattern |
| `--osc-offset-address <ADDR>` | /ziti/offset | OSC address pattern for the in-track offset float |
| `--no-osc-offset` | off | Do not send the in-track offset float |
| `--dry-run` | off | Print the message instead of sending it |
| `--sync` | off | Follow the deck playback position by matching the recorded audio (see below); combinable with `--watch` |
| `--sync-device <NAME>` | system default input | Input device for `--sync` (a cpal device name) |
| `--deck-listen-port <PORT>` | 9101 | UDP port on which Cannelloni announces the deck videos |
| `--deck-listen-host <ADDR>` | 127.0.0.1 | Address to receive the deck announcements on (`0.0.0.0` to receive them from another machine) |
| `--sync-window <SEC>` | 6 | Seconds of recent audio matched on each tick (0 < value ≤ 30) |
| `--sync-interval <SEC>` | 2 | Seconds between ticks (> 0) |

## Following deck positions (`--sync`)

`--sync` records the DJ's audio continuously, aligns the most recent
`--sync-window` seconds against the audio of each Cannelloni deck's YouTube
video every `--sync-interval` seconds, and sends where in the video each deck
is playing and how fast. It can run together with `--watch` (the song search
then runs on its own thread; if either side fails, the error is printed and
`ziti` exits non-zero). `--sync` without `--watch` runs only the sync: no song
search is sent.

Requirements: `yt-dlp` and `ffmpeg` on `PATH`. Building on Linux also needs
`libasound2-dev`.

YouTube may answer yt-dlp with "Sign in to confirm you're not a bot". `ziti`
then prints `sync: could not load audio for <videoId>: …` with yt-dlp's error.
`ziti` runs yt-dlp without `--ignore-config`, so yt-dlp reads its own config
file: put `--cookies-from-browser chrome` (or your browser's name, e.g.
`firefox` or `safari`) on its own line in `~/.config/yt-dlp/config` to send the
browser's YouTube cookies.

`--sync` is not supported in the Docker image yet: the image has neither
`yt-dlp` nor `ffmpeg`, the compose setup does not publish the deck port, and
recording for `--sync` inside the container is untested. Run it natively.

By default the deck announcements are received only from the same machine
(`--deck-listen-host 127.0.0.1`). To receive them from Cannelloni on another
machine, pass `--deck-listen-host 0.0.0.0`; note that any host on the LAN can
then make `ziti` download a YouTube video's audio by sending it a video ID.

| Direction | Address | Arguments |
|-----------|---------|-----------|
| Cannelloni → ziti (UDP 9101) | `/cannelloni/deck` | `string preset`, `string videoId` |
| ziti → Cannelloni (default 127.0.0.1:9100) | `/cannelloni/sync` | `string preset`, `float pos` (seconds in the video), `float rate`, `float score` |

A position is sent only after at least two consecutive matches agree (three
to four for very slow or fast playback), and then follows the prediction; a
jump is accepted once at least as many off-prediction matches agree with each
other. Playback speeds from 0.25× to 4.0× are searched;
matching is reliable up to about 3×, and 4× only sometimes locks. Very slow
(below 0.5×) or fast (above 2×) playback needs more agreeing matches, so it
takes a few more seconds to lock on. In our tests
the position error stays around ±0.02 s near normal speed and within about
±0.1 s at 0.25×–3×. It follows remixes that keep the original song's
structure, and does not follow bootlegs that restructure it.

While running, each deck prints one line whenever its state changes, for
example `P1: fetching "<videoId>"`, `P1: reference ready`, `P1: searching`
(the first tick: a lock needs at least two matches), `P1: searching (no match)`
(still nothing on the next tick), `P1: locked ×1.25`, and `P1: lost` (a locked
deck that no match has confirmed for three ticks in a row). If the audio could
not be fetched, the deck shows `P1: reference failed (retrying)` and the fetch
is retried every 60 s while the deck stays loaded. Deck announcements with a
malformed video ID are ignored.

The audio fetched with yt-dlp is used only for matching; only the extracted
features are cached (under the directory `ziti` uses for its cache, the
platform's cache directory).

`--watch` sends a search as soon as a new song is recognized, but never resends
the same song within 60 s, so a brief false match in between (A, X, A) does
not send A again.

## Output

Recognition and sending are shown as a two-line log. Success and failure are
conveyed with symbols (♪ ✓ ✗ →) as well as color, so no information is lost
under `NO_COLOR` or when piped.

```
[12:30:34] ♪ recognized
           Mirin Sheeno - Harmony (88.6s)
   → ✓ OSC udp://127.0.0.1:9100 /cannelloni/search
   → ✓ OSC udp://127.0.0.1:9100 /ziti/offset 88.6
```

The `(88.6s)` suffix and the `/ziti/offset` line appear only when Shazam
reports the in-track position. With `--dry-run` each send line becomes
`→ (dry-run) would send …` (the offset line includes the value that would
have been sent).

## Extra OSC signals

Alongside the song string, `ziti` sends a float message on a separate address
(default `/ziti/offset`, configurable via `--osc-offset-address`):

| Address | Type | Meaning |
|---------|------|---------|
| `/ziti/offset` (default) | float | Position in seconds within the track where the recognized snippet sits; sent right after each song string when Shazam reports it. Negative offsets (window starting before the track head) are clamped to `0.0` |

`--dry-run` prints the values instead of sending them. The float send can be
disabled entirely with `--no-osc-offset`; the `(88.6s)` display and `{offset}`
in `--format` are unaffected.

## Behavior notes

- The message at `--osc-address` carries exactly **one `string` argument** (the
  formatted text); the offset travels separately as the float message at
  `--osc-offset-address` described above.
- In `--watch` mode a send failure is logged as a warning and watching
  continues; one-shot mode exits non-zero on failure.
- The 60 s resend guard compares the **formatted string**, so changing
  `--format` also changes what counts as the same song.
- `{offset}` in `--format` becomes the in-track position in seconds with one
  decimal (e.g. `88.6`), or an empty string when Shazam reports none. Because
  the resend guard keys on the rendered string, a format containing `{offset}`
  almost never repeats, so the guard does not hold back a song that returns.
- songrec's own stderr logging is silenced; only `ziti`'s output is printed.

## Development

```sh
cargo test                                   # all tests
cargo fmt --all -- --check                   # formatting check
cargo clippy --all-targets -- -D warnings    # lint
```

Git hooks are enforced with [rusty-hook](https://github.com/swellaby/rusty-hook)
(`.rusty-hook.toml`): pre-commit runs `fmt --check` + `clippy -D warnings`, and
pre-push runs `cargo test`.

### Checking `--sync` against a real device (macOS)

`tests/sync_device.rs` is an `#[ignore]` test that plays a program file into a
loopback device (e.g. VB-Cable) with ffmpeg, runs the sync loop on that device
for 30 s with one deck loaded, and prints each sent position next to the
program's own clock.

1. Find the loopback output's index:
   `ffmpeg -f lavfi -i anullsrc -t 0.1 -f audiotoolbox -list_devices true -`
2. Make a program file at the device's current sample rate (audiotoolbox does
   not resample), e.g. 30 s into the song, optionally sped up like a pitch fader:
   `ffmpeg -ss 30 -t 45 -i song.wav -af "asetrate=48000*1.06,aresample=44100" -ac 2 program.wav`
3. Run it (the terminal needs microphone permission):

```sh
ZITI_SYNC_PROGRAM=program.wav ZITI_SYNC_VIDEO_ID=<videoId> \
ZITI_SYNC_PROGRAM_START=30 ZITI_SYNC_PROGRAM_RATE=1.06 \
ZITI_SYNC_OUTPUT_INDEX=<index> ZITI_SYNC_DEVICE=VB-Cable \
cargo test --release --test sync_device -- --ignored --nocapture
```

`err` should stay within a few hundredths of a second of its mean. The mean
itself also contains ffmpeg's playback start-up latency, so it is not zero.

Design and implementation notes live under `docs/superpowers/`.

## License

Use the code in this repository per your own policy. Note that `songrec` itself
is GPL-3.0+, but this CLI only invokes songrec as an external binary and does not
incorporate its source.
