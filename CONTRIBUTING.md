# Contributing

Good to have you. Small and clear changes are the easiest to say yes to; for something big, open an issue first.

## Trying it on one Mac

```bash
cargo run -p sidekid-pc     # a simulated PC, prints a pairing code
cargo run -p sidekid-parent # the app of the parent; fill in 127.0.0.1 as the address
```

`cargo test --workspace` runs all tests. `./build.sh` makes the real thing in `dist/`, and `phone/build-phone.sh` the Xcode
project for the iPhone.

## How it is put together

| Folder | What |
|---|---|
| `proto` | The messages between the two programs, the encrypted line, the pairing code and signed updates |
| `pc` | The program on the child's PC. Everything about Windows is in `win*.rs`, `guardwin.rs` and `install.rs`; the rest also runs in the simulated PC (`demo.rs`) |
| `codec` | The codec for the picture: inside the program, or fetched from Cisco for the ready-made downloads |
| `parent` | The app of the parent, for macOS and Windows. The windows are in `ui/app.slint`, everything that differs per system in `src/os` |
| `files`, `voice` | Sending files, and talking |
| `phone` | The app for the iPhone: the windows in Swift, the rest in Rust |
| `away`, `guide` | Reaching the PC from outside the house, and the small server that helps with that |
| `lang` | Languages |
| `sign` | Signs a new version for the PC |

New messages go at the **end** of `ToPc` and `ToMac`, with their protocol version in `ToPc::since`. Otherwise a new app
can no longer update an older PC.

## Adding a language

Copy `lang/nl` to your language code, translate every `msgstr` in the `.po` file and add one line to `LANGUAGES` in
`lang/src/lib.rs`. A test tells you what is missing.

## Rules we do not bend

1. **No hidden mode.** Whoever uses the PC can always see that someone is there. Changes that hide the red eye, the
   chime or the program itself are not accepted.
2. **Hands off games.** Nothing is loaded into a game, no game memory is read, and no simulated input goes to a game with
   anti-cheat.
3. **Watching costs the PC almost nothing.** Better picture quality is only for a parent who has taken over.
4. **Everything stays at home, unless a parent turns that off.** No account and no telemetry. Only for reaching the PC from
   outside there is a server, that a parent chooses, and that cannot listen in.

## Whose code is it?

Everyone can read, change and share Sidekid, but only the author may make money with it. With a contribution you agree with
[CLA.md](CLA.md): you keep your own copyright, and you allow the author to use your contribution in other versions too,
also paid ones. Better to know that before you start.

Please write contributions yourself. Do not copy code from other programs, also not from open-source ones, without saying
so: their licence may not fit.
