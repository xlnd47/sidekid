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

## From outside the house

Off unless you turn it on at home. Then a phone can reach the PC over the internet, with a guide in between: a small server
that you run yourself (`guide/`). It introduces the two to each other, and passes on closed packets if there is no straight road.

- **Two locks, one inside the other.** Outside is [iroh](https://github.com/n0-computer/iroh) (QUIC, TLS 1.3), which here only
  accepts X25519 together with ML-KEM-768. Inside is the line of Sidekid itself (Noise `NNpsk0`), whose key comes from three
  things together: the secret of that one phone, a fresh ML-KEM-768 exchange, and X25519. A mistake in one of the locks is not
  enough, and neither is a quantum computer that opens recordings of today.
- **Only what a parent lets in, at home.** In Sidekid on your computer you choose **Add a phone**. For five minutes, phones on
  your own network can then ask to come in. Each shows six digits, and you let in the one phone whose digits are on both
  screens. Until then it has no access: it knows the address of the guide, but not the token,
  and not how to find the PC there. Its 256-bit secret is agreed with ML-KEM
  and never goes through the guide. If a phone was let in from another computer than yours, the app asks whether it is yours.
- **Removing is removing.** The phone is cut off at once and its secret is worth nothing any more. To come back it has to be
  let in again. Turning it off and on again gives the PC a new identity as well. Did you lose a phone, or do you not trust
  who has it? Then choose **Make a new pairing code**: that shuts out every other phone and computer, at home and outside.
- **Fewer rights from afar.** Talking, time and short messages work. Watching, taking over, files, programs, updates, the log
  and letting in phones do not. This is a list of what may, not of what may not (`works_from_afar` in `proto`).
- **A part of its own.** Whatever comes from the internet first lands in a separate process in an AppContainer, the box that
  Windows has for apps from its store. It may use the internet, and cannot open the files of the account, other programs, or
  anything on your home network; a rule in the firewall of Windows says the same once more. It cannot see the screen, the
  clipboard or what is typed. It hears its orders through a pipe, cannot start programs, and ends as soon as we let go of it.
  If someone took it over, they would have the closed bytes that pass through, the token of the guide, the outer key of
  this PC, and the numbers with which Apple finds your phones. That is enough to get in the way or to let a phone ring for
  nothing, not to get in. `tools/try-door.ps1` tries all of this on a real Windows. So far
  that was a Windows Server, with the account of an administrator and with an ordinary one.
- **No open port.** We do not ask your router to open anything. A router that has been set up to send everything on to this PC
  does make the door visible; then too, whoever is not on the list is hung up on before they can say anything.
- **Nobody outside takes the place of a parent at home.** There is a separate, small number of places for phones outside, and
  one for each phone.
- **The guide is not trusted.** Whoever takes it over sees internet addresses, which device talks with which PC, times and
  amounts, can stop it from working, and can let your phone ring for nothing. They cannot listen in or get on the PC. The guide writes nothing down; whatever you
  put in front of it for https may do so.
- **Ringing goes by way of Apple, and says as little as possible.** An app that is closed can only be woken by Apple. If your
  child calls home, the PC asks the guide to let your phone ring, and the guide asks Apple. Apple and the guide see which app
  on which device rings, and when. Not who is calling, not from where, and nothing of the call. That one question to Apple is
  over ordinary TLS, without ML-KEM. The key for it belongs to the owner of the app and is only on the guide: with it someone
  could wake this app on a phone, nothing else, if you limit that key to this app. The guide itself lets one phone ring at most
  4 times a minute, and after 30 times in an hour only once every 3 minutes. A phone that is woken asks the PC over the closed line whether your child is really calling. Until the PC says so no
  microphone opens, also when someone picks up. You can pick up without Face ID, like any call. The rest of the app stays closed.
- **A phone that you removed still knows the token of the guide.** It cannot reach the PC with that, but it can use the guide,
  and get in the way of the ringing. Do you not trust who has it? Then also make a new token, see [the guide](guide/README.md).
- **The phone asks who you are** (Face ID or its code) before it shows or does anything outside the house. A phone without a
  code gets nothing.

Good to know:

- The pairing code is the key of the house. Whoever has it and is on your network is a parent to the PC, and could let in a
  phone too, with an app that was changed for that. You would normally see it in the app and in the log of the PC. Every phone that you
  paired knows the code, also after you remove it from the list for outside. A new pairing code ends that.
- Both locks of a phone are kept in one place: the keychain of the phone, and a file on the PC that only Windows and
  administrators can read (with an ordinary account: that account). Whoever steals that has both. Then remove the phone.
- The voice of a phone outside is unpacked by the program itself, not in the box. Only phones on the list get that far.

None of this has been checked by an independent expert yet, and neither have iroh and the ML-KEM library, as far as we know.

## What it does not protect against

- **Whoever has the pairing code** can do everything the parent can do, including looking at and copying files. Treat it
  like the key of your house. **Make a new pairing code** in the app shuts everyone else out. That new code travels over your
  network, closed with the old one. Do you think that someone who knows the old one is listening in on your own network right
  now? Then remove Sidekid from the PC and install it again, and read the new code there.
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
