# Security

Sidekid can see and control a whole PC, so mistakes in it matter. Thank you for looking.

## Reporting a problem

Please do **not** open a public issue for something that can be abused. Use
[Report a vulnerability](https://github.com/xlnd47/sidekid/security/advisories/new) on GitHub, which only the
maintainers can read. Tell what you found, on which version, and how to repeat it.

This is a hobby project by a parent. You will get an answer, but not always the same day.

## What it protects against

- **Someone else on the network.** Every connection is encrypted and authenticated with the pairing code
  (Noise `NNpsk0`, X25519, ChaCha20-Poly1305). The code has 100 random bits and never crosses the network. Without it
  there is no connection. The firewall rule only lets in devices on the local network.
- **A false update.** The PC only installs a version that is signed (Ed25519) with the key of whoever built the version it
  has, and that is newer. A version built without a key accepts no updates at all.
- **Other accounts and ordinary programs on the PC.** With an administrator account the pairing code, the play time and
  the log are in the folder of the program, in a part that only administrators and Windows itself can open. With a
  standard account the program has its own pairing code, which gives no more than the rights of that account. The one folder where everyone can write is
  only read by the updater, into memory, before it checks the signature.
- **A false codec.** The ready-made downloads fetch the codec for the picture from Cisco, once. That line is not encrypted,
  but the program only keeps and uses the file if it is exactly the one it knows (SHA-256). With an administrator account it
  is kept where only administrators and Windows itself can write.
- **Detours through files.** Files to and from the PC are handled with the ordinary rights of whoever is signed in, not
  with those of an administrator. (If you switched off User Account Control in Windows, those are the same.)
- **Hidden watching.** There is no hidden mode. The eye next to the clock is red as long as someone watches, talks, takes
  over, or looks at files or programs, and a small red eye is in the corner of the screen unless a game or video fills
  the screen. A call turns the sound on, starts with a chime, and a parent cannot turn it off during it. Sidekid is
  in the list of installed apps.

## What it does not protect against

- **Whoever has the pairing code** can do everything the parent can do, including looking at and copying files. Treat it
  like the key of your house. For a new one: remove Sidekid from the PC and install it again.
- **Whoever can use your own account.** The app of the parent keeps the pairing code in your settings folder, which other ordinary
  accounts cannot open. Do you share a computer with your child, then give each their own account.
- **An administrator on the PC.** A child with an administrator account can stop or remove the program, and find the code.
- **A child with a standard account who knows how** can read the pairing code of their own account and change the play time
  that was counted.
- **The router and the PC themselves.** If those are taken over, so is everything on them.
- **Someone on your network who only wants to be a nuisance** can keep the port busy, so that connecting takes longer.

## Known limitations

- The installer asks for administrator rights from wherever you downloaded it, and Windows may load files that lie next
  to it. Open it from a folder with nothing else in it.
- One signed-in account at a time. While one account is signed in, a second one at the same PC finds Sidekid busy.
- A child with a standard account is tested automatically on Windows, but nobody has used it day to day yet.
- An update that does not start three times in a row is not tried again. The old version keeps running.

## The parts with high rights

| Part | Runs as | Started by | Does |
|---|---|---|---|
| `sidekid-pc.exe --run` | the user, with administrator rights if the account has them | signing in | everything you see in the app |
| `--apply-update` | Windows itself | the program, every half hour, or anyone on the PC | checks and installs a signed new version, and renews these tasks after it |
| `--guard`, `--guard-session` | Windows itself | the program, only while a parent takes over | shows the consent question of Windows and passes on clicks |

The helper listens on a named pipe that only administrators and Windows can open, checks that the other side is our own
program, and stops as soon as the parent gives the PC back.
