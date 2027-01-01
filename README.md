<div align="center">
<img src="crates/engine/art/icon.png" width="112" alt="">

# MachineCove

**Turns folders of Windows games you already have into proper Steam library entries.**<br>
Made for SteamOS and the couch. Works on other Linux desktops too.

[Install](#install) · [First start](#first-start) · [How I use it](#how-i-use-it) · [If something goes wrong](#if-something-goes-wrong)

<img src="docs/pictures/games.png" width="820" alt="New games wait above the waterline, games in Steam sit below it">
</div>

Steam can start any Windows game through Proton, but adding one by hand means finding the right `.exe`, typing a
title, choosing a Proton version and hunting for artwork. With a controller, that is no fun at all.

Point MachineCove at the folder that holds your games and it does those steps for all of them:

- **Finds the right program.** It looks past uninstallers, crash handlers and config tools, and asks when it is not
  sure.
- **Sets title, pictures and Proton version.** Cover, banner, logo and icon come from Steam's store, from the game
  itself, or from SteamGridDB with your own key. You can also choose the cover. What nobody has gets painted.
- **Installs games from GOG.** Copy GOG's offline installer into your folder, and MachineCove unpacks the game and its DLC.
- **Needs only a controller.** You can add games straight from Gaming Mode.
- **Backs up saves.** Press Y on a game to back up its saves or to go back to an earlier backup.
- **Is careful with Steam's files.** You see every change first, a backup is made, and the last change can be taken
  back.

## What it is for, and what it is not

The goal is simple: a game you copied to your machine should be as easy to start as one you installed from Steam.

- It never changes, moves or deletes your games. It touches their saves only when you restore a save backup, and it
  makes a copy of the present ones first.
- It never runs an installer. It deletes one only if you turn that on, and only after it has checked the game.
- It leaves shortcuts you made yourself alone, unless you ask it to manage one.
- It does not download games, and has nothing to do with DRM or licence checks. It is for games you already have.
- It handles Windows games with an `.exe`. Emulators, emulated games and recompiled ports are skipped, because other
  tools do those well.

## Install

You need 64-bit Linux (Intel or AMD) with Steam installed and signed in once. On a Steam Machine or Steam Deck, first
go to Desktop Mode: Steam button → Power → Switch to Desktop.

### The easy way

1. Download **[Install-MachineCove.desktop](https://github.com/Daelso/machinecove/releases/latest/download/Install-MachineCove.desktop)**.
2. Double-click it, and confirm that you want to run it.

That is all. MachineCove opens, and is in the start menu under Games. No password is needed, because everything goes
into your home folder. If your browser saved the file as `.desktop.download`, remove the `.download` first.

The same from a terminal:

```sh
curl -fsSL https://github.com/Daelso/machinecove/releases/latest/download/install.sh | sh
```

### Other ways

| | How | Updates |
|---|---|---|
| **AppImage** | Download the `.AppImage` from the [latest release](https://github.com/Daelso/machinecove/releases/latest), allow it to run (Properties → Permissions), double-click it | From MachineCove's menu |
| **Flatpak** | `flatpak install --user https://daelso.github.io/machinecove/machinecove.flatpakref` | With your other Flatpaks, or from MachineCove's menu |

All of them use the same settings, so you can change from one to another. If MachineCove is in your Steam library,
take the old entry out and add the new one from the menu.

The Flatpak is **not sandboxed**. MachineCove has to close Steam, start it again and see whether a game is running,
and a sandbox prevents exactly that. It comes from its own signed repository, not from Flathub.

### Remove it

```sh
curl -fsSL https://github.com/Daelso/machinecove/releases/latest/download/install.sh | sh -s -- --remove
```

Your games stay in Steam. To take those out as well, do that in MachineCove first: press **Y** on a game. Settings and
backups, also those of your saves, stay in `~/.local/share/machinecove` until you delete that folder.

## First start

A short introduction takes you through the setup:

<img src="docs/pictures/introduction.png" width="620" alt="The introduction asks for your games folder and says what it found">

1. **Choose your games folder.** On this machine, an SD card or a drive. Each game needs a folder of its own in it:

   ```
   Games/
   ├── Moon Quest/
   ├── Star Harbour/
   └── Tiny Farm/
   ```

   Installers from GOG can lie beside them.
2. **Check Proton.** Proton Experimental is a good start. If it is missing, Steam can install it from here.
3. **Put MachineCove in Steam**, on the last page. From then on you can open it in Gaming Mode.

You can see it again at any time: Menu → How MachineCove works.

## Add games

Copy a game into your folder and open MachineCove. New games wait above the waterline, and games that are in Steam sit
below it.

| Controller | Keyboard | |
|---|---|---|
| D-pad | Arrow keys | Look around |
| A | Enter | Tick a game, or leave it out. On an installer: open its page |
| Y | O | Change title, cover, program, Proton or launch options, and back up saves |
| X | X | Add the ticked games to Steam |
| ☰ | Esc | Menu |

MachineCove makes short, quiet sounds when you move, choose and go back, and when work is done. Menu → Settings → Sounds
turns them off.

Steam only reads its list of games when it starts. In Desktop Mode, Steam closes for a moment and comes back. In Gaming
Mode, the screen goes to Desktop Mode for about a minute and returns by itself. If Steam has only just started,
MachineCove waits until it has been up for a minute and a half: SteamOS takes several short sessions in a row for a broken
Steam, and would reset it.

<img src="docs/pictures/confirm.png" width="410" alt="Every change is shown before it is made"> <img src="docs/pictures/options.png" width="410" alt="Title, cover, program and Proton can be changed for each game">

**More pictures from SteamGridDB:** with a key, MachineCove fills in covers, banners, logos and icons that Steam's
store does not have, and lets you choose among covers. Copy your free API key from steamgriddb.com (Preferences → API)
into a text file called `steamgriddb.txt`, and put it in your home folder. MachineCove finds it, tests it, stores it
where only you can read it, and deletes the text file.

## Install games from GOG

GOG calls them offline backup installers: a `setup_….exe`, and for larger games some `.bin` files too. Copy all of them
into your games folder, loose or in a folder of their own, and the installers of the DLC as well. Then press **A** on the
installer.

- **The page shows everything first:** the folder, the size and the free space, the language, the DLC, and whether the
  game may not start. Choose **Install**. When the game is there, add it to Steam like any other. **B** cancels, and
  what was unpacked so far is removed.
- **The installer is unpacked, never run.** So nothing is set up in Windows. Most games do not need that, but some
  older ones may not start without it. The page warns you if the installer would have done more.
- **DLC goes in only together with its game.** MachineCove cannot add it to an installed game yet, so copy it before
  you install.
- **It cannot put a newer version over an installed game yet.** The page says how to change the version by hand.
- **The installer stays,** unless you turn on Menu → Settings → Delete installers after installing, or the same
  switch on the page. Before it deletes anything, MachineCove reads every file of the game back from the drive and
  compares it. If anything is wrong, or the installer has changed, it stays.
- **Only installers from GOG work,** and not quite all of them. If one does not, its page says why.

## Back up saves

Press **Y** on a game that is in Steam, and choose **Saves**. Steam keeps running, and nothing leaves your machine.

- **You see what was found first,** with its size and date. If MachineCove is not sure where the saves are, it says so,
  and you choose the folders. It remembers them for the next time.
- **Restoring replaces the present saves** with those of the backup, after a copy of the present ones was made. If
  anything goes wrong, or the power goes, they are put back. MachineCove does this when it opens the next time.
- **Your own backups stay** until you delete them. Of the copies from before a restore, each game keeps the newest five.
- **They are ordinary zip files** in `~/.local/share/machinecove/saves`. For another drive, such as an SD card: Menu →
  Settings → Where save backups go.
- **The game has to be closed,** and must have been started once, because Proton makes its folders only then.

To know where games keep their saves, MachineCove can download a list. It asks before it does. The
[Ludusavi](https://github.com/mtkennerly/ludusavi-manifest) project makes this list from
[PCGamingWiki](https://www.pcgamingwiki.com). Without it, MachineCove looks in the usual folders.

What it cannot do: back up saves that a game keeps in the Windows registry (it tells you if the list knows of any), or
do anything by itself. Steam Cloud is for games from the store and does not look after the ones you add.

## How I use it

I wrote MachineCove for my own Steam Machine, which runs SteamOS 3.9 with Decky Loader.

1. My games are on my Windows PC. I copy a game's folder over the network to the Steam Machine with WinSCP.
2. I open MachineCove from Gaming Mode with the controller. It is in my library like a game.
3. A game that is still being copied is marked as not ready, and becomes available by itself when the copy is done.
4. I press **X**. The screen goes to Desktop Mode and back, and the game is in my library with its cover.
5. I play it with Proton Experimental. If a game needs another version, I change it for that game alone.

New versions of MachineCove come through its own menu, so that needs no keyboard either.

Decky Loader is not needed. It does have one nice effect: Steam then shows a new cover right away instead of after its
next start.

## If something goes wrong

- **A game does not start.** Press **Y** on it and check **Program** first, then try another **Proton** version. Under
  **Launch options**, "Older graphics mode" helps some games that stay black, and "Write a log file" shows what went
  wrong. Some games need extra parts of Windows, which MachineCove does not install.
- **Mods do not load.** Turn on **Y** → Launch options → "Load mods from the game folder".
- **Needs installing, and is not from GOG.** MachineCove can only unpack GOG's installers. Install the game on a Windows
  PC, and copy its folder to your games folder instead.
- **A part is missing.** An installer from GOG needs all its `.bin` files beside it. Copy the one that the page names.
- **Installing was interrupted.** The power went, for example. The page of the game says what is left, and nothing is
  deleted until you decide.
- **Not ready, or still copying.** Files are still arriving, or changed less than a minute ago.
- **No sound after the trip to Desktop Mode.** Seen once on a Steam Machine, on HDMI, and never again in later tries.
  Restarting the machine brought it back.
- **Take back the last change.** Menu → Take back the last change. Everything you did in Steam since then stays.
- **Go back to an older backup of Steam's files.** `machinecove restore` lists the last ten. This has nothing to do with
  saves. It puts back Steam's complete files, so it
  also undoes newer shortcuts and may sign you out of Steam.
- **An update was bad.** `machinecove update --go-back` (not for the Flatpak).

Where `machinecove` is depends on how you installed it: `~/.local/bin/machinecove` with the installer,
`flatpak run io.github.daelso.machinecove` with the Flatpak, and the file itself with the AppImage. For anything else,
[open an issue](https://github.com/Daelso/machinecove/issues).

## Privacy and safety

- To find pictures, MachineCove sends the titles of your games to Steam's store, and to SteamGridDB if you added a key.
  It also asks GitHub for new versions when you choose to update, and for the list of save places when you choose to
  get that. It sends nothing else, and has no accounts or statistics.
- Menu → Settings → Look for pictures online turns the search off. No titles are sent then, and new games get painted
  pictures. The commands below follow the same switch.
- A save backup from somebody else can put any file where the game keeps its saves. Restore only your own.
- The backups of Steam's files contain its settings, which hold your sign-in, so only your user can read them. Do not share them.
- Updates are signed. MachineCove, or Flatpak, checks the signature before it uses one. The installer comes from GitHub
  over HTTPS and checks the download's checksum, so the first install relies on GitHub.

## Without the window

```sh
machinecove scan ~/Games --explain     # what is there, and why each program was chosen
machinecove apply ~/Games --dry-run    # exactly what would change
machinecove apply ~/Games              # make the changes, after asking
machinecove undo                       # take back the last apply
```

`machinecove --help` lists the rest.

## Build it yourself

You need Rust 1.95 or newer, `pkg-config`, and the development files of udev and fontconfig (on Debian and Ubuntu:
`libudev-dev libfontconfig-dev`).

```sh
git clone https://github.com/Daelso/machinecove
cd machinecove
cargo build --release -p machinecove-cli     # the program is target/release/machinecove
cargo test --workspace                       # uses pretend Steam folders, never your own
```

| Folder | What it does |
|---|---|
| `crates/core` | Finding programs and titles, and Steam's file formats. No file access |
| `crates/engine` | Scanning, planning, applying, installing, backups, saves, pictures, updates |
| `crates/gui` | The window |
| `crates/cli` | The program and its commands |
| `packaging` | Installer, AppImage, Flatpak and the website |

## Licence

[GPL-3.0-or-later](LICENSE). The sounds are made for MachineCove and calculated by it. The Barlow fonts are under the
SIL Open Font License. `vendor/inno` is a changed copy of [inno](https://github.com/russellbanks/inno), under the MIT
license or the Apache License 2.0. MachineCove is not connected to Valve, Steam, GOG or SteamGridDB.
