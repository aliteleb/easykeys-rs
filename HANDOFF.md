# InputForge handoff

For the next agent picking up this project. Read this first, then `README.md`.

## The user and how to work with them

- **Replies:** always in Egyptian Arabic.
- **App text:** Modern Standard Arabic (فصحى) and right-to-left. Write English source strings with `@tr(...)` in `.slint` files and `tr()`/`trf!` in Rust.
- **Translations:** every new string goes into `lang/ar/LC_MESSAGES/inputforge.po`.
  - The file uses CRLF line endings.
  - Each `msgstr` starts with RLM (U+200F).
  - Check with `python scripts/check_tr.py`. It must report `0 missing`.
- **Testing:** never click on the user's desktop (no computer use).
  - Build and relaunch with `.\scripts\dev.ps1`. It builds a debug copy while InputForge keeps running, then swaps it in.
  - Then ask the user to test.
- **Long commands** (package build, about 8–9 min): run them in the background and keep the user informed. Never block silently.
- **Commits:** only when the user asks.
  - When the user says "ارفع X" or "انشر", that means the full release flow below.
  - Commit messages end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- **Taste:** the user wants polished UI. They care about hover effects, icons and clear wording, and assume the end user understands nothing technical.

## Release flow

1. Bump `version` in `Cargo.toml`.
2. Run `.\scripts\package.ps1` in the background. It runs `cargo build --release` and makes `dist\InputForge Setup.exe`.
3. Commit:
   - `git add -A`
   - `git commit -F <msg file>`
4. Push to both branches:
   - `git push origin HEAD:main`
   - `git push origin HEAD`

   The working branch is `slint-ui`, and `main` is kept equal to it.
5. Publish the release:

   ```
   gh release create vX.Y.Z "dist/InputForge Setup.exe#InputForge Setup.exe" --title "InputForge X.Y.Z" --notes-file <notes> --target main
   ```

6. Release notes are the English bullets, then a line with `---`, then the same bullets in Arabic (فصحى). The app's updater reads these releases.

## State at handoff

- **Last release:** v0.3.0, published right after this file was written, from branch `slint-ui` and also pushed to `main`.
- **What shipped in 0.3.0:**
  - **Tray icons per tool** (`src/ui/traytools.rs`):
    - Turn on with the "Icon next to the clock" toggle on each tool's card in the Tools page. It is saved in the `TrayTools` setting.
    - Icons are drawn from the SVG paths in `ui/icons.slint` with `resvg`.
    - Each icon has a fixed GUID (a hash of the tool id and the exe path), so Windows remembers its place.
    - Icons refresh every 1.5 s for toggle states and the taskbar's light or dark theme.
  - **Right-click tray menu** (`src/ui/traymenu.rs`): runs the tool at once, using `DwmFlush` instead of a 250 ms wait.
  - **Tool shortcuts as chips** on each tool card (`UseChip` in `ui/pages/tools.slint`):
    - A click opens the binding in its profile, via `profiles::edit_binding`.
    - The × removes it, via `profiles::remove_binding`.
  - **Double press:**
    - Recorded by pressing a key or mouse button twice within 350 ms (`profiles::captured`, `waiting`/`second` fields).
    - The "Double tap" button is gone.
    - Ctrl, Shift or Alt alone are always double (`must_double`).
    - The engine already handled doubles for any key (`src/engine/mod.rs`, `doubles`).
  - **Lock confirmation:** `Ui::ask_with` adds a title, an icon and an accent button. A faint lock shows on hovered profiles on the home page (`PItem` in `ui/pages/home.slint`).
- **Not yet tested on real hardware:**
  - Double press with the middle mouse button in a real app.
  - PlayStation light bar over Bluetooth.
  - Automatic restart of a controller the hiding driver isn't attached to, and its "plug it in again" card.
- **Remote support tool:** `support/` (its own crate) lets you run commands on a tester's PC. See `support/src/bin/support.rs` and `agent.rs`. `cloudflared.exe` goes in `support/bin/` and is not committed.

## Useful bits

- **Screenshots of pages:** `target\debug\inputforge.exe --shot <page> <out.png> ar|en`. It also works for `tray` and the stats bar. Check new UI with it before asking the user.
- **Data:** in `%LOCALAPPDATA%\InputForge`. Apps started from Claude's tools get a private LOCALAPPDATA, so `dev.ps1` launches through `explorer.exe`.
- **Logs:** the app's log opens from Settings → Open log.
