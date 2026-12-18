# VidCut

A simple video editor for Linux, written in Rust with GTK 4 and GStreamer.

## What works now (v0.1 step 1)

- Import MP4 video and MP3 audio (Import button, Ctrl+I, drag and drop, or `vidcut file.mp4 song.mp3`)
- Video files line up one after another on the video track; MP3 files on the audio track
- Preview window with play/pause (button or Space) and a seek bar

## Coming next

- Ungroup video and audio, delete either one
- Split at the playhead, select and delete pieces, close the gaps
- Undo/redo, waveforms
- Export to MP4, save and reopen projects
- A .deb package for Sparky Linux

## Running it on Sparky / Debian

Libraries needed at run time:

    sudo apt install libgtk-4-1 libges-1.0-0 gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav

## Building from source

Install Rust with rustup (https://rustup.rs), then the development libraries:

    sudo apt install build-essential pkg-config libgtk-4-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev libges-1.0-dev

Build and run:

    cargo build --release --locked
    ./target/release/vidcut

Run the tests (they use the small clips in `tests/media`):

    cargo test
