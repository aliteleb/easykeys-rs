# InputForge

Remap keys and mouse buttons, run macros, and switch profiles automatically by the app in front — on Windows.

InputForge is a small, fast tray app written in Rust with a [Slint](https://slint.dev) interface. It is a rewrite of the original C# InputForge and reads and writes the same `data.db`, so your profiles, bindings and macros carry over.

- **Profiles per app** — a profile turns on by itself when its program (or window title) comes to the front.
- **Remap anything** — a key or mouse button (or several held together) becomes another key, a mouse button, or a macro.
- **Macros** — record or build step lists: keys, clicks, wheel, mouse moves, delays, launching apps, muting the mic.
- **Built-in commands** — about 90 ready-made commands (Alt + Tab, task view, snap windows, copy / paste, media keys, mute mic…).
- **Extra mouse buttons** — reads the extra buttons of Logitech (G305, G502, G502 X, MX…), Redragon, XTRIKE ME and unbranded mice, straight from the device.
- **Microphone tools** — a global mute key, an on-screen indicator that glows while you talk, a screen-edge glow, notifications, and MSI Mystic Light sync.
- **Volume mixer** — the volume and mute of every app and sound device in a panel by the clock. Drag an app onto another device to play it there, or play it on several at once, kept together and each with its own volume. Turn a quiet one up to 300%, or let it keep an even level by itself: loud parts come down, quiet ones go up. The wheel over its icon changes the volume.
- **Recorder** — one shortcut starts and stops a recording of the sound, or of the screen with its sound in one MP4 file. It can also keep the last 1 to 30 minutes in memory and save them when you ask. The result is copied right away, and a list lets you play, copy, cut, rename and clear recordings.
- **Whiteboard** — an endless board in a small window: pens, shapes, lines that stay fastened, sticky notes, text, tables, charts and pictures, with ready templates and your latest designs beside it. Saved when you press Save; exports as PNG, JPG, PDF or a board file.
- **Who's using this file?** — when Windows won't delete or move a file, a folder or a disk, it names the programs that keep it, without opening any of them. Right-click it, or press the shortcut while it's selected. (On Windows 11 the line is in the main menu when Windows is in developer mode, and otherwise under "Show more options": InputForge isn't signed.) Programs are asked to close first (so they can offer to save); the file can go to the Recycle Bin or move by itself the moment it's free.
- **Light** — one ~40 MB exe, no runtime to install, starts in the tray.

---

## Contents

- [Install](#install)
- [Getting started](#getting-started)
- [Profiles](#profiles)
- [Bindings](#bindings)
- [Macros](#macros)
  - [Macro types](#macro-types)
  - [A key that stays down until the next press](#a-key-that-stays-down-until-the-next-press)
  - [Advanced macros and buttons pressed while holding](#advanced-macros-and-buttons-pressed-while-holding)
  - [The step editor](#the-step-editor)
  - [Keyboard shortcuts in the editor](#keyboard-shortcuts-in-the-editor)
  - [Built-in commands](#built-in-commands)
- [Mouse buttons and hardware](#mouse-buttons-and-hardware)
- [Microphone](#microphone)
- [Settings](#settings)
- [Pausing](#pausing)
- [Where your data lives](#where-your-data-lives)
- [Uninstall](#uninstall)
- [Troubleshooting](#troubleshooting)
- [Building from source](#building-from-source)
- [Project layout](#project-layout)
- [How it works](#how-it-works)

---

## Install

1. Download **`InputForge Setup.exe`** from the [latest release](../../releases/latest).
2. Run it and press **Install**.
   - It installs for your Windows user only, in `%LOCALAPPDATA%\Programs\InputForge` (no administrator rights needed). **Change** picks another folder; it has to be one you can write to, because InputForge keeps its settings next to itself.
   - It adds InputForge to the Start menu and, if you leave the box ticked, to the desktop.
3. Press **Open InputForge**. It lives in the tray next to the clock.

Running a newer setup over an installed copy offers **Update**; the same version offers **Reinstall**. Your profiles and macros always stay.

> Windows SmartScreen may warn about an unknown publisher, because the exe isn't code-signed. Choose **More info → Run anyway**.

## Getting started

1. Open InputForge from the tray icon.
2. **Home** shows the active profile. Out of the box there are two built-in profiles:
   - **System** — bindings that work everywhere, in every app.
   - **Desktop** — what's active when no app-specific profile matches.
3. Open a profile and press **Add binding**: press the key or button to remap, then choose what it does.
4. Done. The binding works right away; there is nothing to save or restart.

## Profiles

A profile is a set of bindings. InputForge watches the window in front and switches to the profile that matches it:

| Detection | Matches |
|---|---|
| **App** | the program's full path (for example `C:\Games\game.exe`) |
| **Window title** | the window title |

- **System** bindings always apply, under whichever profile is active.
- When nothing matches, **Desktop** is used. Desktop is also used while InputForge's own window is in front, so you can try your bindings while editing them.
- You can **pin** a profile by hand from Home; it stays active until you unpin it.
- **Window border for profiles** (Settings) outlines the app in front when it has its own profile.

## Bindings

A binding maps an input to an action.

- **Input** — one key or mouse button, or several held together (a combo such as `Left Ctrl + Mouse 4`). Mouse buttons include left, right, middle, side buttons 4 and 5, wheel up / down / left / right, and any extra buttons InputForge has learned (see [Mouse buttons and hardware](#mouse-buttons-and-hardware)).
- **Action** — another key or mouse button, a macro of yours, or a built-in command.

While a key is held it keeps the action it started with, even if the profile changes underneath it, so nothing gets stuck.

## Macros

### Macro types

| Type | Runs |
|---|---|
| **Once** | its steps once per press |
| **Times** | its steps N times per press |
| **Repeat** | its steps in a loop while the trigger is held |
| **Toggle** | a press turns it on, the next press turns it off: separate steps for the **first press** and the **second press**, and steps **repeated while on** |
| **Advanced** | separate steps **on press**, **while holding** (looped), and **on release** |

Steps can be: a key or mouse button (press, or down and up separately), a wheel notch, a mouse move (by an offset or to a screen point), a delay, opening an app or file (with arguments), and muting the microphone.

### A key that stays down until the next press

For push-to-talk, crouch or aim without keeping a finger on the button: make a **Toggle** macro, click **A key that stays down** in **FIRST PRESS** and pick the key. It goes down with the first press of the trigger and up with the second. It's also let go when you leave the app the profile is for, pause InputForge or close it.

### Advanced macros and buttons pressed while holding

In an Advanced macro, the **WHILE HOLDING** section has **A button pressed while holding**. Pick any key or mouse button (the wheel included) and you get a new section, for example **WHILE HOLDING · WHEEL UP**. While the macro's trigger is held, that button runs those steps instead of doing what it normally does; let go of the trigger and it's back to normal. Remove a section with its **×**.

Example — the built-in **Alt + Tab (Wheel)**: hold the button to open the app switcher, scroll to move between apps, let go to switch.

```text
ON PRESS                    Left Alt down, Tab
WHILE HOLDING · WHEEL UP    Shift + Tab
WHILE HOLDING · WHEEL DOWN  Tab
ON RELEASE                  Left Alt up
```

### The step editor

- **Standard delays** (on by default, 25 ms) puts the same delay between every step and hides those delays, so you only see the keys. A delay you add by hand while they're on is kept as its own exception.
- **Down / Up** (off by default) shows a key's down and up as two steps. When it's off, a press shows as one step, and a key held while others are pressed shows as one shortcut, such as **Left Ctrl + Left Shift + T**. If a key stays down to the end of a section (released in another section), it shows with a small down arrow.
- **List / Grid** — a timeline or compact chips. Grid is the default; in it, a small arrow under a chip means *down* and over it means *up*.
- Every macro opens with these defaults (Grid, standard delays at 25 ms, Down / Up off); changing them doesn't carry over to the next macro.
- **Record** records keys and clicks into the section you're in. Clicking **Stop recording** isn't recorded.
- **+ Add step** adds a key, delay, mouse move, wheel notch, app, or mic mute. Delays and mouse moves are edited right on the step (the arrow keys and the wheel change the numbers).
- Select steps with a click, **Ctrl + click**, **Shift + click**, or by dragging a box across them. Drag a step to move it. Right-click for **Delete**, **Move** and **Select all**.

### Keyboard shortcuts in the editor

Click a step (or an empty spot in a section) first. They work with any keyboard language.

| Keys | Does |
|---|---|
| Click / Ctrl + click | select one step / add or remove a step |
| Shift + click / Ctrl + Shift + click | select a range / add a range |
| Ctrl + A | select every step in the section |
| Esc | clear the selection |
| Delete | delete the selected steps |
| Ctrl + C / Ctrl + X / Ctrl + V | copy / cut / paste steps (also between macros) |
| Ctrl + D | duplicate the selection |
| Ctrl + Z / Ctrl + Y (or Ctrl + Shift + Z) | undo / redo |

### Built-in commands

Built-in commands can't be edited or deleted; they're kept up to date with each version. Turn on **Show commands** on the Macros page to see them, or pick them under **BUILT-IN** when choosing a binding's action.

| Group | Commands |
|---|---|
| Windows | Alt + Tab, Alt + Tab (Wheel), Alt + Esc, Start + Tab (task view), Windows + D, Start menu, Lock PC, File Explorer, Run, Settings, Search, Notifications, Quick settings, Clipboard history, Emoji panel, Task Manager, Switch language, Project screen, Game Bar, Screenshot, Snip screen, Record clip, Magnifier zoom in / out |
| Window | Close window, Minimize all, Maximize, Minimize, Snap left / right, Move to next monitor, Full screen |
| Desktops | New, next, previous and close virtual desktop |
| Editing | Copy, Cut, Paste, Paste plain text, Undo, Redo, Select all, Save, Find, Print, Delete word, Rename, Refresh, Enter, Escape |
| Browser | New tab, Close tab, Reopen closed tab, Next / previous tab, Back, Forward, New window, Incognito window, Address bar, Zoom in / out / reset, Downloads, History |
| Audio | Volume up / down, Mute sound, Play / pause, Next / previous track, Stop |
| Microphone | Mute mic |
| Mouse | Double click, Triple click, Middle click, Right click, Auto clicker, Hold left click, Scroll up / down |
| Apps | Calculator, Notepad, Command Prompt, PowerShell, Paint, Control Panel, Sound / Display / Bluetooth settings |

## Mouse buttons and hardware

Windows only reports five mouse buttons. Many mice have more, and some send keyboard keys instead. InputForge reads them from the device itself.

The **Mouse** page lists your mice. **Learn a button** listens to every mouse at once; press the extra button and InputForge works out how it arrives:

| How | Mice |
|---|---|
| Logitech HID++ (diverted controls) | G502, G502 X, MX series and most newer Logitech mice, over the receiver or Bluetooth |
| Logitech HID++ (button spy) | older gaming mice such as G305 and G402 |
| Keys sent by the mouse | Redragon and many unbranded mice whose buttons type keys |
| Raw button / wheel tilt | side buttons 4 and 5 and tilt left / right, told apart per mouse |
| Vendor HID reports | other mice (XTRIKE ME GM-226 and unknown brands), detected from changing report bytes |

Left and right clicks are ignored while learning. The button gets a suggested name you can change (double-click a learned button to rename it). Learned buttons appear in the binding picker like any other button.

Where supported, the Mouse page also sets **DPI** (Logitech, XTRIKE ME GM-226) and **lighting** (GM-226).

## Microphone

Bind **Mute mic** to any key or button to mute and unmute every microphone at once.

- **Lock the microphone state** (on by default) keeps it the way you set it if another app changes it.
- **Microphone indicator** — a small badge that shows the mute state and glows while you talk.
- **Screen border while talking** — a thin glow around the screen edges that follows your voice.
- **Mute notification** — a short notice on mute / unmute, with a sound (you can pick your own sound file).
- **Mic light on the motherboard** — MSI Mystic Light turns red while muted and pulses green with your voice.
- **Move badges with the mouse** — drag the badges anywhere; when it's off, clicks go through them. The position picker in Settings places them at a corner or edge.

## Settings

| Setting | What it does |
|---|---|
| Start with Windows | starts InputForge in the tray when you sign in (a scheduled task) |
| Run as administrator | needed for bindings to work while an app that runs as administrator is in front |
| Lock the microphone state | see [Microphone](#microphone) |
| Mic light on the motherboard | MSI Mystic Light sync |
| Microphone indicator / Screen border / Mute notification | see [Microphone](#microphone) |
| Paused indicator | a badge on screen while InputForge is paused |
| Move badges with the mouse | drag the on-screen badges (off by default) |
| Window border for profiles | outlines the app in front when it has its own profile |
| Theme | Hub or Neon |

## Pausing

Press **Insert** (or use the tray menu) to pause InputForge: every key and button goes back to normal until you press it again. Anything InputForge was holding down is released when it pauses.

## Where your data lives

Everything is in **`data.db`**, next to `inputforge.exe` (in `%LOCALAPPDATA%\Programs\InputForge` for a normal install). It's the same encrypted format as the C# version, so you can copy a `data.db` between the two.

- To move your setup to another PC, copy `data.db` into the new install folder while InputForge is closed.
- A `data.db` that can't be read is set aside as `data.db.invalid.<time>` and InputForge starts fresh; nothing is overwritten silently.
- Fields this version doesn't know about are kept when it saves.
- `inputforge.log` in the same folder records warnings, for troubleshooting.

## Uninstall

**Windows Settings → Apps → Installed apps → InputForge → Uninstall.** InputForge closes, turns off starting with Windows, and removes its shortcuts and files. Tick **Also delete my profiles, macros and settings** to remove `data.db` too; otherwise it stays for next time.

## Troubleshooting

| Problem | Try |
|---|---|
| Bindings don't work in one app | that app probably runs as administrator: turn on **Run as administrator** |
| An extra mouse button isn't found | close the mouse's own software (Logitech G HUB, Options+) while learning, then try **Listen again** |
| Everything stopped responding | check whether InputForge is paused (Insert, or the tray icon) |
| The wrong profile is active | check the profile's detection (app path or window title), or unpin a pinned profile on Home |
| Setup says the folder isn't writable | pick a folder in your user profile; Program Files can't be written without administrator rights |

## Building from source

Requirements: Windows 10/11, [Rust](https://rustup.rs) (stable, MSVC toolchain), and the Visual Studio C++ build tools.

```powershell
# Development: fast rebuilds (about 15–30 s after the first build), runs the new build
.\scripts\dev.ps1

# Release: optimized build and dist\InputForge Setup.exe
.\scripts\package.ps1

# Tests
cargo test
```

- **Dev profile** — our code unoptimized and incremental, libraries optimized once, `rust-lld` as the linker (`.cargo/config.toml`). `dev.ps1` builds while InputForge keeps running, then closes the running copy (and an installed one) and starts `target\debug\inputforge.dev.exe`, which keeps its own `data.db` in `target\debug` (copied from the installed one the first time).
- **Pages in development** — `dev.ps1` has the app read `ui/*.slint` when it starts (Slint's live preview) in place of building them in, so a change takes seconds. `-Full` builds them in, as a release does; `-BuildOnly` leaves the running copy alone; `-NoBuild` runs what was built last. It waits for a recording to end before it swaps copies.
- **Release profile** — thin LTO, one codegen unit, stripped, `panic = "abort"`.
- **The setup** is the app itself: an exe whose name contains "setup" (or run with `--setup`) shows the install window; the installed exe run with `--remove` shows the uninstall window.

Diagnostics flags: `--hid` lists HID collections; `--decrypt <file>` prints a `data.db` as JSON.

## Project layout

```text
src/
  main.rs            start-up: setup / uninstall, single instance, elevation, tray
  setup.rs           install, update and uninstall (its own window, ui/setup.slint)
  app.rs             active profile: follows the window in front, pinning
  api.rs             every change to data.db goes through here (rules in one place)
  data/              data.db: encryption (C#-compatible), schema, typed model, built-in commands
  engine/            low-level keyboard and mouse hooks, bindings, combos, macro runner, input injection
  hardware/          extra mouse buttons: Raw Input, Logitech HID++, HID reports, GM-226, MSI RGB
  mixer/             volumes, moving apps between devices, one app on several, past 100% and the automatic level
  recorder/          sound and screen recording, the last minutes in memory, the recordings folder
  board/             the whiteboard: items, drawing, templates, charts, its files (its window is in ui/board)
  locks/             who uses a file: the search, closing programs, Windows' folders and their right-click menu
  overlay/           on-screen badges, screen border, notifications
  mic.rs             microphone mute, lock and level meter
  startup.rs         start with Windows (scheduled task), elevation
  ui/                the window: pages' logic (profiles, macros, mouse, settings)
ui/                  Slint markup: app.slint, pages/, widgets, theme, icons, setup window
menu/                the small DLL behind the line in Windows 11's own right-click menu (build.rs builds it)
assets/app/          icon, manifest, resources
scripts/             dev.ps1, package.ps1
docs/                C# behaviour the port matches
```

## How it works

- **Hooks.** A low-level keyboard hook and mouse hook see every input first. The engine looks up the active bindings (System plus the active profile), blocks inputs it handles, and sends the result through `SendInput`. Its own injected input is ignored, so remaps never loop.
- **Macros** run on their own threads, one per bound macro, so a long or looping macro never delays remaps or other macros. Releasing a trigger, switching profiles or pausing winds macros down the way a release would, so nothing stays held.
- **Profiles** follow the foreground window (debounced), matched by program path or title.
- **Extra mouse buttons** come from Raw Input (to tell mice apart) and from the devices' vendor HID interfaces; the hook then leaves those buttons to that path.
- **Data** is one JSON document kept as a `serde_json::Value`, so unknown fields survive; it's encrypted like the C# version and written atomically (write beside, then swap in).
- **UI** is Slint on winit; the window opens fast and the app spends its time in the tray.
