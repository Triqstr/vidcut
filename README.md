# Ward's Video Editor

> **Alpha.** The main editing features work, but it is young, changes often
> and has had few users, so expect bugs. Keep copies of your `.vidcut` project
> files, and watch your exported MP4 all the way through before you delete
> anything you used to make it.

A simple video editor for Linux, written in Rust with GTK 4 and GStreamer.

**It used to be called VidCut.** Only the name has changed. The package, the
`vidcut` command and the `.vidcut` project files keep their old names, so your
projects still open and updates still work.

## What it does

- Import MP4 video, MP3 audio and JPG, PNG or WebP pictures (Import button, Ctrl+I, drag and drop, or `vidcut file.mp4 song.mp3`)
- Four tracks: **Titles** (animated words over the video), **Video** (videos and pictures), **Audio** (the video's sound, or speech) and **MP3**
- Pictures show for 5 seconds; drag a picture's right edge to make it show longer or shorter
- Preview with play/pause; click or drag on the ruler to move the red line
- Waveforms on the sound tracks

## Editing

| Do this | Button | Key |
|---|---|---|
| Select a clip (add more with Ctrl+click) | click it | |
| Cut the selected clips at the red line (or every clip, if none is selected) | Cut | S |
| Separate a video's sound so either can be deleted | Ungroup | U |
| Delete the selected clips (leaves empty space) | Delete | Delete |
| Delete and close the space up | Delete + close | Shift+Delete |
| Close one empty space: click it, then | Delete | Delete |
| Mark a range at the red line | Mark in / Mark out | I / O |
| Cut the marked range out of every track and close it up | Delete range | X |
| Remove empty space where all tracks are empty | Close gaps | G |
| Undo / redo | arrows at top right | Ctrl+Z / Ctrl+Shift+Z |
| Play / pause | ▶ | Space |
| Watch the edit full screen (Space, arrows, Home and End work there; Esc goes back) | Menu ▸ Full screen preview | F11 |
| Move the red line 1 s / 1 frame | | Left, Right / Shift+Left, Shift+Right |
| Start / end | | Home / End |
| Zoom out / fit / in (Ctrl+wheel also zooms) | − ▢ + | - / 0 / + |
| See another part when zoomed in | scroll bar under the tracks | mouse wheel |
| Move clips along the timeline (snaps to the red line, marks and other clips' edges) | drag them | |
| Move the selected clips so they start at the red line | To red line | P |
| Nudge the selected clips one frame / one second (with nothing selected, these keys move the red line) | | , and . / Shift+, and Shift+. |
| Change how long a picture shows | drag its right edge | |
| Speed up or slow down the selected clips (sound keeps its normal pitch) | Speed… | R |
| Change the speed of a section on every track: mark it with I and O, select nothing, then | Speed… | R |
| Group the selected clips so they are selected and moved together (a coloured band shows the group) | Menu ▸ Group selected clips | Ctrl+G |
| Break up the group the selected clips are in | Menu ▸ Break up group | Ctrl+Shift+G |
| Select one clip of a group on its own | Alt+click it | |
| Level out volume: select the clip that sounds right, then | Menu ▸ Use as volume reference | |
| …select the clips to change (Ctrl+click for more), then | Menu ▸ Match volume to reference | |
| Set the volume of the selected clips by hand, or mute them | Menu ▸ Volume… | V |
| Move an MP3 (such as speech) to the Audio track, so it can play together with music; or back down | drag it up or down | |
| Lower the music while someone talks on the Audio track; it comes back up after (keeps following when you edit) | Menu ▸ Lower music under speech… | |
| Add an animated title: type it, pick an effect, drag it into place (15 effects) | Menu ▸ Add title… | T |
| Change a title: double-click it in the Titles track or on the picture | Menu ▸ Change title… | |
| Fade the selected clips in (picture and sound); choose it again to remove it | Menu ▸ Fade in | F |
| Fade the selected clips out | Menu ▸ Fade out | Shift+F |
| Begin or end a clip another way: fade to white, wipe, curtains, circle, blinds, clock | Menu ▸ Start transition / End transition | |
| Change how long a fade or transition takes | drag its yellow handle on the clip, or double-click it to type the seconds; Menu ▸ Fade / transition length… | |
| Change a clip's colours: black and white, sepia, old film, warm, cool, vivid, faded, dark corners | Menu ▸ Picture look | |
| Freeze frame: hold the picture at the red line for 3 seconds, then go on (drag its right edge to change how long) | Menu ▸ Freeze frame | H |
| Zoom and crop: drag a frame around the part of the picture that should fill the screen | Menu ▸ Zoom and crop… | Z |
| Cover part of the picture with a coloured box (drag to move, drag the corner to resize; as many as you like) | Menu ▸ Add cover box | B |
| Make a box follow something that moves: move the red line on and drag the box again (it glides in between); hide/show it from the red line | drag; Menu ▸ Hide/Show box from here | |
| Cover something that moves: draw a box around it and the box follows it, also when it changes size or leaves and comes back; works for the mouse pointer in a screen recording too | Menu ▸ Cover and follow… | C |
| If the box slips off: drag it back over the thing, then let it follow again from the red line | Menu ▸ Follow from here | Shift+C |
| Make the selected box a circle or oval, or a normal box again | Menu ▸ Round box / normal box | |
| How-tos for every feature | Help | F1 |
| Ask Claude how to do something: the editor copies your question with its how-tos and opens the Claude website, where you paste it (a free account is enough) | Help ▸ Ask Claude… | |
| Send an idea for a new feature to the maker of Ward's Video Editor: opens the requests page on GitHub with your text filled in (needs a free GitHub account) | Help ▸ Request a feature… | |
| Check for a newer version and install it | Settings ▸ Check for updates… | |
| Clear selection and marks | | Esc |

## Saving and exporting

- **Save** (Ctrl+S) writes a small `.vidcut` project file that lists your
  video and audio files and the edit. Ctrl+Shift+S saves a copy under a new name.
- After the first save, every change is **saved automatically** about 2 seconds
  later and when you close. A project that was never saved is kept in a safe
  copy (`~/.local/share/vidcut/unsaved.vidcut`); if the editor closes unexpectedly,
  it offers to restore it at the next start.
- Closing or opening another project with unsaved changes asks: Save, Close
  without saving, or Cancel.
- **Open…** (Ctrl+O) reopens a project. If you moved the video files, put them
  next to the project file and the editor finds them there. `vidcut myedit.vidcut`
  also opens a project.
- **Export MP4…** (Ctrl+E) writes the finished video: H.264 picture and AAC
  sound, at the size and frame rate of the first video clip (or, with only
  pictures, the first picture's shape at up to 1920x1080 and 30 frames a second).
  Pictures that are a different shape get black bars rather than being stretched (Zoom and crop can remove the bars).

## Installing on Sparky / Debian

Download the `.deb` file from the [newest release](https://github.com/Triqstr/vidcut/releases/latest),
open a terminal in the folder you saved it in, and install it; apt pulls in
everything it needs:

    sudo apt install ./vidcut_0.22.3_amd64.deb

Ward's Video Editor then appears in the menu under Multimedia. Remove it with `sudo apt remove vidcut`.

To update later, click **Settings ▸ Check for updates…** in the editor. It looks
for the newest release on GitHub, downloads its `.deb`, asks for your password
to install it, and then restarts.

Without the package, these libraries are needed at run time:

    sudo apt install libgtk-4-1 libges-1.0-0 gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly gstreamer1.0-libav curl

## Building from source

Install Rust with rustup (https://rustup.rs), then the development libraries:

    sudo apt install build-essential pkg-config libgtk-4-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev libges-1.0-dev

Build and run:

    cargo build --release --locked
    ./target/release/vidcut

Run the tests (they use the small clips in `tests/media`):

    cargo test

To add a transition or a picture look, add one line to the `TRANSITIONS` or
`LOOKS` table in `src/effects.rs`. It then appears in the menu, the preview and
the export, and the tests check it.

Build the .deb package (needs `sudo apt install dpkg-dev`):

    ./packaging/build-deb.sh

The package lands in `target/`.

## Project status

Ward's Video Editor is in **alpha**. That means:

- The features listed above work, but only a few people (mostly the author)
  have used it, so there are probably bugs no one has found yet.
- New features are added often, and things may still change.
- Version numbers start with **0** (for example 0.22.3) until it reaches
  1.0. Before 1.0, an update may change how things work.

Goals before 1.0:

1. Other people have installed and used it on their own computers without
   serious problems.
2. The `.vidcut` project format is settled, and every update can open project
   files saved by older versions.
3. Cover boxes stay in step with the video when you delete a range or close up
   space (today they keep their place in time and may need moving by hand).
4. A long stretch of real use with no freezes or crashes.

**Backing up your work.** The editor never changes your video, sound or picture
files; it only reads them. Your edit lives in the `.vidcut` project file, which
is saved automatically, so copy it somewhere safe (or use Ctrl+Shift+S to save
a copy under a new name) before a big change. A project that was never saved is
kept in `~/.local/share/vidcut/unsaved.vidcut`. Keep the original media files
too, because the project file only points to them.

**Reporting bugs.** Please open an issue on GitHub Issues for
[Triqstr/vidcut](https://github.com/Triqstr/vidcut/issues). Say what you did,
what you expected and what happened, and give the version
(`apt policy vidcut` shows it).

## Support Ward's Video Editor

Ward's Video Editor is free. If it is useful to you, you can support it on [Ko-fi](https://ko-fi.com/futureflow). There is also a **♥ Donate** button at the top of the window.

## How this was made

I am not a programmer by background. The code was written with the help of an
AI assistant (Claude, by Anthropic). I direct the design and test each version.
Bug reports and code reviews are welcome.

## License

Ward's Video Editor is free software under the [MIT License](LICENSE): anyone may use,
change and share it, as long as the copyright and license text stay with it.
It comes with no warranty.
