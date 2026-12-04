# C# behaviour the Rust port follows

Condensed from the C# source (D:\Ali\Desktop Apps\EasyKeys\EasyKeys). Values here
are what the port must match.

## Mic
- Devices: default capture endpoint for Console, Multimedia, Communications
  (dedup by id); mute control falls back to every active capture device.
  Meters and RGB use the defaults only.
- Muted = every device muted (none = not muted for control, muted for RGB).
- Set: write all, sleep 50 ms, verify, 2 tries. Toggle flips the locked state.
- Lock (`LockMicState`, default true): restores EasyKeys' state when another
  app changes it (C#: endpoint callback + 1 s poll).

## Overlays (all on the primary work area, topmost, click-through)
Positions (`IndicatorPosition`, default "Top Right"): Top/Middle/Bottom ×
Left/Center/Right (no "Middle Center"). Margin 15. Stack: mic slot 0, app status
slot 1, offset = slot × (own height + 8), downward for Top/Middle, upward for Bottom.
- Mic indicator (`ShowMicOverlay`): 44 px circle, bg #AA1a1a2e, 2 px border;
  muted: icon #FF5555, border #88FF5555, red slash (5,5)-(31,31) 2.5 px;
  on: icon #55FF55, border #8855FF55. 16 px mic icon. 7 voice bars (3 px, gap 2,
  36×14 area at bottom +4) colors #88/#AA/#DD/#FF/#DD/#AA/#88 55FF55.
  33 ms tick; n = min(1, sqrt(max(0, peak-0.004)*6)); display = n>d ? n : d*.72+n*.28;
  hist shift ×0.88; bar h = 2 + hist*12; wave opacity (on && d>.008) ? min(1,.25+d*1.5) : 0.
- App status (`ShowAppStatus`): 36 px circle, shield-account icon, green running /
  red paused.
- Toast (`ShowMicToast`, default true): top-right of work area, 20 px inset,
  radius 10, padding 16×10, min width 180, bg #DD1a1a2e, border #5555aaff,
  "Mic Muted" (#FF5555 icon) / "Mic Active" (#55FF55), Segoe UI 14 semibold white.
  Fade in 150 ms + slide from -30 px 200 ms, stay 800 ms, fade/slide out 200 ms.
- Screen border (`ShowMicScreenBorder`): every monitor, 1 px #55FF55 edges, only
  while the mic is on; opacity 0.2 + d*0.65 (d smoothed .78/.22).
- Re-assert topmost on foreground change and every 5 s.

Mic icon path: M12,2A3,3 0 0,1 15,5V11A3,3 0 0,1 12,14A3,3 0 0,1 9,11V5A3,3 0 0,1 12,2M19,11C19,14.53 16.39,17.44 13,17.93V21H11V17.93C7.61,17.44 5,14.53 5,11H7A5,5 0 0,0 12,16A5,5 0 0,0 17,11H19Z
Shield-account path: M12,1L3,5V11C3,16.55 6.84,21.74 12,23C17.16,21.74 21,16.55 21,11V5L12,1M12,5A3,3 0 0,1 15,8A3,3 0 0,1 12,11A3,3 0 0,1 9,8A3,3 0 0,1 12,5M17.13,17C15.92,18.85 14.11,20.24 12,20.92C9.89,20.24 8.08,18.85 6.87,17C6.53,16.5 6.24,16 6,15.47C6,13.82 8.71,12.47 12,12.47C15.29,12.47 18,13.79 18,15.47C17.76,16 17.47,16.5 17.13,17Z

## Mic RGB sync (`MicRgbSync`) — MSI Mystic Light 185
HID path containing vid_1462 whose GetFeature(0x52, 185 bytes) works. Zones at
{1,11,21,31,42,64,74,84,94,104,114,124,134,144,154,164,174}: [o]=effect(1 static),
[o+1..3]=rgb, [o+4]=(old&0x80)|(brightness<<2)|speed, [o+5..7]=rgb, [o+8]|=0x80;
[184]=0 (don't save). 25 ms frames; muted → (255,0,0); on → target=sqrt(clamp(peak*1.6)),
level += (t-l)*(t>l ? .75 : .12), g = (25 + level*230) & !3. Resend on change or
every 2 s; refresh mics every 2 s. On stop write the original packet back.

## Startup task
Task "Easy Keys" in `\`: logon trigger for the user, interactive token, run level
highest when `RunAsadministrator`, action `<exe> --startup` (working dir = exe dir),
no time limit, battery flags off, multiple instances ignore new. Delete when off.
Also delete legacy `%Startup%\ Easy Keys.lnk` (leading space).
`RunAsadministrator` on and not elevated → relaunch with runas.

## Hardware
HardwareMaps entry: VID, PID (decimal), UsagePage "FF00"/"RAW_MOUSE", ReportID
(-1 any), ByteIndex (incl. report id), BitMask, PressedState (default BitMask),
ReportPrefix[], KeyName, optional LogitechFeatureId (0x8110), LogitechDeviceIndex,
InputKind "RawMouse", RawButton 4/5.
Match: report id, then spy map (Logitech 0x8110 event: [0]=0x11,[1]=devIdx,
[2]=featIdx,[3]=0, bitmap [4]<<8|[5]) or prefix; legacy 046D ReportID 0x11 without
prefix: C53F needs 11 01 08 00 00, C07E needs 11 FF 0F 10.
down = (data[ByteIndex] & BitMask) == (PressedState & BitMask); edge-detect per KeyName.
Raw Input mouse (RIDEV_INPUTSINK): button 4/5 flags 0x40/0x80, 0x100/0x200; a
RawMouse map with VID/PID + RawButton emits its KeyName, else XButton1/2. With raw
attached, the LL hook blocks XButtons when bound or when any RawMouse map uses that
button (and lets raw input drive them).

Logitech HID++ 2.0 (VID 046D, page FF00): request [0x10 (7-byte out) | 0x11 (20)],
devIdx (0xFF wired, 1..6 receiver), featIdx, fn<<4|0x0C, params. Replies matched on
same transport; error when [2]=0x8F/0xFF. Root getFeature(fn0, [hi,lo]) → [4] index.
0x8110 spy: fn0 count (1..16), fn1 start (ack), fn2 stop. 0x8100 onboard profiles:
fn2 getMode (1 onboard, 2 host), fn1 setMode, fn11 getDpiIndex, fn12 setDpiIndex.
0x2201 DPI: fn0 sensors (=1), fn1 list ([0]→ BE16 from [5], 0-terminated, v>0xE000 = step),
fn2 get ([0] → [5]<<8|[6]), fn3 set ([0,hi,lo]). 0x8060 rate fn1 get, fn2 set.
Host mode: save mode/dpi/stage/rate, setMode(2), setDpi(original), restore rate,
verify; on exit restore mode + DPI stage, stop spy. Maintain every 3 s.
Wait 350 ms per reply, requests serialized.

GM-226 (30FA:1201): FF00 input report 6: [1]=F8 (Top Button 1) / F6 (Top Button 2),
down = ([2]&0x80)==0. Control on FF01 (feature len 8), feature report 7, 3 ms after
each write. Status GetFeature(7): len 8, (s[6]&0x0C)==0. ReadSettings(addr,count):
for i: 07 18 03 i addr 00 00 count-1; 07 18 00 00 addr 00 00 00; for i: 07 18 05 i addr
00 00 count-1 then GetFeature → [1]; finally 07 18 00 00 00 00 00 00.
Buttons addr 8 count 8 must be 21 22 23 24 25 35 xx 26. Disable top buttons:
07 10 08 00.. and 07 10 06 00..; restore 07 10 btn (orig[btn-1]&0x1F).
DPI/lighting need addr 16 count 16: s[3..8]=20 08 48 CD F2, s[9]=3F.
DPI stages {800,1600,2400,3200,4800,7200}: 07 09 stage 48 3F 00 00 00.
Lighting mode 0..5 cycle slow→fast, 6 steady, 7 off: 07 13 7F (10+mode) 00 00 00 00.
HardwareDpiSettings [{VID,PID,DeviceIndex,DPI}], HardwareLightingSettings {VID,PID,Mode}
(array in C# docs; the user's file has a single object).

## UI and data rules (from the C# pages)
- Nav: Home, Profiles, Macros, Mouse Control (Hardware), Settings, About.
- Close hides to tray; tray tooltip "Easy Keys - [Profile]"; Exit from tray.
- Profiles order: System, Desktop, then user profiles (data order). Title-detection
  profiles show Name as title; Location ones show exe name.
- New profile: from running apps (visible titled windows, not SystemApps /
  SystemSettings / EasyKeys) or browse .exe. Detect by "App Name" (Location,
  name = process name) or "App Title" (Title, name = window title). Fields:
  {Name, Group:"", Default:"False", AppLocation, AppName (= Name), Image:"", Icon:"",
  DetectionMethod, Color:"#RRGGBB" (default #00CC00), Configurations:[]}.
  Duplicate = same Name and same AppLocation.
- 48 profile colors: #FFCCCC #FFCCFF #CCFFCC #FFFFCC #CCCCFF #CCFFFF #FF9999 #FF99FF #99FF99 #FFFF99 #9999FF #99FFFF
  #FF0000 #FF00FF #00FF00 #FFFF00 #0000FF #00FFFF #CC0000 #CC00CC #00CC00 #CCCC00 #0000CC #00CCCC
  #FF0077 #FF7777 #77FF00 #77FF77 #0077FF #77FFFF #FF7700 #FF77FF #00FF77 #FFFF77 #7700FF #7777FF
  #990000 #990099 #009900 #999900 #000099 #009999 #770000 #770077 #007700 #777700 #000077 #007777
- Binding: record up to 4 keys (end when all released, at 4, or on a wheel notch);
  target = macro (Group != BuiltIn and Profile == ""), key (incl. Left/Right/Middle
  Click → Mouse LButton/RButton/MButton), or command (macros with Profile == this
  profile, then BuiltIn macros, grouped by Category). A set already bound in System
  is refused; same set in this profile is replaced. Hardware buttons (HardwareMaps
  KeyName) can be bound as {Device:"Mouse", Key:KeyName}. Mouse picture with
  LButton/RButton/MButton/XButton1/XButton2 drop targets.
- Macro: {Name, Type, Group:"", Category, Desc:"", Color:"", Profile, OnPress,
  WhileHolding, OnRelease, RepeatTimes:1}. Types NoRepeat, Repeat (default),
  Toggle, Advanced, RepeatTimes. BuiltIn macros can't be edited/deleted. Deleting
  a macro removes its bindings everywhere; renaming updates them.
- Macro editor: sections On press / While holding / On release (Advanced only show
  all three). Record keys (keyboard blocked from apps, mouse passes, XButtons and
  movement not recorded, Sleep inserted between events), add Delay (Sleep; 25;),
  Mouse movement (MouseMovement; By; 0, 0;), Launch app (LaunchApp; path; args;),
  Mute mic (MuteMic; ;). "Use standard delays [25] ms" collapses sleeps and pairs
  Down/Up into one chip; saving with it on writes every Sleep as the standard value.
  Wheel lines: "Mouse; Wheel; Up|Down;".
- Settings groups: General (AutoHideSideMenu, ShowAppBorders, StartEasyKeysOnSystemStartup,
  RunAsadministrator), Microphone (LockMicState, MicRgbSync), Indicators
  (ShowMicOverlay, ShowMicScreenBorder, ShowMicToast, ShowAppStatus, IndicatorPosition).
- About: v0.9.1 (C#), "Copyright © 2022 Ali Teleb".
