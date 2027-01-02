# T3 Tracker

[![Downloads](https://img.shields.io/github/downloads/GavoTrav/t3-tracker/total)](https://github.com/GavoTrav/t3-tracker/releases/latest)

A small Windows tray panel showing your open and working [T3 Code](https://github.com/pingdotgg/t3code)
threads, and the project each one is on. Click the icon by the clock to look. It never sends notifications.

| All sections expanded | Working collapsed |
| --- | --- |
| ![Working, Done and Other with example threads](screenshot.png) | ![Working collapsed to show finished threads and requests](screenshot-folded.png) |

*Both screenshots use fictional projects and threads from demo mode.*

## Install

You need 64-bit Windows 10 or 11, with T3 Code installed and open on the same PC.

1. Download `T3Tracker.exe` from [Releases](../../releases/latest) and put it in a folder you'll keep it in.
2. Run it. There is nothing to install and no admin rights are needed.
3. To have it start with Windows, right-click the three-bars icon and tick **Start with Windows**.

The app isn't code-signed, so Windows may warn you the first time. Choose **More info**, then **Run anyway**.
If you can't see the icon, look behind the `^` arrow on the taskbar.

To remove it, untick **Start with Windows**, quit, and delete the exe. Its settings are in
`%LOCALAPPDATA%\T3 Tracker`.

## Using it

- **Click the icon** to open or close the panel. Clicking elsewhere or pressing Esc also closes it.
- **Pin** (top right) keeps it open and on top while you work.
- **Drag the top** to move it. It stays where you put it. Double-click the top to send it back to the corner.
- **Click a thread card** to open that conversation in T3 Code.
- **Right-click a card or the tray icon** and choose **Display** to put Working at the top or bottom, toggle dividers, show the longest-running threads first, or turn off priority for recent finishes. Display settings persist across restarts.
- **Click a section heading** to collapse or expand Working, Done, or Other. Other holds threads needing a reply, failed or stopped runs, and threads that have not started. Empty sections stay hidden.

It lists every thread that isn't settled, archived or snoozed: whether it is working, waiting, needs you,
failed, stopped or done, what it is doing now, and how many of its helpers (subagents) have finished.

Project names come from the folders you've added to T3 Code. If one of them only holds other projects
(a `Games` folder, say), the project inside it is worked out from the thread's title and the files it
touches. That is a guess, so it can be wrong.

## Privacy

It reads T3 Code's local database (`%USERPROFILE%\.t3\userdata\statev2.sqlite`, or under `T3CODE_HOME`)
read-only, and only while the panel is open. To check that T3 Code is running, it connects to T3 Code's own
port on your PC. It sends nothing over the internet.

Threads that only exist in T3 Code on another machine, or inside WSL, aren't shown. The database layout is
internal to T3 Code, so a T3 Code update could need a matching update here.

## Change it

Install [Rust](https://rustup.rs) with the Visual Studio C++ build tools, then run `build.ps1`.
The exe ends up in `release`.

| File | What it does |
|---|---|
| `src/threads.rs` | Reads T3 Code and works out each thread's state and project |
| `src/draw.rs` | Colours, sizes and layout |
| `src/main.rs` | The window, tray icon, pin and dragging |
| `src/settings.rs` | Remembered settings and starting with Windows |

`T3Tracker.exe --demo` opens it with made-up threads, which is handy for trying out changes and taking
pictures. `cargo test` runs the tests.

## Licence

[MIT](LICENSE). This is an unofficial tool, not made or endorsed by the T3 Code team.
