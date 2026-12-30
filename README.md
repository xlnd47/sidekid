<p align="center"><img src="docs/icon.png" width="112" alt=""></p>
<h1 align="center">Sidekid</h1>
<p align="center"><b>Free parental control for kids who game.</b><br>Sit next to your child while they play, from your own Mac or Windows PC.</p>

<p align="center"><img src="docs/screen.png" width="820" alt="The Sidekid window: the game on the left, the play time that is left on the right"></p>

Your child is gaming upstairs on a Windows PC and you are downstairs on your own computer. With Sidekid you see what they play,
you talk with them while they play, you agree on screen time, and you help out when something does not work, as
if you had a remote desktop to their PC. Whether it is Minecraft, Roblox, Fortnite or homework.

It is made by a parent for their own child, and it is **not a spying tool**: whoever plays can always see that you are
there. Everything stays on your home network, unless you turn on [reaching it from outside](#from-outside-the-house)
yourself. There is no account and no telemetry.

> **Beta.** So far Sidekid is used in one family, on one PC. Expect rough edges, and please
> [tell us](https://github.com/xlnd47/sidekid/issues) about them.

## What it does

- **See and watch.** What is being played, since when, and a small live picture that the game does not notice.
- **Talk.** Both ways, with headphones or a speaker. The game goes quieter by itself while you talk. Your child can call
  you too, with **Call home** on the desktop.
- **Screen time.** Per day how long, from when and until when. A warning at 10, 5 and 1 minutes before the end.
- **"Can I play a bit longer?"** Your child asks with one click, you answer with one click: 15 minutes, 30 minutes, or not
  now. After a no it takes ten minutes before they can ask again.
- **Help.** Take over mouse and keyboard, sharp and full screen, including the consent question of Windows.
- **Files.** Drag them onto the window, or copy and paste between the two computers.
- **And more.** Volume per program, a list of what is running, blocking a program, an overview per week, waking the PC.

- **From anywhere, on your iPhone.** Talk with them and give time when you are not at home, and your phone rings when they
  call. This part is [experimental](#from-outside-the-house).

<table><tr>
<td><img src="docs/week.png" alt="The week: play time per day and per game"></td>
<td><img src="docs/sound.png" alt="The sound tab: a slider for every program"></td>
</tr></table>

## What your child sees

This is on purpose, and there is no setting to turn it off.

- The **eye next to the clock** is yellow, and turns **red** as long as you watch, talk, take over, or look at files or
  programs. Unless a game fills the screen, there is a small red eye in the corner as well.
- When you start watching, a small badge appears for a few seconds. When you take over or
  talk, it stays, and waits until the end of a full-screen game.
- A call always starts and ends with a chime, and turns the sound on if it was off. The microphone is only open during a
  call.
- During a call the PC also hears what it plays itself. That only serves to take the game and your own voice out of the
  microphone, and it never leaves the PC.
- Nothing is recorded: no pictures, no sound.

Tell your child what Sidekid does before you install it. It works best as something you do together.

## Games and anti-cheat

Nothing is loaded into a game and no game memory is read. If you take over while a game is in front, the game simply
stays where it is and gets none of your clicks, until you choose to move it aside. Controlling the game itself is only
possible for games without anti-cheat, for now Minecraft.

We know of no problems with anti-cheat, but we cannot promise that for every game.

## Installing

There are two programs. Both computers have to be on the same network.

| For | On | Download |
|---|---|---|
| Your child | a PC with 64-bit Windows 10 or 11 | [Sidekid-for-your-child.exe](https://github.com/xlnd47/sidekid/releases/latest/download/Sidekid-for-your-child.exe) |
| You, the parent | a PC with 64-bit Windows 10 or 11 | [Sidekid-for-parents-Windows.exe](https://github.com/xlnd47/sidekid/releases/latest/download/Sidekid-for-parents-Windows.exe) |
| You, the parent | a Mac with macOS 13 or newer | [Sidekid-for-parents-Mac.dmg](https://github.com/xlnd47/sidekid/releases/latest/download/Sidekid-for-parents-Mac.dmg) |

1. **On the PC of your child:** open the file and say yes. At the end it shows a **pairing code**. Does your child have a
   standard account, then open the file a second time to see the code.
2. **On your own computer:** open the app. On a Mac you drag it to Applications first, on Windows it asks whether it may do
   that for you. Fill in the name of your child and the pairing code.

If Windows asks whether Sidekid may use your private network, say yes, otherwise it cannot find the other PC.

### Your computer will warn you

Windows and macOS do not know who made Sidekid, because a certificate for that costs money every year. So they warn you the
first time. Only continue if you got the file from this page.

- **Windows:** click **More info**, then **Run anyway**. Some new PCs have *Smart App Control*, which blocks every program it
  does not know, without that choice. Then Sidekid does not work there for now. We do not advise turning it off for this.
- **Mac:** close the message, open **System Settings**, **Privacy & Security**, scroll down and click **Open Anyway**.

Want to be sure that the file is ours? Compare it with `SHA256SUMS.txt` on the
[release page](https://github.com/xlnd47/sidekid/releases/latest).

### One part comes from Cisco

For the picture, Sidekid uses a codec that Cisco gives away for free, on the condition that you get it from Cisco itself.
So each of the two programs fetches it once from `ciscobinary.openh264.org`, checks that it is exactly the right file, and
keeps it. Cisco then sees an internet address, like every website does, and nothing about you or your child. That is the
only time Sidekid uses the internet by itself. You can turn the picture off on the **PC** tab.

### Updating and removing

Download the new app for yourself. The version for the PC of your child comes along inside: a dot next to **PC** tells you
when there is one, and updating is one click. To remove Sidekid, use the list of installed apps in Windows, or drag the app
to the Trash on a Mac.

## From outside the house

With the app for the iPhone you can talk with your child and give play time from anywhere, and your phone rings when they
choose **Call home**, also when it is locked. Watching, taking over and files only work at home.

**This is experimental, and off unless you turn it on.** One family uses it. No independent expert has checked it yet. For now
you also have to do some things yourself:

- **The app for the iPhone.** It is not in the App Store yet. Until then you build it on a Mac with Xcode, see
  [`phone/build-phone.sh`](phone/build-phone.sh). At home it works without anything else.
- **A guide.** A small server of your own that lets the phone and the PC find each other, see [guide](guide/README.md). It
  cannot listen in.

How it is protected, also against the quantum computers of later, and what it does not protect against:
[SECURITY.md](SECURITY.md#from-outside-the-house).

## Building

You do not have to, but you can. The codec for the picture is then inside, so nothing is fetched from Cisco.

**On a Mac** you build all three programs. With [Rust](https://rustup.rs) and [Homebrew](https://brew.sh):

```bash
brew install mingw-w64 nasm
```
```bash
rustup target add x86_64-pc-windows-gnu
```
```bash
./build.sh
```

**On Windows** you build the two for Windows. Install [Rust](https://rustup.rs), which also offers the build tools of
Visual Studio that it needs. Then:

```powershell
winget install NASM.NASM
```
```powershell
powershell -ExecutionPolicy Bypass -File build.ps1
```

Everything ends up in `dist`. The first build also makes your own key, in `.config/sidekid/key` in your home folder: the PC
only accepts updates signed with it. On a Mac, `key.p12` comes next to it, so macOS recognises your next version. Keep both
safe.

Just curious? `cargo run -p sidekid-pc` starts a simulated PC on your Mac. See [CONTRIBUTING.md](CONTRIBUTING.md).

## Good to know

- The two computers have to be on the same network. Only the app for the iPhone can also reach the PC from
  [outside the house](#from-outside-the-house).
- One child and one PC for now, and only the main screen.
- The app for parents with Windows is new. It is tested automatically on Windows, but nobody has used it day to day yet.
- If your child has an administrator account, they can stop the program. With a standard account you cannot operate Task
  Manager or installers from your own computer.
- The language is English or Dutch; choose it on the **PC** tab.
- How it is secured, and what it does not protect against: [SECURITY.md](SECURITY.md).

## What is next

- The app for the iPhone in the App Store, and a guide that you do not have to run yourself.
- More to agree on: time per game, and programs for school that do not count.
- More than one child.

## Licence

Sidekid is free for everyone who does not make money with it: families, schools, charities, hobbyists. You may use it, read
how it works, change it, and share it. **You may not sell it**, or anything made from it, and not use it for a business.
Those are the terms of the [PolyForm Noncommercial License 1.0.0](LICENSE). Would you like to do something that it does not
allow? Ask.

Everyone can read the source, but because of that one rule Sidekid is not "open source" in the strict sense.

Later there may be things that cost money, such as a guide that we run for you, or extras that are not in this repository. The name and logo are explained in
[TRADEMARKS.md](TRADEMARKS.md), what we build on in [NOTICE.md](NOTICE.md).

The picture is sent as H.264, with [OpenH264](https://www.openh264.org). In some countries there are patents on H.264. Cisco
pays for those for its own files, which is why the downloads fetch it there. If you want to distribute versions that you
built yourself, look into that first, or use `./build.sh release`.

<a href="https://slint.dev"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/made-with-slint-dark.svg"><img src="docs/made-with-slint-light.svg" height="48" alt="Made with Slint"></picture></a>
