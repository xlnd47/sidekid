//! From program file to a name a parent recognises.

use sidekid_lang::t;

#[derive(Debug, PartialEq, Eq)]
pub struct App {
    pub name: String,
    /// A game always counts, even with a controller that Windows sees no input from.
    pub game: bool,
    /// Is in our list; for the rest we guess.
    pub known: bool,
}

/// Desktop, start menu, lock screen: then nothing is going on.
const NOTHING: &[&str] = &[
    "explorer", "searchhost", "searchapp", "startmenuexperiencehost", "shellexperiencehost", "shellhost",
    "lockapp", "logonui", "textinputhost", "taskmgr", "systemsettings", "sidekid", "sidekid-pc", "dwm", "consent",
];

const KNOWN: &[(&str, &str, bool)] = &[
    ("minecraft.windows", "Minecraft", true),
    ("robloxplayerbeta", "Roblox", true),
    ("fortniteclient-win64-shipping", "Fortnite", true),
    ("rocketleague", "Rocket League", true),
    ("fc27", "EA FC 27", true),
    ("fc26", "EA FC 26", true),
    ("eafc", "EA FC", true),
    ("chrome", "Chrome", false),
    ("msedge", "Edge", false),
    ("firefox", "Firefox", false),
    ("minecraftlauncher", "Minecraft Launcher", false),
    ("epicgameslauncher", "Epic Games", false),
    ("steam", "Steam", false),
    ("steamwebhelper", "Steam", false),
];

/// These belong to Windows or to us. Close them and the pc stops working or you lose touch with it.
const SYSTEM: &[&str] = &[
    "", "system", "idle", "registry", "secure system", "memory compression", "smss", "csrss", "wininit", "winlogon",
    "services", "lsass", "lsaiso", "svchost", "fontdrvhost", "dwm", "explorer", "sihost", "taskhostw", "ctfmon",
    "runtimebroker", "dllhost", "conhost", "audiodg", "spoolsv", "msmpeng", "mpdefendercoreservice", "nissrv",
    "securityhealthservice", "searchindexer", "wudfhost", "startmenuexperiencehost", "shellexperiencehost", "shellhost",
    "searchhost", "textinputhost", "lockapp", "logonui", "applicationframehost", "wmiprvse", "trustedinstaller",
    "tiworker", "vmmemwsl", "sidekid-pc",
];

fn stem_of(exe: &str) -> String {
    let lower = exe.to_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).into()
}

pub fn is_system(exe: &str) -> bool {
    SYSTEM.contains(&stem_of(exe).as_str())
}

/// Games without anticheat, where simulated mouse and keys do no harm.
/// When in doubt, a game does not belong here.
pub fn playable(name: &str) -> bool {
    name == "Minecraft"
}

/// A readable name for the list of processes.
pub fn pretty(exe: &str) -> String {
    if is_system(exe) {
        return exe.into();
    }
    // In the list, two programs from the same maker must be told apart.
    if stem_of(exe) == "steamwebhelper" {
        return t!("Steam (web windows)");
    }
    describe(exe, "").map(|a| a.name).unwrap_or_else(|| exe.into())
}

pub fn describe(exe: &str, title: &str) -> Option<App> {
    let lower = exe.to_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    if stem.is_empty() || NOTHING.contains(&stem) {
        return None;
    }
    // Minecraft Java runs in an ordinary Java; only the window title gives it away.
    if (stem == "javaw" || stem == "java") && title.to_lowercase().contains("minecraft") {
        return Some(App { name: "Minecraft".into(), game: true, known: true });
    }
    // Store apps sit in a window of Windows itself; only the title says which one it is.
    if stem == "applicationframehost" {
        let title = title.trim();
        let low = title.to_lowercase();
        let game = ["Minecraft", "Roblox"].into_iter().find(|g| low.contains(&g.to_lowercase()));
        return match game {
            Some(g) => Some(App { name: g.into(), game: true, known: true }),
            None if title.is_empty() => None,
            None => Some(App { name: title.chars().take(40).collect(), game: false, known: false }),
        };
    }
    if let Some((_, name, game)) = KNOWN.iter().find(|(e, _, _)| *e == stem) {
        return Some(App { name: (*name).into(), game: *game, known: true });
    }
    // "TheGame-Win64-Shipping" is how Unreal games are named.
    let unreal = stem.contains("-win64-shipping") || stem.contains("-wingdk-shipping");
    let short = exe.get(..stem.len()).unwrap_or(stem).split("-Win").next().unwrap_or(stem);
    let mut name: String = short.replace(['_', '-'], " ");
    if let Some(first) = name.get(..1) {
        name = first.to_uppercase() + &name[1..];
    }
    Some(App { name, game: unreal, known: unreal })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(exe: &str, title: &str) -> Option<String> {
        describe(exe, title).map(|a| a.name)
    }

    #[test]
    fn recognises_games_and_ignores_the_desktop() {
        assert_eq!(name("Minecraft.Windows.exe", "Minecraft").as_deref(), Some("Minecraft"));
        assert_eq!(name("javaw.exe", "Minecraft* 1.21").as_deref(), Some("Minecraft"));
        assert_eq!(name("javaw.exe", "Something else").as_deref(), Some("Javaw"));
        assert_eq!(name("RobloxPlayerBeta.exe", "Roblox").as_deref(), Some("Roblox"));
        assert_eq!(name("ApplicationFrameHost.exe", "Minecraft for Windows").as_deref(), Some("Minecraft"));
        assert_eq!(name("ApplicationFrameHost.exe", "Calculator").as_deref(), Some("Calculator"));
        assert_eq!(describe("FC27.exe", "").map(|a| (a.name, a.game)), Some(("EA FC 27".into(), true)));
        assert_eq!(name("explorer.exe", ""), None);
        assert_eq!(name("sidekid-pc.exe", ""), None);
    }

    #[test]
    fn windows_itself_is_protected() {
        for exe in ["csrss.exe", "LSASS.EXE", "svchost.exe", "explorer.exe", "sidekid-pc.exe", "System", ""] {
            assert!(is_system(exe), "{exe}");
        }
        assert!(!is_system("RobloxPlayerBeta.exe") && !is_system("chrome.exe"));
        assert_eq!(pretty("chrome.exe"), "Chrome");
    }

    #[test]
    fn an_unknown_game_gets_a_readable_name() {
        assert_eq!(describe("PalWorld-Win64-Shipping.exe", ""), Some(App { name: "PalWorld".into(), game: true, known: true }));
        assert_eq!(name("stardew_valley.exe", "").as_deref(), Some("Stardew valley"));
        assert_eq!(name("Éclair.exe", "").as_deref(), Some("Éclair"));
    }
}
