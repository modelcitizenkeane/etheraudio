# EtherAudio routing: a guide for volunteers

This page explains how to get audio in and out of a Mac with EtherAudio. You do not need to know anything about networks.

## The idea in one minute

EtherAudio adds a sound device called **EtherAudio** to the Mac. Apps use it like any other sound device:

- Apps **play into** its **outputs** (Output 1, Output 2, and so on).
- Apps **record from** its **inputs** (Input 1, Input 2, and so on).

EtherAudio connects those channels to the audio network, the same network the Dante gear uses:

- **Send from this Mac**: pick some outputs and give them a name, for example outputs 1 to 32 named "Stage Mix". Other Macs and Dante devices can then receive them.
- **Receive into this Mac**: choose which network channel goes to which input. This is done in a grid, like Dante Controller.

Open the routing page from the EtherAudio icon in the menu bar: **Open Routing…**

## Sending audio from this Mac

1. Open the **Send from this Mac** tab.
2. Click **New send**.
3. Type a name people will recognise, for example "Stage Mix" or "Pastor Mic". Each send on a Mac needs its own name.
4. Pick the outputs to send. Click them in the grid, or type them, for example `1-32` or `1-8, 12`. The quick buttons (1-8, 1-16, 1-32, 1-64, All) help.
5. Click **Create**.

That is all. You can send any number of channels.

**Why does my send show several "streams"?** Dante equipment takes at most 8 channels per network stream. EtherAudio splits bigger sends for you: "Stage Mix" with 32 channels appears on the network as "Stage Mix 1-8", "Stage Mix 9-16", "Stage Mix 17-24" and "Stage Mix 25-32". On another EtherAudio Mac it still shows as one source called "Stage Mix" with 32 channels and their names.

**The numbers in a stream name count places in the send, not output numbers.** For a send made from outputs 1 to 32 they are the same. After channels are removed and added they can differ: the Send tab always shows which outputs each stream carries, for example "Stage Mix 1-8: outputs 1-2, 4-8; place 3 silent".

**Adding or removing channels later** (Edit channels) never moves the channels that are already there, so the Macs and Dante devices receiving them stay connected:

- A removed channel becomes a **silent place** in its stream.
- A new channel always goes **at the end**.
- A silent place stays silent until you choose to fill it (**Fill…** next to it). EtherAudio asks first, because whoever receives that place will suddenly hear the new channel. Only fill a place when you know the receiving end expects it.

**Name your outputs** (the pencil next to each output). The names travel with the audio, so the person receiving sees "Kick", "Snare", "Pastor" instead of numbers.

**Bandwidth.** Every 8 channels use about 10 Mbit/s of network. EtherAudio shows the total and asks before a change takes this Mac above 100 Mbit/s, or before sending more than 16 channels over Wi-Fi. Large sends need network switches with **IGMP snooping** turned on; ask the tech lead if you are not sure. Without it, the audio reaches every device on the network and can disturb other equipment, Dante included.

## Receiving audio into this Mac

Open the **Receive into this Mac** tab. You see a grid:

- **Across the top**: everything you can receive, grouped by the computer or device that sends it. "This Mac" comes first, then the other devices in alphabetical order. Columns do not jump around while you use the grid; when new sources appear, a button **New sources available** lets you update when you are ready.
- **Down the side**: this Mac's inputs.

Each square joins one network channel (column) to one input (row).

| To do this | Do this |
| --- | --- |
| Route one channel to one input | Click the square. A tick appears. |
| Remove a route | Click the ticked square again. |
| Route a whole source in order (1 to 1) | Hold **Shift** and click the square where it should start. Channel 1 goes to that input, channel 2 to the next input, and so on. |
| Route part of a source in order | Press on a square and drag down and to the right, then let go. |
| Send one channel to several inputs | Press on its square and drag straight down, then let go. Or click its square in each input's row. |
| Route a whole device at once (for example all 32 channels of the mixing desk) | Collapse the device (the arrow next to its name) and click its square in the row where it should start. EtherAudio shows the plan first, for example "Flow 1 to inputs 1-8, Flow 2 to inputs 9-16 …". |
| Route several sources one after the other | **Route 1:1…**, tick the sources, choose the first input. |
| Pick a source for one input from a list | Click the text next to the input name ("Choose source"), search, and pick. |
| Change your mind | Click **Undo** (or press Cmd+Z). |
| Find something | Type in the search box: a channel name, a source or a device. Or pick one device in the **Show** row. |

An input can only listen to one channel at a time. Clicking a new square in the same row replaces the old one.

If a click would replace more than one existing route, EtherAudio asks first. If there are not enough inputs for everything you asked for, EtherAudio tells you how many channels it routed.

### What the symbols mean

| Symbol | Meaning | What to do |
| --- | --- | --- |
| Filled tick | **Receiving.** Audio is arriving and playing. | Nothing. |
| Tick with a ring | **Connecting.** Give it a few seconds. | Wait. |
| Tick with an exclamation mark in a circle | **Out of time.** Audio arrives but too late or too early to play, so the input is silent. Point at it to read why. | If it says the receive buffer is too small: set the receive buffer to 5 ms (Settings). If it says "different clock leader": the sending device follows another clock; ask the tech lead (for Dante: AES67 mode on, same clock). |
| Hollow tick with a clock | **Waiting for source.** The sender is off, unplugged or restarting. | Nothing, if the sender is meant to be off. The route comes back by itself when the sender is back on the network. |
| Tick with a warning triangle | **No audio arriving.** The sender is on the network but its audio does not reach this Mac. | Check cables and that both are on the audio network. Ask the tech lead if it stays. |
| Red cross | **Error.** Point at it to read why. | Ask the tech lead. |

Next to each device name you may see **Same clock** (good) or **Different clock** (that device follows another clock leader and its audio will be out of time).

Routes are remembered. After a reboot, a cable unplug or a sender restart, everything reconnects by itself. You do not need to set things up again each week. A device you no longer use stays in the grid as "Waiting for source" until you choose **Forget source** in its menu (or, if nothing is routed from it and it has no names, it disappears by itself after a day).

### Names

- **Devices**: click the pencil next to a device name to give it a friendly name, for example "Yamaha CL5 (FOH)". For Dante and other non-EtherAudio devices the name is tied to the device's network address; if that address changes, set the name again.
- **Channels**: click the pencil on a channel to name it, or use **Name channels…** in the source's menu. EtherAudio Macs send their channel names automatically; Dante devices often send them too.
- **This Mac**: Settings, **Name of this Mac on the network**. Other Macs show your sends under this name.

### Presets and the lock

- **Presets** tab: **Save current routing as…** stores every route under a name, for example "Sunday", "Youth night" or "Wedding". **Load…** shows what will change before it changes anything. Loading a preset can be undone.
- **Lock routing** (the padlock at the top, Settings, or the menu bar icon): while locked, nobody can change routes, sends or device settings by accident. Unlock it to make changes. Lock it before a service.

## Sending to yourself

"This Mac" appears in the grid too. You can route this Mac's own sends back into its inputs, for example to record what the Mac is playing.

## Working with Dante equipment

Dante devices talk to EtherAudio through a standard called AES67. It has to be switched on in **Dante Controller** first:

1. In Dante Controller, open the device (Device View), **AES67 Config**, and turn **AES67 Mode** on. The device must reboot. Keep the devices on the same clock: the Dante clock leader also leads EtherAudio.
2. **To receive a Dante device in EtherAudio**: in Dante Controller, Device View, **Create Multicast Flow**, tick **AES67 Flow**, and choose up to 8 channels per flow. Each flow appears in the EtherAudio grid under that device. A 32-channel desk needs 4 flows; route them all at once by clicking the collapsed device.
3. **To receive an EtherAudio send on a Dante device**: in Dante Controller's routing grid, each EtherAudio stream appears as its own AES67 transmitter of up to 8 channels ("Stage Mix 1-8", "Stage Mix 9-16", …), with channel numbers instead of names. Subscribe channel by channel as with any Dante transmitter.

If a Dante device does not appear in EtherAudio, the cause is almost always that AES67 mode is off or no AES67 multicast flow was created, not the cable.

## Settings you may be asked about

**Number of channels.** Settings tab, or the menu bar icon under **Device Channels**. You choose outputs and inputs separately, from 1 to 256 each (64 and 64 by default). Changing it makes EtherAudio restart for a few seconds, and audio stops during that time. Some apps need to be closed and opened again to see the new size. Do not change it during a service.

**Receive buffer.** Settings tab, or the menu bar icon under **Receive Buffer**. Default 5 ms. Larger survives a busier network; smaller cuts delay. Audio from EtherAudio Macs and Dante devices needs at least 3 ms; below that those inputs stay silent ("Out of time"). Changing it interrupts audio for a moment. If you hear clicks or dropouts on received audio, try a larger value.

**Delay that apps see.** EtherAudio tells apps how much delay it adds, so they can line audio up with video:

- **Inputs**: the receive buffer plus 1 ms (6 ms with the default), plus the app's own buffer.
- **Outputs**: the delay of the device that plays this Mac's audio, which EtherAudio cannot know by itself. Set it in Settings under **Delay at the receiving device**: for another EtherAudio Mac, its receive buffer; for a Dante device, its latency setting. The default is 5 ms. Apps add 1 ms more than the real delay on outputs; for video that is usually not visible.

## When something is wrong

- **Grid says "No network sources yet"**: this Mac is not on the audio network, nothing is sending, or the Dante devices do not have AES67 turned on (see "Working with Dante equipment"). Check the network cable and Dante Controller.
- **Routes say "Out of time"**: see the symbols table above.
- **Banner "EtherAudio is restarting"**: wait a few seconds.
- **Banner about Wi-Fi**: use a wired network connection for audio.
- **Banner "Another Mac uses this Mac's EtherAudio identity"**: this Mac was copied from another one. On one of the two Macs, open Settings and choose **Make a new identity…**, then set up the routes to that Mac again on the other Macs.
- **Menu bar says "Audio device has not picked up the change"**: in the menu bar icon choose **Restart Core Audio…** (needs an administrator password; all apps lose audio for a few seconds).
- **"Routing is locked"**: unlock it (padlock at the top, or the menu bar icon) if you are allowed to make changes.
- **The EtherAudio icon shows a warning**: open the menu to read what is wrong, or **View Log** for the tech lead.

## Words used here

- **Output**: a channel an app plays into on this Mac.
- **Input**: a channel an app records from on this Mac.
- **Send**: a named set of this Mac's outputs that others can receive.
- **Place**: one channel position in a send. Places never move, so receivers stay connected.
- **Source**: something you can receive: a send from another EtherAudio Mac, a stream (flow) from a Dante or other AES67 device, or this Mac's own send.
- **Device**: a computer or piece of equipment on the network; its sources are grouped under it.
- **Route**: one source channel connected to one input.
- **Preset**: a saved set of routes you can load again.
