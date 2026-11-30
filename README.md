# RiftSwitch

Switch between your Riot accounts in one click. Windows only.

<p align="center"><img src="docs/screenshots/accounts.png" width="460" alt="RiftSwitch: saved accounts with nicknames, Riot IDs, regions, levels and Solo ranks"></p>

- **One click or one shortcut.** Press **Ctrl + Alt + A** anywhere, then **1-9** or **Enter**. You can also click an account in the window or the tray menu.
- **No passwords stored.** RiftSwitch keeps a copy of each account's "Stay signed in" session, encrypted with Windows DPAPI so only your Windows user can read it.
- **Sessions stay fresh.** While the Riot Client runs, the session it writes is copied back into the account automatically. Any new account you sign in to with "Stay signed in" is saved too.
- **Ranks at a glance.** Riot ID, region, level, and Solo/Flex rank, read from the League client while it's open on that account.
- **Nicknames, colors and notes** for each account.
- **Won't dodge for you.** Switching is blocked during ready check, champ select or a game.
- **Opens League** after switching (or just the Riot Client, if you turn that off).
- **Updates itself** from GitHub releases. Each download is checked against its SHA-256 hash.

## Use

1. Run `RiftSwitch.exe`. Nothing else to install (Windows 10 or 11).
2. If you're already signed in with "Stay signed in", that account is saved straight away.
3. **Add account** signs the Riot Client out. Sign in to your next account with **Stay signed in** ticked, and it's saved.
4. Switch with a click, or with **Ctrl + Alt + A**.

Don't use **Sign out** in the Riot Client: it ends that session on Riot's side, and you'd need to sign in to it again. If a session does expire, RiftSwitch tells you, and signing in once saves it again.

| | | |
|---|---|---|
| <img src="docs/screenshots/switching.png" width="280" alt="Switching to another account"> | <img src="docs/screenshots/edit.png" width="280" alt="Editing an account's nickname, color, note and tags"> | <img src="docs/screenshots/card-options.png" width="280" alt="Settings: switching, the app and what the account cards show"> |
| Click an account: RiftSwitch closes the Riot Client, swaps the session and opens League. | Give each account a nickname, color, note and tags. | Settings: switching, the app, and what the cards show (recent games, decay, penalties, streaks, LP). |

<p align="center"><img src="docs/screenshots/quick-switcher.png" width="460" alt="Quick switcher: three accounts with number keys and ranks"><br><sub>The quick switcher (Ctrl + Alt + A): press 1-9, or choose with the arrows and press Enter.</sub></p>

The accounts in these screenshots are made up.

## How it works

The Riot Client keeps a "Stay signed in" session in `%LOCALAPPDATA%\Riot Games\Riot Client\Data`. To switch, RiftSwitch:

1. asks the Riot Client to quit (closing League too)
2. saves the current account's latest session
3. puts the target account's saved session in place
4. starts the Riot Client with League

Saved data lives in `%APPDATA%\RiftSwitch`.

RiftSwitch only uses the Riot Client's and League client's own local APIs on `127.0.0.1` to read sign-in state, game phase and ranks. It doesn't touch the game, and it isn't affiliated with Riot Games.

## Release

```powershell
.\release.ps1 1.1.0 "What changed"
```

This sets the version, commits, tags and pushes. GitHub Actions then builds `RiftSwitch.exe` and its `.sha256` and publishes the release.

## Development

Rust, drawn with Direct2D (no web view, no .NET). Saved data is the same as the 1.x (C#) versions wrote.

- `cargo test` runs the tests that need nothing else.
- `cargo test switching_end_to_end -- --ignored` runs the full capture, add and switch flow against a fake
  Riot Client in a temp folder. It needs a signed-in Windows session (DPAPI).
- `RS_SNAP=<folder> cargo test snapshots -- --ignored` draws every screen into PNG files.
- A test copy of the app: set `RIFTSWITCH_DATA` to a scratch folder. It then never touches the real Riot Client,
  shortcut or Start menu. `RIFTSWITCH_RIOT_DIR` and `RIFTSWITCH_RIOT_EXE` point it at a fake client.
