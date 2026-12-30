//! The Help menu: a how-to for every feature.
//!
//! Every action in the window's ACTIONS table must be listed in a topic's
//! `actions` (a test checks it), so each new feature gets a how-to here.

use gtk::prelude::*;

pub struct Topic {
    /// Short name for the Help menu and the help window's list.
    pub title: &'static str,
    /// The actions (from window.rs) this topic explains. Only the tests
    /// read it: they check every action is explained somewhere.
    #[cfg_attr(not(test), allow(dead_code))]
    pub actions: &'static [&'static str],
    /// The how-to, in Pango markup (<b>bold</b>; write &amp; for "&").
    pub body: &'static str,
}

pub const TOPICS: &[Topic] = &[
    Topic {
        title: "Getting started",
        actions: &["import"],
        body: "<b>Bring in your files</b>
1. Click <b>Import…</b> (or press Ctrl+I).
2. Pick MP4 videos, MP3 sound files, or JPG, PNG or WebP pictures. You can pick several at once.
3. Each file is added to the end of its track.

You can also open files from your file manager with Ward's Video Editor, or drag them onto it.

<b>The tracks</b>
• <b>Titles</b>: words shown over the video.
• <b>Video</b>: videos and pictures.
• <b>Audio</b>: the sound that came with a video, or speech you drag there.
• <b>MP3</b>: music, narration or other sound files.

A video with its sound still attached says “(linked)”: picture and sound are cut, moved and deleted together.

<b>The red line</b>
The red line shows where you are. Cuts happen there, and playback starts there. Click the time ruler above the tracks to move it.",
    },
    Topic {
        title: "Playing and moving around",
        actions: &[
            "play",
            "home",
            "end",
            "back",
            "forward",
            "back-small",
            "forward-small",
            "zoom-in",
            "zoom-out",
            "zoom-fit",
        ],
        body: "<b>Play and pause</b>
Press Space, or click ▶. Playback keeps going after you cut, so you can listen for the next place to cut.

<b>Move the red line</b>
• Click or drag on the time ruler.
• Left / Right arrow: back or forward 1 second.
• Shift+Left / Shift+Right: a tiny step.
• With no clip selected: comma / period step back or forward exactly one frame, Shift+comma / Shift+period one second. (Press Esc first to select nothing.)
• Home: go to the start (or click ⏮). End: go to the end.

<b>Zoom</b>
• + zooms in, - zooms out, 0 fits the whole edit in the window. The three buttons at the right of the toolbar do the same.
• Ctrl+mouse wheel zooms; the mouse wheel alone scrolls sideways.

<b>Scroll bar</b>
When you are zoomed in, a scroll bar shows under the tracks. Drag it to see another part of your edit. The red line stays where it is. When everything fits in the window, the bar goes away.
If you scroll away while the video plays, the timeline stays where you put it. It follows the red line again once the line comes into view, or when you move the line yourself.",
    },
    Topic {
        title: "Full screen preview",
        actions: &["full-screen"],
        body: "See your edit as big as the screen, for example to check cuts, titles and fades before you export.

1. Put the red line where you want to start.
2. Choose <b>Menu ▸ Full screen preview</b> (or press F11). If the video was playing, it plays on.
3. Press Space to play or pause.
4. Press Esc (or F11 again) to go back to editing. The red line is where you stopped watching.

<b>Moving around in full screen</b>
• Left / Right arrow: back or forward 1 second. Shift+Left / Shift+Right: a tiny step.
• Home: the start. End: the end.
• Move the mouse to see the time and the keys. They go away after 3 seconds.

The editing keys are switched off in full screen, so you can't change anything by accident. Outlines around cover boxes and titles aren't shown either: you see the picture as it will be exported.",
    },
    Topic {
        title: "Cutting and deleting",
        actions: &["split", "delete", "ripple", "clear"],
        body: "<b>Cut a clip in two</b>
1. Move the red line to where you want the cut.
2. Press S (or click <b>Cut</b>). If clips are selected, only those are cut; with nothing selected, every clip under the red line is cut.

<b>Remove a section from the middle</b>
1. Cut at the start of the section, then at its end.
2. Click the piece in between to select it.
3. Press Shift+Delete (<b>Delete + close</b>) to remove it and close up the space.
   Or press Delete to remove it and leave empty space.

<b>Selecting</b>
• Click a clip to select it. Ctrl+click adds or removes more clips.
• Press Esc to select nothing (and clear the marks).

<b>Close one empty space</b>
Click the empty space on a track (it turns highlighted), then press Delete.

Tip: <b>Mark in / Mark out</b> is often quicker for removing a section from every track at once. See “Marking a range”.",
    },
    Topic {
        title: "Separating sound from video",
        actions: &["ungroup"],
        body: "A video brings its own sound, linked to it. To work on them separately:

1. Click the video to select it.
2. Press U (or click <b>Ungroup</b>).
3. The sound now sits on the Audio track on its own. Select either one and press Delete to remove it, or move it.

This is how you replace a video's sound with music: separate it, delete the sound, and import an MP3.",
    },
    Topic {
        title: "Marking a range",
        actions: &["mark-in", "mark-out", "delete-range"],
        body: "Marks let you work on the same stretch of time on every track at once.

<b>Remove a section from everything</b>
1. Move the red line to the start of the section and press I (<b>Mark in</b>).
2. Move it to the end and press O (<b>Mark out</b>). The range is shaded.
3. Press X (<b>Delete range</b>). The section is cut out of every track and the rest closes up.

Marks are also used by <b>Speed…</b>: with nothing selected, it changes the speed of the marked range. Press Esc to clear the marks.",
    },
    Topic {
        title: "Closing gaps",
        actions: &["close-gaps"],
        body: "Deleting clips can leave empty space.

• Press G (or click <b>Close gaps</b>) to remove every stretch of time where all tracks are empty.
• To close one space on one track only, click the empty space and press Delete.",
    },
    Topic {
        title: "Moving clips",
        actions: &[
            "nudge-left",
            "nudge-right",
            "nudge-left-big",
            "nudge-right-big",
            "to-playhead",
        ],
        body: "<b>Drag</b>
Drag a clip left or right. It snaps to the red line, the marks, the start of the timeline and the edges of other clips. All selected clips move together.

<b>Exact placement</b>
• P (<b>To red line</b>): move the selected clips so they start at the red line.
• Comma / period: nudge the selected clips one frame left or right.
• Shift+comma / Shift+period: nudge them one second.
With nothing selected, the same keys move the red line instead.

<b>Between the MP3 and Audio tracks</b>
Drag an MP3 up to the Audio track, or back down. That way speech and music can play at the same time. The Audio track must be free there: if the video’s own sound is in the way, click the video, press U to separate its sound, then click the sound and press Delete.

Clips can't be moved on top of other clips; move or delete what's in the way first. A linked video's sound always moves with it.",
    },
    Topic {
        title: "Pictures",
        actions: &[],
        body: "<b>Add a picture</b>
Use <b>Import…</b> and pick a JPG, PNG or WebP file. It goes on the Video track (shown in orange) and shows for 5 seconds.

<b>Change how long it shows</b>
Drag the picture's right edge (the cursor changes to ↔). Clips after it on the Video and Audio tracks move along, so picture and sound stay together.

<b>Best size</b>
Use the same size as your video, usually 1920×1080. A different shape gets black bars (<b>Menu ▸ Zoom and crop…</b> can remove them); a much smaller picture looks blurry.",
    },
    Topic {
        title: "Changing speed",
        actions: &["speed"],
        body: "<b>Speed up or slow down clips</b>
1. Select the clips.
2. Press R (or click <b>Speed…</b>).
3. Pick a speed (2× is twice as fast, 0.5× is half speed) and click <b>Apply</b>.

<b>Change the speed of a section</b>
1. Press Esc so nothing is selected.
2. Mark the section with I and O.
3. Press R and pick a speed. That stretch changes on every track.

Voices keep their normal pitch. Clips after the change move to fit. Sped-up clips show their speed, for example “(2×)”.",
    },
    Topic {
        title: "Groups",
        actions: &["group-clips", "ungroup-clips"],
        body: "Group clips so they are selected and moved together, for example the pieces left after cutting out a section.

<b>Make a group</b>
1. Click one clip, then Ctrl+click the others.
2. Choose <b>Menu ▸ Group selected clips</b> (or press Ctrl+G).
Grouped clips show “[Group 1]” and a coloured band along the bottom.

<b>Use it</b>
• Click any clip in the group and the whole group is selected; drag, nudge or <b>To red line</b> moves them all.
• Alt+click picks just one clip of a group.
• Cutting a grouped clip keeps both halves in the group.

<b>Break it up</b>
Select it and choose <b>Menu ▸ Break up group</b> (Ctrl+Shift+G).",
    },
    Topic {
        title: "Volume",
        actions: &["volume-ref", "match-volume", "volume"],
        body: "<b>Make clips equally loud</b>
1. Click the clip whose loudness is right. For a linked video, click its sound on the Audio track.
2. Choose <b>Menu ▸ Use as volume reference</b>. It is marked ★.
3. Select the clips to change (Ctrl+click for more).
4. Choose <b>Menu ▸ Match volume to reference</b>.
Each changed clip shows how much, for example “(+6.0 dB)”, and its waveform grows or shrinks.

The editor ignores pauses and silence when measuring, and won't raise a clip so far that its loudest part distorts (the status line tells you if that happened).

<b>Set a volume by hand</b>
Select clips and choose <b>Menu ▸ Volume…</b> (or press V). Drag the slider, tick <b>Mute</b> for no sound, or click <b>Normal</b> to reset.",
    },
    Topic {
        title: "Lower music under speech",
        actions: &["under-speech"],
        body: "The music gets quieter while someone talks, and comes back up when they stop.

1. Put your video on the timeline and your music on the MP3 track.
2. Is the speech in an MP3 file of its own? Drag it up from the MP3 track to the Audio track.
3. Choose <b>Menu ▸ Lower music under speech…</b>
4. Drag the slider if you want the music lower or less low while someone talks, and click <b>Apply</b>.

The music’s waveform shrinks where it gets quieter, and the clip says “(quieter under speech)”.

<b>Good to know</b>
• It works on everything on the MP3 track. To do just some of it, select those clips first.
• It keeps following: cut, move or speed up your video and the music follows the talking by itself.
• The music stays down during short pauses, so it doesn’t jump up between sentences.
• Talking means sound that stands out from the background. Steady noise such as wind or an engine doesn’t count, but other loud sounds in the video, such as a song or laughter, can.
• The speech must be on the Audio track and the music on the MP3 track.
• A muted clip doesn’t lower the music.

<b>Change it or turn it off</b>
Choose <b>Menu ▸ Lower music under speech…</b> again. Move the slider, or click <b>Turn off</b>.",
    },
    Topic {
        title: "Titles",
        actions: &["add-title", "edit-title", "delete-title"],
        body: "Titles are words over the video that arrive with an effect: letters that drop and bounce, letters that rotate, a typewriter, a neon sign, rolling credits and more. The background is see-through, so the video shows behind the letters.

<b>Add a title</b>
1. Put the red line where the title should start. (Or mark a part with I and O, and the title shows for just that part.)
2. Choose <b>Menu ▸ Add title…</b> (or press T).
3. Type your text. Press Enter for a second line.
4. Click the effects in the list: the small picture plays each one with your words.
5. Pick a font, size and colour if you like, and how many seconds it shows. <b>Dark edge</b> keeps the letters readable on a bright picture.
6. Drag the title on the small picture to where you want it: up, down or sideways.
7. Click <b>Add title</b>.

<b>Letters that rotate</b>
Two effects in the list turn the letters one after the other, wait so the words can be read, then turn them away again:
• <b>Rotating letters</b> spin flat, like a wheel.
• <b>Revolving letters</b> turn around like a revolving door, so you see their backs for a moment.
For a longer pause, raise <b>Seconds</b>. With many words in a short time the letters turn faster, to leave more time for reading.

<b>Put it somewhere else later</b>
• Drag the title on the video, while the red line is inside its time. Or double-click it and drag it on the small picture. It catches on the middle of the picture, where a blue line shows.
• Drag its bottom-right corner (the small white square) to make it bigger or smaller.
Rolling credits always travel up the whole picture, so only their left and right place matters.

<b>Change when it shows</b>
Titles have their own track, above the Video track.
• Drag a title along the track to move it. It catches on the red line and on the ends of clips.
• Drag its right edge to make it show longer or shorter.
• With a title selected, P moves it to the red line, and comma / period nudge it one frame.

<b>Titles that overlap</b>
Titles may show at the same time. Each then has its own row in the Titles track, with its words on it, and the track grows to fit them.
• To pick one, click its row. The line at the bottom of the window says which title is selected, and a frame shows it on the picture.
• On the picture, click a spot where titles lie on top of each other, then click again to pick the one underneath.
• Then press Delete to remove it. Ctrl+Z brings it back.

<b>Change or remove it</b>
• Double-click a title (in the track or on the picture), or click it and choose <b>Menu ▸ Change title…</b>
• Click it and press Delete (or <b>Menu ▸ Delete title</b>).

A title stays with the picture it was put on: when you move that clip, or cut something out before it, the title moves along. A new title starts out looking like the last one you made, so a set of titles matches.",
    },
    Topic {
        title: "Fades and effects",
        actions: &["fade-in", "fade-out", "transition-length"],
        body: "<b>Fade in and fade out</b>
1. Click a clip to select it (Ctrl+click for more).
2. Choose <b>Menu ▸ Fade in</b> (or press F). The clip starts black and silent and comes up.
3. Choose <b>Menu ▸ Fade out</b> (or press Shift+F). It sinks to black and silence at its end.
The two are separate: use either one, or both. A tick in the menu shows which ones the clip has; choose it again to take it away. On the clip you see a dark wedge with a yellow handle, and how long the fade takes, for example “Fade in 1.0 s”.

A video with its sound still attached fades both. Music on the MP3 track, or sound you separated, can be faded on its own.

<b>To fade the whole video</b>, fade in the first clip and fade out the last one. <b>To go from one clip to the next</b>, give the first an end transition and the second a start transition. To fade in the middle of a clip, cut it there first.

<b>Other transitions</b>
<b>Menu ▸ Start transition</b> and <b>End transition</b> list more ways to begin and end a video or picture: fade from or to white, wipe, curtains, circle, blinds and clock. The sound fades with them. <b>None</b> removes it.

<b>How long it takes</b>
A new fade or transition takes 1 second. To change it:
• Drag its yellow handle on the clip: into the clip makes it longer, towards the end of the clip makes it shorter.
• Or double-click the handle and type the seconds. (<b>Menu ▸ Fade / transition length…</b> does the same for the selected clips.)
The length on the clip changes as you drag. When a long video is zoomed out, short fades are drawn wider than they are so that you can see them, and the handle moves less than your mouse so that you can still set tenths of a second. Zoom in with + to see the fade at its true size.

<b>Picture look</b>
<b>Menu ▸ Picture look</b> changes the colours of the selected videos and pictures: black and white, sepia, old film, warm, cool and more. <b>Normal</b> puts them back.

<b>Good to know</b>
• When you cut a clip, its transitions stay at the outer ends; the cut itself stays clean.
• Titles and cover boxes don't fade with the clip under them.
• Effects are saved with the project, and Undo works on them. Your files are never changed.",
    },
    Topic {
        title: "Freeze frame",
        actions: &["freeze"],
        body: "The video stands still for a few seconds and then goes on, for example to give people time to read a title or look at something.

<b>Freeze the picture</b>
1. Put the red line on the picture you want to hold. Comma and period step one frame at a time (press Esc first, so nothing is selected).
2. Choose <b>Menu ▸ Freeze frame</b> (or press H).
The held picture shows for 3 seconds. It is the orange clip that says “(freeze frame)”.

<b>Change how long it holds</b>
Drag its right edge (the cursor changes to ↔). What comes after moves along.

<b>Hold the end of the video</b>
Press End to go to the end, then H. The last picture stays on, also when your music is longer than the video. If the video had a fade out, the held picture fades out instead.

<b>Put a title over it</b>
Leave the red line at the start of the freeze and press T. A title that already started there stays there too.

<b>Take it away</b>
Click it and press Shift+Delete (<b>Delete + close</b>). The two halves of the video join up again.

<b>Good to know</b>
• The video's own sound is silent during the freeze, and goes on after it.
• Music on the MP3 track plays on. So does an MP3 on the Audio track that is playing at that moment, so you can keep talking over the held picture. Check that what you say later still fits: the video now comes later.
• You can zoom in on the held picture (Z), give it a look, or fade it.
• Cover boxes wait with the picture and then go on.",
    },
    Topic {
        title: "Zoom and crop",
        actions: &["crop"],
        body: "Make one part of the picture fill the whole screen, for example to bring something closer or to cut off an ugly edge.

<b>Zoom in on a part</b>
1. Click the video or picture on the Video track. (With nothing selected, the one under the red line is used.)
2. Choose <b>Menu ▸ Zoom and crop…</b> (or press Z). A window opens with a picture from the clip.
3. Drag a frame around the part you want: press the mouse button at one corner, and let go at the other. The dark part will not be seen.
4. Not quite right? Drag inside the frame to move it, or drag one of its corners to change its size. Drag outside the frame to draw a new one.
5. Click <b>Apply</b>.
The clip now says “(zoomed)” on its track.

The frame always has the shape of your finished video, so nothing gets stretched.

<b>Show the whole picture again</b>
Select the clip, choose <b>Menu ▸ Zoom and crop…</b> and click <b>Show whole picture</b>.

<b>Zoom for only part of a video</b>
Cut the video where the zoom should start and where it should stop (press S), click the piece in between and zoom that one. The picture jumps closer there and back again after.

<b>Get rid of black bars</b>
A photo or video with another shape than your finished video has black bars. Drag a frame inside it, and the bars are gone.

<b>Good to know</b>
• The window shows the picture at the red line, if the red line is on the clip (playback pauses there). If something moves around, first put the red line where you want to look.
• The more you zoom, the softer the picture gets. The window warns you when that starts to show.
• Titles and cover boxes don't zoom along: they stay where they are on the screen. If you use a cover box to hide something, check after zooming that it still covers it.
• Several clips selected? They all get the same frame.
• Your files are never changed, and Undo works.",
    },
    Topic {
        title: "Cover boxes",
        actions: &[
            "add-box",
            "cover-follow",
            "box-follow",
            "box-round",
            "box-colour",
            "box-time",
            "delete-box",
            "box-hide",
            "box-show",
            "box-still",
        ],
        body: "Cover boxes hide part of the picture, for example a name, a number plate or a screen you don't want shown. You can have as many as you like.

<b>Add a box</b>
1. To show it only for part of the video, first mark that part with I and O. With nothing marked, the box shows for the whole video.
2. Choose <b>Menu ▸ Add cover box</b> (or press B). A black box appears in the middle of the picture.

<b>Move and resize it</b>
• Drag the box on the picture to move it.
• Drag its bottom-right corner (the small white square) to make it any size.
• Click a box to select it; it gets a solid outline.

<b>Cover something that moves, by itself</b>
1. Put the red line where the thing first appears.
2. Choose <b>Menu ▸ Cover and follow…</b> (or press C).
3. Drag a box around the thing, a little bigger than the thing itself. The editor goes through the video and the box follows it, also when it gets bigger or smaller.
4. Play it to check, all the way through, before you share the video.

• The box hides when the thing leaves the picture, and comes back with it.
• When the editor can't see the thing (something is in front of it, or it turned around), the box waits at the last place. The editor tells you where that happened and puts the red line there.
• If the box slips off, stop there, drag it back over the thing and choose <b>Menu ▸ Follow from here</b> (Shift+C). Everything before that stays as it was.
• The mouse pointer in a screen recording works too, also when it turns into a hand or a text cursor. Start where the pointer rests for a moment, and draw the box close around it. In a blurry recording, or where the pointer passes over a moving video, the editor can lose it: check extra carefully.
• To follow it only for a while, mark that part with I and O first, with the red line inside it.
• It works best with things that keep their look, such as text, signs and logos. A plain area with no edges or details can't be followed. In a list with names that are nearly the same, check extra carefully.
• Do your cutting, speed changes and zooming first. The box doesn't move along when you change those later.

<b>Move it by hand</b>
This is for when following by itself doesn't work.
1. Put the red line where the thing first appears and drag the box over it.
2. Move the red line on to where the thing has moved (play, or use the arrow keys or comma/period).
3. Drag the box over it again. The editor remembers where the box was at each moment and glides it smoothly in between.
4. Repeat wherever the thing changes direction or speed. Dragging again at the same moment just corrects that spot.
Play it back to check, and drag again wherever it slips.

<b>Hide and show it</b>
• <b>Menu ▸ Hide box from here</b> switches the selected box off from the red line onwards, for example when the thing leaves the screen. A dotted outline shows where it is, so you can still click it.
• <b>Menu ▸ Show box from here</b> switches it on again.
• <b>Menu ▸ Stop box moving</b> forgets the movement: the box stays where it is at the red line, always shown.

<b>Change it</b>
• <b>Menu ▸ Box colour…</b> picks its colour.
• <b>Menu ▸ Round box / normal box</b> makes it a circle or an oval. Make it a bit bigger then: the corners show.
• <b>Menu ▸ Show box during marked range</b> changes when it shows: mark the part with I and O first (with nothing marked, it shows for the whole video).
• Press Delete (or <b>Menu ▸ Delete box</b>) to remove the selected box.

A box only appears on the picture while the red line is inside its time. Boxes are saved with the project and are in the exported video. Undo works on them too.",
    },
    Topic {
        title: "Undo and redo",
        actions: &["undo", "redo"],
        body: "Every edit can be undone.

• Undo: Ctrl+Z, or the ↶ arrow at the top right.
• Redo: Ctrl+Shift+Z or Ctrl+Y, or the ↷ arrow.",
    },
    Topic {
        title: "Saving and exporting",
        actions: &["save", "save-as", "open", "export"],
        body: "<b>Save your work</b>
• <b>Save</b> (Ctrl+S) stores your edit as a .vidcut project, so you can come back to it. Ctrl+Shift+S saves a copy under a new name.
• <b>Open…</b> (Ctrl+O) opens a saved project.
A project remembers where your video and sound files are: keep them, because it doesn't copy them. If you move them, keep them in the same folder as the project.
<b>Automatic saving</b>
Once a project has been saved, every change is saved into it automatically about 2 seconds later, and again when you close the editor. (Ctrl+Z still undoes changes while the editor is open.)
A project that was never saved is kept in a safe copy instead. If the editor is closed by accident or the computer stops, it offers to restore it next time you start it.
When you close or open another project with unsaved changes, the editor asks: <b>Save</b>, <b>Close without saving</b>, or <b>Cancel</b>.
A • in the window title means there are changes not saved yet.

<b>Make the finished video</b>
1. Click <b>Export MP4…</b> (or press Ctrl+E).
2. Choose a name and folder.
3. Wait for the progress window to finish. You can cancel it.
The video uses the size of your first video clip.",
    },
    Topic {
        title: "Updating Ward's Video Editor",
        actions: &["check-updates"],
        body: "<b>Get the newest version</b>
1. Click <b>Settings</b> at the top, then <b>Check for updates…</b>
2. If a newer version is out, the editor says what's new. Click <b>Install</b>.
3. The editor downloads it, and your computer asks for your password to install it.
4. Click <b>Restart now</b>. Your project is saved first and opens again.

If you are already up to date, the editor says so. The version you have is shown at the top of the Settings menu.

<b>If it doesn't work</b>
• “No release of Ward's Video Editor was found”: there is nothing to download yet, or the download page isn't public.
• “Please finish the update in a terminal”: copy the command the editor shows into a terminal.
• Updates are downloaded with <b>curl</b>. If the editor says it is missing, run <b>sudo apt install curl</b>.",
    },
    Topic {
        title: "Asking Claude",
        actions: &["ask-claude"],
        body: "Claude is an AI assistant on the web. It can explain how to do something in Ward's Video Editor. It costs nothing extra: a free Claude account is enough.

<b>Ask how to do something</b>
1. Choose <b>Help ▸ Ask Claude…</b>
2. Type your question and click <b>Copy and open Claude</b> (or press Ctrl+Enter). The editor copies your question together with these how-tos, and opens the Claude website in your web browser.
3. Sign in if it asks.
4. Click in the message box, paste with Ctrl+V or a middle click, then press Enter.

Keep the editor open until you have pasted, and don't select other text before that: a middle click pastes what you selected last. A long text can show up as a small box in the message instead of as words; that is fine.

<b>Good to know</b>
• The editor itself sends nothing. Claude gets only what you paste: your text, the editor's version number and these how-tos. Your videos and projects are not in it.
• Claude can make mistakes. If a button or menu it names isn't there, look in these how-tos.",
    },
    Topic {
        title: "Requesting a feature",
        actions: &["request-feature"],
        body: "Is there something Ward's Video Editor can't do yet? You can ask for it.

1. Choose <b>Help ▸ Request a feature…</b>
2. Type your idea and click <b>Post a request…</b> (or press Ctrl+Enter). The editor opens its requests page on GitHub in your web browser, with your text filled in.
3. Sign in if it asks. A GitHub account is free.
4. Click the green button on that page to post it. Nothing is posted before you do that.

A request is only a message to the maker of Ward's Video Editor, who decides what gets added. It doesn't change the editor. If the feature is made, it comes with an update.

Everyone can read what you post, so leave out anything private.",
    },
    Topic {
        title: "Using Help",
        actions: &["help", "donate"],
        body: "Press F1 or click <b>Help</b> at the top to open these how-tos. Pick a topic in the list on the left.

Hover the mouse over any button to see what it does and its key.

Ward's Video Editor is free. If it is useful to you, click <b>♥ Donate</b> at the top to open its Ko-fi page in your web browser.",
    },
];

/// Opens the help window at a topic (by index into `TOPICS`).
pub fn show(parent: &gtk::Window, topic: usize) {
    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::None);
    for (i, t) in TOPICS.iter().enumerate() {
        let label = gtk::Label::builder()
            .use_markup(true)
            .label(format!(
                "<span size='large'><b>{}</b></span>\n\n{}",
                t.title, t.body
            ))
            .wrap(true)
            .xalign(0.0)
            .yalign(0.0)
            .selectable(true)
            .margin_top(18)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&label)
            .hexpand(true)
            .build();
        stack.add_titled(&scroll, Some(&i.to_string()), t.title);
    }
    stack.set_visible_child_name(&topic.min(TOPICS.len() - 1).to_string());
    let sidebar = gtk::StackSidebar::builder()
        .stack(&stack)
        .width_request(210)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.append(&sidebar);
    content.append(&gtk::Separator::new(gtk::Orientation::Vertical));
    content.append(&stack);
    let window = gtk::Window::builder()
        .title("Ward's Video Editor Help")
        .transient_for(parent)
        .default_width(820)
        .default_height(560)
        .child(&content)
        .build();
    let close = gtk::EventControllerKey::new();
    let w = window.clone();
    close.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::Escape {
            w.close();
            gtk::glib::Propagation::Stop
        } else {
            gtk::glib::Propagation::Proceed
        }
    });
    window.add_controller(close);
    window.present();
}

/// The Help drop-down: help from Claude, then one entry per topic.
pub fn menu_button() -> gtk::MenuButton {
    let menu = gtk::gio::Menu::new();
    let claude = gtk::gio::Menu::new();
    claude.append(Some("Ask Claude…"), Some("vc.ask-claude"));
    claude.append(Some("Request a feature…"), Some("vc.request-feature"));
    menu.append_section(None, &claude);
    let topics = gtk::gio::Menu::new();
    for (i, t) in TOPICS.iter().enumerate() {
        let item = gtk::gio::MenuItem::new(Some(t.title), None);
        item.set_action_and_target_value(Some("vc.help-topic"), Some(&(i as u32).to_variant()));
        topics.append_item(&item);
    }
    menu.append_section(None, &topics);
    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    gtk::MenuButton::builder()
        .label("Help")
        .always_show_arrow(true)
        .popover(&popover)
        .tooltip_text("How to use each feature (F1)")
        .focusable(false)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_has_a_how_to() {
        let covered: Vec<&str> = TOPICS
            .iter()
            .flat_map(|t| t.actions.iter().copied())
            .collect();
        for &(name, _, _) in crate::window::ACTIONS {
            assert!(
                covered.contains(&name),
                "action \"{name}\" has no how-to in help.rs: add it to a topic"
            );
        }
    }

    #[test]
    fn help_text_is_valid_markup() {
        for t in TOPICS {
            assert!(
                gtk::pango::parse_markup(t.body, '\0').is_ok(),
                "bad markup in \"{}\"",
                t.title
            );
        }
    }
}
