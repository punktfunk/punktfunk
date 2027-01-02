# Punktfunk

The words the code, the docs and the console use for who owns what.

## Scopes

**Box scope**: what belongs to the machine and exists once: identity, pairing and device grants,
GameStream, the browser plane, power, updates, seats on or off, the physical desk's displays. The
operator alone changes it.

**Host scope**: one host process's own report or switch: its status, logs, diagnostics, encoder
facts and live sessions. Every host has its own; the operator reaches a seat's through the box.

**Profile scope**: what a person would call theirs, on the host their profile plays on. Its
**data half** (library view, preferences, recents, saves) runs nothing. Its **execution half**
(hooks, plugins, emulator management, launch holds) runs code as the profile's own account.

## Who acts

**Operator**: whoever holds the console password, and through it the box's admin key. Changes
box scope and manages every profile.

**Person**: the human a profile stands for. The console password never runs code as them. On a
device, a locked profile's person is a device its list lets in now: it changes that profile's own
library view and game-exit choice, and nothing else. An open profile has no person. On a seat
on a person's own Linux account, the person is also whoever runs as that account in the seat's
desktop: its seat host trusts what its own token signed there, and only that writes the seat's
hooks and own titles.

**Device**: a paired client, proven by its certificate or a device token. It reaches the short
list of routes in `punktfunk_core::mgmt_routes` and nothing else.

## Identity

**Name**: the fingerprint of a host's or a device's first certificate, ECDSA P-256, or of the
key a browser first paired with. A device that pairs with a host that refuses P-256 is named by
its ML-DSA-87 certificate. Every record about that host or device is keyed by it, for good.

**Pin**: the fingerprint of the certificate or key a peer must show. It is the name until the
pin moves: a host's or a device's to its ML-DSA-87 certificate, a browser's to its P-384 or
ML-DSA-87 key.

**Rollover**: a pin moving. An app's pin moves on a host that still admits P-256; a host that
refuses P-256 closes that certificate before it reads anything. The device's P-256 dial to the
box offers its ML-DSA-87 certificate,
signed by that key over the device's P-256 fingerprint; the host holds it as the record's
**next pin**, pending, and answers with its own. A pairing holds nothing: the host answers
with its pin, and the device offers on an access-only dial. The device then dials on both
ML-DSA-87 certificates, within the same connect or pairing, and that handshake makes the
pins **confirmed**. From then the device's P-256 certificate is
**retired**: it admits nothing. A retired certificate that offers the record's pin is told
to dial on it; one that offers another is told to pair again. On either host a browser offers
its next key over a token exchange its current key signs. A pairing that shows a record's pin pairs that record again.

## Seats

One box, several players at once, each on a desktop of their own. The map of who runs as whom
is `crates/host/pf-seats/README.md`.

**Box**: the machine.

**Seat**: one player's own desktop on the box: an OS account, a session and a host process of
its own. Not logind's seat; where the code means logind's, it says "logind seat".

**Seat host**: the `punktfunk-host serve` that runs for one seat.

**Supervisor**: the privileged process that creates, starts and stops seats. On Linux the root
daemon `punktfunk-seats`; on Windows a part of the `PunktfunkHost` service.

**Row**, **ledger**: the supervisor's saved record of one seat, and its file of all of them.
Code says "row" for the record and "seat" for the running thing.

**Made seat**: a seat on an account the supervisor created. The supervisor may delete that
account.

**Owner**, **the owner's row**: the account the box's install belongs to, and (Linux) the seat
on that account. The supervisor never changes the account itself.

**A person's row**, **own account**: a seat on someone else's existing login. It opens only
with that person's password or a key their device enrolled.

**The door** (Linux): the box's own host as a system service under the `punktfunk` user. It
faces the network, pairs devices and sends each player to their seat. It never streams.

**The desk**: the physical machine's own screen, keyboard and controllers. "At the desk" means
logged in there. For a VR session, **the desk's picture** is what the desktop session shows: the
picture of the running gamescope, that of the display kept for SteamVR, or on a desktop with
monitors that of the monitor the game's window is on, else of the primary monitor. A device
**joins the desk** when it streams the desk's monitor because nothing else gives it a screen.

**Contract**: the environment a seat host is started with, which makes an ordinary host a seat
host (`pf_paths::seat`).

**Trust copy**: a seat's read-only copy of the box's pairing store and profiles.

**Box library**: root's copy of the owner's game library, for the door and for each seat.

**Pad**: a game controller. A **virtual pad** is one the supervisor makes for a seat's client.
A **lent pad** is a real controller attached to the box, by USB or Bluetooth, and given to one
seat; it is **parked**, open to nobody, while that seat is down.

**Pad broker**: the supervisor's socket where a seat host asks for a virtual pad.

**Unlock**, **presence**: opening a person's seat with their password or device key. A device
that did so is present until it leaves or a time limit passes.

**Keeper** (Windows): the RDP client process that signs a seat's account in and keeps its
session up. A **cycle** is one keeper and its session.

**Display gate** (Windows): the check, once per seat start, that the seat's session can stream.

## Sessions

**Carrier**: what a device's control stream arrives on: QUIC from an app, WebTransport from a
browser.

**Pairing gate**: the check a hello passes before anything is made for it. It lets a paired
device in, lists an unpaired one for the operator, or refuses.

**Typed close**: the reason a host names when it closes or refuses a session, such as an expired
grant or a locked profile, with an optional sentence of its own.

**End class**: what a session's end means to the player. The core reads it from the end reason
and the typed close together. A client words its end message from it, and redials only a lost link.

**Redial budget**: the waits before a client dials a lost session's host again: 0, 1, 2, 4 and
8 s, then the connection is lost. A redial that connects carries it on, and a minute of streaming
fills it again.

**Pad session**: a session that carries a device's controllers to the host and no picture. The
host makes no display and runs no encoder for it, and it takes no streaming slot. The device can
ask for the host's sound and stop it again. People read "Use as controller". It is not the access
level "Controller only", which limits what a device may send in any session.

**Wake watch**: the host's watch for local input on a desk whose monitors it put back to sleep
after a stream. At the first key press or pointer move there, the host wakes them. Only a
compositor that leaves a monitor dark after a client powered it off needs one.

**Stand-in**: a virtual output that nobody streams. The host puts one up on KWin while a game
stream keeps every monitor off, because KWin never disables its last output and wakes a monitor
that only sleeps at any local input.

## Files

**Send**: the files and folders a device gives the host in one go, such as one drop. Each file
travels on a transfer stream of its own, and all of them carry the send's number.

**File connection**: a connection a device opens for files, beside its session and to the
same host: one for each send, and one it keeps for copied files. File bytes never travel on
the session's connection, where input would wait behind them.

**The desktop's user**: the person whose desktop a session streams. Files a device sends are
written as that person, into that person's download folder: the owner on a plain host, the seat's
account on a seat host.

**Land**: a sent file lands when it appears in the download folder under its final name. Until
then it is a **partial**: a file in a hidden folder beside it, deleted if the send stops.

**Copied files**: the files and folders one side copied to its clipboard. The offer says only
that the copy is files. They stay where they are until the other side pastes.

**Ask**: one question the pasting side puts to the side that holds copied files: the list of
the copied items, the list of a folder among them, or a file's bytes from an offset. The
answer is called what the holder **tells**.

**Show**: a Linux desktop or a Mac shows the other side's copied files in a read-only folder,
so a paste gets paths at once. A file there is read from the other side when something opens it.

**Pull**: one copied item written to a place the pasting desktop names, for a desktop that
pastes files it is promised. Nothing is at that place unless the pull ends well.

**Dragged files**: the files of a drag that is under way on the host's desktop when a device's
pointer leaves the stream with a button held. The device asks what is dragged, the host names
the files, and the device drags them on its own desktop. An ask reads them, as it reads copied
files.

**Cover**: a transparent surface the host maps over a screen while a device asks what is
dragged. A drag that moves over a cover names its files to it. Covers go when the ask ends.

## Invites

**Invite**: a time-limited permission, made by the operator, for devices to knock at this host
over the internet. Its link carries its id and its secret.

**Invite id**: what the invite server knows an invite by. It is the hash of a random token that
only the host and the server see, so holding the link is not enough to answer in the host's place
at the server.

**Invite server**: a UDP server that the host and an invited device can both reach. It tells each
of them the other's public address. It never carries a stream.

**Punch**: the host and the device sending to each other's public address at once, so each router
lets the other's packets in.

**Knock**: an unpaired device asking for access. A knock through an invite reaches the host by way
of the invite server, not over QUIC.

**Join**: what a device with an invite does before it dials. It knocks through the invite server,
waits for the host's answer, then punches. The stream runs on the socket that joined.

**Path**: on a box with seats, the opening through both routers from an invited device to a seat
host's port. The box's host has the seat host open it, then redirects the device there.

**Rejoin token**: 16 random bytes the host gives each device it lets in through an invite. A later
knock that proves the device holds them needs no operator, for as long as the device's pairing
record is in force.

## Video

**Session GPU**: the graphics card one Linux stream captures and encodes on. It is the card whose
memory holds the frames: the one the host pinned a gamescope it starts to, else the box GPU.
Every encoder and the codecs offered follow it, so a frame never crosses cards.

**Box GPU**: the card the box's own desktop draws on, as its compositor reports it. A game started
on the box runs there. Before any report, a gamescope the host starts takes the card the firmware
lit at boot; a stream of the desktop is copied and encoded on the card named in the console, else
on the NVIDIA card.

**Capture plugin**: the Hyprland plugin in the repository `punktfunk/hyprland-plugin`. Hyprland hands screen capture an
sRGB copy of every head. For a host that asked, the plugin hands out the head's own colour, which
is what makes a Hyprland stream HDR.

**Hand-back**: the instant a decoder returns a picture to its client: MediaCodec's output
callback on Android, the decode call returning on the desktop (the core's `returned`). Most
decoders hand back written pixels. A Qualcomm decoder given its output-fence keys hands back
once it has taken the input, with a fence that signals when the pixels are written. Moonlight's
decode time ends at the hand-back; the `decode` stage ends when the pixels are written.

**Service time**: what one frame takes of the host's encode loop in sync retrieve: the copy of
the frame into the encoder, then the encoder's time on that frame alone. The wait before a frame
is not in it.

**Full frame**: a frame, not a keyframe, of at least three quarters of the bytes its rate gives
one frame. Only a full frame shows what a rate costs the encoder. A **light frame** is under
half, and shows what the encoder costs with nothing to do.

**Encode headroom**: what a frame interval has left after the service time of a full frame, as
the host reads it. A climb of the automatic bitrate is granted from it. Where it is gone, no
climb is granted.

**Retrieve switch**: the host's change between taking each frame out of the encoder before the
next goes in (sync retrieve) and keeping two in flight (pipelined retrieve). Pipelined holds the
frame rate on an encoder that misses its interval, and adds latency.

**Frame report**: what a client says of each frame it got: when its packets came, when the decoder
took it, when the picture came back.

**Session record**: the file the host keeps of one session: how each frame left, the client's
frame report of it, and each bitrate it was given. `abr-record` prints one.

**Run**: bytes of one frame the host sent without a pause of its own. The pacer's waits are part of
a run. An encoder that delivers a frame in slices parts it into several, and so does a host that
stalls.

**Rule**: the host's own Automatic. After each frame that leaves and each frame report it decides the
bitrate and the pace of the next frame. The host setting `host_abr` turns it on. A session it runs for is
one whose rate the host decides.

**Opening train**: 32 packets the host sends back to back before the first frame of a session whose
rate it decides. How they arrive says what the link carries.

**Overshoot**: bytes an encoder's frames put on the wire per byte it was asked for, over a second.
Where the host decides the rate, an encoder over one is asked for less by as much.

**Turn**: the time one frame has a path to itself, where several sessions whose rate the host
decides share it. A frame waits for the turn before its own to end.

## VR

**VR session**: a session where both ends set the VR feature bit. The client has a headset; the
host runs SteamVR for it, and a driver there tells SteamVR that headset is plugged in.

**Headset description**: what the client's hello says about its headset, so the driver can
describe it to SteamVR: each eye's projection and offset, the panel's refresh rates, its peak
over SDR white, whether it tracks gaze, and the strongest shape the client reads.

**View** (of a Vision Pro): what the system asks an app to draw for one eye: where that eye is, how
the view is turned against the head, and its projection. The system may change it from one refresh to
the next, and it undoes its own lens.

**Stream eye**: the eye the host draws one picture for. It stands where a view's eye is, but looks
straight along the head, however the view is turned. Its picture covers all the view shows. Where a
view is not turned the two are one.

**VR state**: the datagram from client to host with the newest of everything the client tracks:
head, hands, gaze and controllers. A **complete** one leaves at every refresh, and what it lacks
is gone. Each controller report sends it again, until the moment of that refresh's poses. A report
after that moment, or before the first refresh, sends the controllers alone. The host keeps the
newest of each part. The gaze and each controller have a time of their own, when their report reached
the client; a gaze without one is no gaze.

**Gaze**: where each eye points, as a direction from the head, and how open it is. A log line or a
printed value says which eyes were seen, never where they point.

**Edge**: one press or one release of a button. VR state carries each button's count of them, so
a tap that fell between two datagrams still shows.

**Spatial controller**: a controller that visionOS itself tracks in the room. ARKit tells the client
where it is, and GameController which buttons are down. The two PS VR2 Sense controllers are spatial
controllers on a Vision Pro. On a Mac they are not: the client reads and tracks them itself.

**Long press**: the left menu button of a spatial controller held for one second, while the right stick
is at rest and not pressed in. It presses the system button too, which opens SteamVR's dashboard:
visionOS keeps the controller's PS button for itself.

**Raw height**: a height as the headset's tracker reports it, above a point the tracker chose when
it started. A height the client sends is above the floor, which the client assumes.

**VR output**: the datagram from host to client with what each hand's controller plays now: the
newest pulse and the trigger effect. It repeats, so the next one heals a lost one.

**Pulse**: one vibration of a VR controller, with a pitch, a strength and a length.

**Trigger effect**: the resistance or vibration a game puts on a controller's trigger.

**Waveform**: a vibration sent as sound samples.

**Render pose**: the head pose a game drew a frame for, as SteamVR predicted it.

**Frame trailer**: the last 64 bytes of every unit on a VR session's first video stream; no
other stream carries one. It carries the
frame's render pose and the time it was predicted for, whether gaze is wanted, the frame's shape,
and a check that tells it from other bytes. The client takes it off before decoding.

**Shape** (of a VR picture): two numbers from 0 to 1, one for each axis, that say how strongly the
picture is squeezed towards its rim. At 0 the picture is **flat**: even in tangents, and a tangent
says how far to the side a point lies at one metre ahead. That is no flat game's picture. At 1 the
picture follows the headset's lens. Both eyes share one shape.

**Squeeze**: the step in which the VR driver draws the game's picture into the stream with a shape.
In the middle each of the game's pixels can keep a stream pixel of its own. At the rim many of
them share one.

**Footprint** (of a stream pixel): the upright rectangle of the game's picture that the squeeze puts
into that pixel. The pixel gets the mean light of it.

**Named size**: the size of an eye's picture that the VR driver tells SteamVR, which tells games. It
is larger than the stream's where a shape can keep more of a game's pixels, and the stream's own in
a flat session.

**Strongest shape**: the largest number the client reads on each axis. The client takes a frame
whose shape is over it as flat. A client that names none gets flat pictures.

**Gaze wanted**: one bit of the frame trailer, with which the host asks for the player's gaze. A
client sends gaze only while the newest trailer has the bit set and came within the last second, and
the player agrees to share it. A host that never sets the bit gets none.

**Light delay**: how long after the time a frame was predicted for its picture first lights on
the headset's panel. Encoding, the network, decoding and the client's own refresh all fall in it,
and SteamVR knows of none of them.

**Pose lead**: how much earlier than the moment its poses are for the client stamps a VR state.
SteamVR carries the poses from the stamp to the time it predicts for, so it carries them that
much further, toward the light. The client sets it to part of the light delay.

**Lens distance**: the distance between the headset's lens centres, which the player can change
during a session. SteamVR calls it the IPD.

**VR driver**: the Punktfunk driver that SteamVR loads into its `vrserver` process. It renders
nothing itself: it hands the host each frame SteamVR composited, and gives SteamVR the poses the
client sent.

**Lent pool**: the buffers the host gives the VR driver to write frames into. Each pool has a
**generation**, a number that grows with every new pool; a frame for an older generation is
dropped. A buffer the host holds goes back to the driver when the encoder lets go of it. Ten-bit
buffers make the driver write HDR, eight-bit ones SDR.

**Pose plane**: shared memory the host writes the newest VR state into and the VR driver reads
without a system call. A read returns one whole sample or none.

**Glide**: the way a VR hand is shown to take, within 100 ms, from where it stood while no camera
of the headset saw it to where the cameras found it again.

**Tracking generation**: a number the client's head tracker raises each time it starts over, as
after reports that arrive out of step. On a Vision Pro it also rises when the wearer recentres.
Poses of two generations are measured from different origins, so a frame drawn for one is never
turned by a pose of the other. It stays off the wire.

**Panel code**: the number, 0 to 1,023, that one colour of one pixel gets on the headset's panel.
The Mac client writes its frames in panel codes, so macOS changes nothing on their way there.

**Panel light**: what the headset's panel is set to, SDR light or HDR light. SDR light is the
headset's own brightness level, with SDR white at the top panel code. HDR light is the highest
level, with SDR white at a lower code: white looks the same, and highlights have room above it.

**Waiting room**: a dim, empty space with a floor and a horizon that the client draws in the
headset, following the head, whenever no fresh frame is there to show. It also fills any part
of an eye a frame does not cover.

**Flat game**: a game that draws one ordinary picture, not one for each eye.

**Launch reaper**: the process that Steam puts above each game it starts. The game's processes run
below it, and it ends when the last of them has.

**Room screen**: the large flat screen the client stands in the room, straight ahead of the player,
with a flat game's picture on it. That picture is the VR session's screen 1, a second video stream
beside the eyes'. The waiting room and SteamVR's frames show behind the room screen, dimmed.

**Controller route**: who gets the VR controllers' buttons, SteamVR or the flat game. The flat game
has them while the room screen shows and SteamVR's dashboard is closed. The controllers are one
gamepad to the flat game. Both have them while a game that Steam started in VR has not drawn yet.

**Mirror**: what the headset's wearer sees, shown in the VR stream's window on the Mac for the people
around: the left eye's picture without the lens, at most 60 times a second. It has whatever the client
draws in the headset, the waiting room and the room screen too.

## Controllers

**Player number**: Player 1 to 16 on one client device, held by a controller somebody is using.
Those controllers are numbered 1, 2, 3 with no gap, and a controller's wire index is its number
minus one. While a game runs, no number changes.

**Placed**: in the remembered order, because a person stepped the controller's number or used
Change order. Placed controllers take the first numbers, in that order.

**Resting**: connected, but untouched for 10 minutes or since the app started. A resting
controller has no number until its next press.

**Held**: the number of a controller that dropped out of a game two or more people play. It waits
5 minutes for that controller, or the next one that comes into use, and the host keeps its
virtual pad.

## Sides

**Side**: one part of a client's window, holding the Console UI or one stream. The controllers on
it steer it; the keyboard, mouse and touch act on the side last clicked or touched. Not a seat: a
seat is a desktop on the box.

**The map**: the panel where a person opens, joins and closes sides, drawn as the window in
small, one cell per side.

## Console UI

The controller interface that the clients draw (`pf-console-ui`). Not the web console.

**Design unit**: the length its screens are drawn in. A screen is laid out 800 high. **k** is how
many pixels one design unit takes in this window.

**Token**: a size, an ink strength, a corner, a gap or a time with a name, in `theme/tokens.rs`.

**Rank**: how strongly a text is inked: full, text, second, third, and off for what can't be used.

**Pill**: a capsule with a label and something before or after it. Buttons, filters, badges, the
toast and the controller chip are pills.

**Tag**: a player's number on a square in that player's colour.

**Sheet**: a card that lies over a screen or over the stream, with its own hints.

**Notice**: what a screen says where its content would be: loading, empty or failed, with the way
on as a button.

**Chrome**: what a client draws over a stream's picture besides the ring, the console's keyboard and
the map: the stats panel, the pills in the corners and at the foot, the card of a side that lost its
last controller, and the dark layer with a spinner while the stream takes another size.

**Exit hint**: the pill at the foot of a stream that says how to leave it. It shows for the stream's
first six seconds, where nothing else has that place.

**Ring**: the wheel of quick actions that a person opens over a stream. Its settings page is the
ring's editor.

**Slot**: one of the ring's six places. It holds an action, or nothing. In the editor a person moves
what a slot holds: lifts it with a controller, or carries it with a pointer.

**Disc**: a circle of the ring: one for each slot, and one in the middle that opens the
stream's menu.

**The stream's menu**: the sheet that takes the ring's place over a stream: every action on a tile, in
up to six tabs. A tab with no tile is not there.

**Dial**: the seven discs with the label under them, as the ring and its editor both show them.

**Keyboard row**: the buttons a person chose for the keyboard over a stream, each a key or a quick
action. They stand in one line over its keys.

**Card state**: how a card stands: live, held for someone who is away, resting, or offered.

**Shared slot**: a value that a client's service or the host leaves for a console to read. Some hold it
until the next one, as the host list; others are emptied by the reader, as a notice.

**Event**: what is new for the shell to act on, once per change: a shared slot has other content, or a
deadline has come.

**Deadline**: a time the shell waits for, armed when the wait begins. Whatever ends the wait early
clears it, or finds it changes nothing.

**Concern**: something the shell sees through over several events, such as one connect or the reads of a
host's status. It has one state and one step.

**Stage**: how far a console stands from its root screens: whether Home or the Games root shows with
no screen over it, and whether a connect or a stream is up.

**Effect**: something a step has the shell do: send a command, arm a deadline, open a screen.

**Tree**: what the renderer keeps of a console between frames: its nodes and where they stand, the
focus, how far each list is scrolled, and what is moving.

**Scope**: a part of the tree that is laid out for itself and has a focus of its own: the shell, and
each screen. A screen that another one covers keeps its scope, with its focus, for when it is back.

**Mount**: the node of the shell in whose room a screen's scope is drawn.

**Passage**: how one screen takes the place of another: where the one that comes is from, where the one
that goes is off to, and which of the two lies over the other. A passage begun during another turns
that one round, or goes on from where it is.

**Component**: a function that says what a screen, or a part of one, holds, from the values it is
given. It draws nothing: the tree lays out what it says, and painters draw it.

**Message**: what a component sends when a person acts on it, such as that a row was chosen.

**Step**: the one function that changes a screen's or a concern's state. It takes a message or an
event.

**Painter**: data, with the two functions that measure and draw it on a canvas. It keeps nothing
from one frame to the next.

**Look**: how one node of the tree stands in this frame: how far it has gone to its focused look,
how far it has arrived, how far a refused move pushes it, and a number of its own, such as where
a knob stands. For a painter that says it reads the clock, as a spinner does, also the time and how
long the node has been there. A painter reads it.

**Goal**: where a component wants a node's place, size, strength or number to be. A spring in the
tree takes it there, and no component runs on the way.

**Group**: a box whose focus targets a direction tries first, before what lies around the box. A step
into it goes to the target that had focus last.

**Line**: a row of targets that a step left or right does not leave: at its end the step is refused.

**Lift**: a row is lifted when another node is drawn for it at another place: it goes there from the
row's own place and later back. The row of an open text field is lifted over the keys.

**Modal**: a node that lies over the rest of a screen and has the input to itself: focus stays in
it, what lies under it takes no pointer, and a press outside of it means Back. Once it goes, focus is
where it was before it came.

**Dark plate**: a card that is dark on every palette, such as a sheet's. What stands on it is drawn
with light ink.

**Surface**: what a card, a sheet, a button or a tag is made of: its fill, its edge and its shadow.
There is one at rest, one for a sheet, a neutral one over a stream, one on a picture and one for a
page's first action (`theme/surface.rs`).

**Veil**: what dims a screen under a sheet.

**Focus plate**: the glass that goes from target to target and shows which one has focus. It has three
forms. **Free**, it stands past its target on every side. **Flush**, it lies on the target's own edge.
**Outlined**, it is only a bright line inside that edge.

**Ground**: what the focus plate lies on: what a scroll holds, a dark plate, or the whole screen. The
plate is drawn over the ground and under what stands on it.

**Yield**: a line yields when it gives way before anything else on a screen that is too low for all of
it, and fades out: what a person types into is worth more than the line over it.

**Status line**: the line under a form's rows that says what the screen waits for, or why the last try
was refused.

**Open field**: the text field that what a person types goes to, wherever focus is, until it is closed.

**Current**: the node a list or a row goes by: the one in it that has focus, or had it last.

**Rest**: a list or a row has come to rest once its current node has less than a twentieth of a step
to go. What is left of the glide then is too small to wait for.

**Window**: a list that knows how many items it has and how long each is, and holds only those in
view and half a view more each way. A grid's items are its rows. It asks its owner for others as
they come near.

**Page**: a scroll that runs down and is drawn on past its own ends, to the ends of the canvas, under
what the shell draws over it there. It goes only as far as it takes to show what has focus.

**Led**: a page is led when focus follows a finger on it. The finger takes the page anywhere, and once
that rests, focus that is out of view goes to something that shows, as on Home from one row to the
next.

**Carousel**: a row whose current item keeps its place while the row goes along under it, as the
covers do in the Games tab's Shelf view. It glides under Reduce Motion too: a jump would not say which
way it went.

**Hang**: a row hangs from the row before it when it belongs to that row's current node and stands
under it, as a host's buttons stand under its card.

**Pin**: a node is pinned when it stands at a corner or an edge of the node around it, over what
else that holds, and takes no room there, as the stats panel does over a stream. A pinned node can
clear the ones before it: it stands beside them, or under them where it would come too near.

**Shell tray**: a band at the top or the bottom of the screen that blurs what a list runs on to there,
so that words over it can be read. The shell draws it. It is the page, blurred, and has no colour of its
own on any background. At the bottom one stands only where a page has words over its list: the legend can
be read on its own ground. The keys of a keyboard stand on a tray of their own.

**Sheet tray**: a shell tray's band inside a sheet, at the top or the bottom of its card. A list with
more rows than its sheet has room for runs on to the edges of the card, and its rows are blurred behind
the title and the legend. One that fits has no tray.

**Over**: a node stands over the shell trays when it is drawn after them, as the tabs over a list and
the line under it are.

**Run-up**: how far a tray starts before the words over it, so that they stand where the blur is
under way. It is no longer than what the list has left to scroll that way.

**Tight**: how a row of words makes room for what does not fit: the space beside the words gives way
first, evenly and down to a least share, and only then does the row scroll. Its ends fade.

**Recoil**: how a list or a row gives way and springs back when a move finds nothing that way.

**Swap**: how a setting changes when OK or a direction on its node changed it: the new one comes in
from the side the direction points to, and the former one goes. The tree keeps the former one until
then.

**Absent**: how a node stands while it is not there: under its place, smaller, or faded. It arrives
from there.

**Leave**: a node leaves when its component hides it or no longer holds it: it goes out by itself, to
where it is absent, and is gone after 0.6 seconds at most, or the time its component gives it. On the
way it takes no focus and no input. One that comes back before that turns round where it is.

**Component**: a function that says what a screen, or a part of one, holds, from the screen's
state. It draws nothing.

**Kit**: the components that screens share, such as a list. A component of the kit keeps nothing
between frames. It tells the screen's own component what a person did, through a handler.

**Page shape**: one of the nine ways to lay out a screen, a component of the kit each: Root, Browse,
Sections, List, Columns, Picture, Typing, Statement and Sheet. A screen picks one and hands it its
parts. The shape sets the margins, where each part stands and what goes on a smaller screen. The page
in its name is all that stands between the bar and the legend, not a scroll.

**Bar**: what stands over a page: the console's tabs or a title line at the left, the chips and the
person's face at the right.

**Chip**: a mark and a name on a small piece of glass, as for the controllers in use and for the host.
It can carry players' numbers, a battery and a dot for whether the host answers.

**Host in use**: the paired host that the console is on. The bar names it, Home and Games show its
library, and a launch opens on it. It is the stored default host, or the first paired one while none
is. Each side of a split window has its own: a side opens on the stored one, and only the side that
has been open longest stores what is picked there. Who plays on a host is each side's own in the same
way.

**Cut**: the titles that Games shows, in their order: those that the search, the filter and the age
limit leave of the library of the host in use.

**Coverflow**: Games' Shelf view: one row of large covers, with the one in focus in the middle and its
name under it.

**Home row**: one of the rows of titles on Home, named for why its titles are in it, such as Continue
or Play again. Continue comes first. A person orders the others and hides them, and one without a
title does not show.

**Home layout**: how Home shows the row Continue: as covers under a heading, or low on the page under
the picture of the title in focus, which then fills the screen.

**Title line**: what stands in the place of the tabs on a page that was opened from another one: a
mark, the name of what the page is about, and one line of its state.

**Legend**: the row at the foot of a screen that says what the buttons do there. It leaves out its last
hints where it has no room.

**Foot**: the line at the foot of a screen that says something about all of it. The shell draws its
words over the tray at the bottom, and the screen leaves room for them.

**Message**: what a component sends when a person acts on it.

**Step**: the function of a screen that takes a message, or of a concern that takes an event, and
changes its state. Nothing else decides that state. A concern's step returns effects.

**Hosted screen**: a screen that is written as a state, its step and a component, and nothing else.
One piece of code hosts them all: it hands the component what the shell hands a screen, and each
message to the step.

**Cue**: something that happened in a console menu that hands can feel and ears can hear: a step, a
press, a refused move, a launch. The console raises it. It carries no motor numbers.

**Sound font**: one set of sounds for the cues, which plays on the device's main output. Two fonts
are ticks made from the cue's beats: Original on the speaker of a controller, Click on the main
output. The others are clips, made by the `punktfunk-menu-sounds` repository and taken from it by
`scripts/menu-sounds.sh`.

**Take**: one of the four clips a sound font has of a step on one chord. The takes differ a little
in pitch and brightness and play in turn, so a run of steps never repeats one sound.

**Beat**: one event of a cue's pattern: a click or a held buzz, with a strength and a sharpness.

**Feel**: a cue on its way to an actuator: the cue, where it plays (the controller that acted, or
the device under a finger), in which hand, and how strongly.
