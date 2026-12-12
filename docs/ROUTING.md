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
3. Type a name people will recognise, for example "Stage Mix" or "Pastor Mic".
4. Pick the outputs to send. Click them in the grid, or type them, for example `1-32` or `1-8, 12`. The quick buttons (1-8, 1-16, 1-32, 1-64, All) help.
5. Click **Create**.

That is all. You can send any number of channels.

**Why does my send show several "streams"?** Dante equipment takes at most 8 channels per network stream. EtherAudio splits bigger sends for you: "Stage Mix" with 32 channels appears on the network as "Stage Mix 1-8", "Stage Mix 9-16", "Stage Mix 17-24" and "Stage Mix 25-32". On another EtherAudio Mac it still shows as one source called "Stage Mix" with 32 channels.

**Adding or removing channels later** (Edit channels) never moves the channels that are already there, so the Macs and Dante devices receiving them stay connected:

- A removed channel becomes a silent place in its stream.
- A new channel fills a silent place first, or goes at the end.

**Name your outputs** (the pencil next to each output). The names travel with the audio, so the person receiving sees "Kick", "Snare", "Pastor" instead of numbers.

## Receiving audio into this Mac

Open the **Receive into this Mac** tab. You see a grid:

- **Across the top**: everything you can receive, grouped by the computer or device that sends it. "This Mac" comes first.
- **Down the side**: this Mac's inputs.

Each square joins one network channel (column) to one input (row).

| To do this | Do this |
| --- | --- |
| Route one channel to one input | Click the square. A tick appears. |
| Remove a route | Click the ticked square again. |
| Route a whole source in order (1 to 1) | Hold **Shift** and click the square where it should start. Channel 1 goes to that input, channel 2 to the next input, and so on. |
| Route part of a source in order | Press on a square and drag down and to the right, then let go. |
| Route a whole group at once | Collapse the group (the arrow next to its name) and click its square in the row where it should start. |
| Send one channel to several inputs | Click its square in each input's row. That is allowed. |
| Change your mind | Click **Undo** (or press Cmd+Z). |
| Find something | Type in the search box: a channel name, a source or a device. |

An input can only listen to one channel at a time. Clicking a new square in the same row replaces the old one.

If a click would replace more than one existing route, EtherAudio asks first.

### What the symbols mean

| Symbol | Meaning | What to do |
| --- | --- | --- |
| Filled tick | Receiving. Audio is arriving. | Nothing. |
| Tick with a ring | Connecting. Give it a few seconds. | Wait. |
| Hollow tick with a clock | **Waiting for source.** The sender is off, unplugged or restarting. | Nothing, if the sender is meant to be off. The route comes back by itself when the sender is back on the network. |
| Tick with a warning triangle | **No audio arriving.** The sender is on the network but its audio does not reach this Mac. | Check cables and that both are on the audio network. Ask the tech lead if it stays. |
| Red cross | Error. Point at it to read why. | Ask the tech lead. |

Routes are remembered. After a reboot, a cable unplug or a sender restart, everything reconnects by itself. You do not need to set things up again each week.

## Sending to yourself

"This Mac" appears in the grid too. You can route this Mac's own sends back into its inputs, for example to record what the Mac is playing.

## Settings you may be asked about

**Number of channels.** Settings tab, or the menu bar icon under **Device Channels**. You choose outputs and inputs separately, from 1 to 256 each (64 and 64 by default). Changing it makes EtherAudio restart for a few seconds, and audio stops during that time. Some apps need to be closed and opened again to see the new size. Do not change it during a service.

**Receive buffer.** Settings tab, or the menu bar icon under **Receive Buffer**. Default 5 ms. Larger survives a busier network; smaller cuts delay. Changing it interrupts audio for a moment. If you hear clicks or dropouts on received audio, try a larger value.

**Delay that apps see.** EtherAudio tells apps how much delay it adds (with the default buffer: 6 ms on inputs, 3 ms on outputs, plus the app's own buffer), so they can line audio up with video. When lining up with video at a Dante device, also add that device's own latency setting.

## When something is wrong

- **Grid says "No network sources yet"**: this Mac is not on the audio network, or nothing is sending. Check the network cable.
- **Banner "EtherAudio is restarting"**: wait a few seconds.
- **Menu bar says "Audio device has not picked up the change"**: in the menu bar icon choose **Restart Core Audio…** (needs an administrator password; all apps lose audio for a few seconds).
- **The EtherAudio icon shows a warning**: open the menu to read what is wrong, or **View Log** for the tech lead.

## Words used here

- **Output**: a channel an app plays into on this Mac.
- **Input**: a channel an app records from on this Mac.
- **Send**: a named set of this Mac's outputs that others can receive.
- **Source**: something you can receive: a send from another EtherAudio Mac, a stream from a Dante or other AES67 device, or this Mac's own send.
- **Route**: one source channel connected to one input.
