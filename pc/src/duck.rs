//! Turns the game down while you are talking, and back to how it was afterwards.
//!
//! Windows remembers the volume of every program. If we disappeared during a call, the game would
//! stay too quiet for good. So the normal volume is always written to a file first, and we restore it
//! later too: after a restart, or when a game that closed during the call is opened again.

use crate::platform::Sound;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// As much as Windows itself does for a phone call.
const DEFAULT: u8 = 20;
/// A smaller difference comes from rounding.
const SAME: f32 = 0.008;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Quiet {
    normal: f32,
    /// What we made of it. `None` if someone changed it afterwards: then we leave it alone.
    set: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ducker {
    percent: u8,
    quiet: BTreeMap<String, Quiet>,
}

impl Default for Ducker {
    fn default() -> Self {
        Self { percent: DEFAULT, quiet: BTreeMap::new() }
    }
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() <= SAME
}

impl Ducker {
    pub fn load(file: &Path) -> Self {
        std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        let tmp = file.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec(self)?)?;
        std::fs::rename(tmp, file)
    }

    pub fn percent(&self) -> u8 {
        self.percent
    }

    pub fn set_percent(&mut self, percent: u8) {
        self.percent = percent.min(100);
    }

    /// Does anything still need to be restored?
    pub fn busy(&self) -> bool {
        !self.quiet.is_empty()
    }

    /// The volume as it is when nobody is talking.
    pub fn normal(&self, app: &Sound) -> f32 {
        match self.quiet.get(&app.exe.to_lowercase()) {
            Some(Quiet { normal, set: Some(set) }) if near(*set, app.volume) => *normal,
            _ => app.volume,
        }
    }

    /// The parent picks a volume. Returns what it has to be now.
    pub fn choose(&mut self, exe: &str, volume: f32, talking: bool) -> f32 {
        let key = exe.to_lowercase();
        if !talking {
            self.quiet.remove(&key);
            return volume;
        }
        let now = volume * self.percent as f32 / 100.0;
        self.quiet.insert(key, Quiet { normal: volume, set: Some(now) });
        now
    }

    /// Which programs need a different volume. Save first, then apply.
    pub fn plan(&mut self, apps: &[Sound], talking: bool) -> Vec<(String, f32)> {
        let part = self.percent as f32 / 100.0;
        let mut changes = vec![];
        for app in apps {
            let key = app.exe.to_lowercase();
            let known = self.quiet.get(&key).copied();
            if !talking {
                match known {
                    // Stays remembered until we see it really is restored.
                    Some(Quiet { normal, set: Some(set) }) if near(set, app.volume) && !near(normal, app.volume) => {
                        changes.push((app.exe.clone(), normal));
                    }
                    // If someone changed it in the meantime, that is now the normal volume.
                    _ => drop(self.quiet.remove(&key)),
                }
                continue;
            }
            let (normal, now) = match known {
                None => (app.volume, app.volume),
                Some(Quiet { set: None, .. }) => continue,
                Some(Quiet { normal, set: Some(set) }) if near(set, app.volume) || near(normal, app.volume) => (normal, app.volume),
                Some(_) => {
                    self.quiet.insert(key, Quiet { normal: app.volume, set: None });
                    continue;
                }
            };
            let want = normal * part;
            self.quiet.insert(key, Quiet { normal, set: Some(want) });
            if !near(want, now) {
                changes.push((app.exe.clone(), want));
            }
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(exe: &str, volume: f32) -> Sound {
        Sound { exe: exe.into(), title: String::new(), volume, muted: false, playing: true }
    }

    /// Does what the pc would do.
    fn run(d: &mut Ducker, apps: &mut [Sound], talking: bool) -> usize {
        let changes = d.plan(apps, talking);
        for (exe, volume) in &changes {
            apps.iter_mut().filter(|a| a.exe == *exe).for_each(|a| a.volume = *volume);
        }
        changes.len()
    }

    #[test]
    fn quieter_while_talking_and_exactly_restored_after() {
        let mut d = Ducker::default();
        let mut apps = [app("Game.exe", 0.83), app("chrome.exe", 0.5)];
        assert_eq!(run(&mut d, &mut apps, false), 0, "without a call nothing happens");
        assert_eq!(run(&mut d, &mut apps, true), 2);
        assert!(near(apps[0].volume, 0.166) && near(apps[1].volume, 0.1));
        assert!(near(d.normal(&apps[0]), 0.83), "the mixer shows the normal volume");
        assert_eq!(run(&mut d, &mut apps, true), 0, "not quieter again");
        assert_eq!(run(&mut d, &mut apps, false), 2);
        assert_eq!((apps[0].volume, apps[1].volume), (0.83, 0.5));
        assert_eq!(run(&mut d, &mut apps, false), 0);
        assert!(!d.busy());
    }

    #[test]
    fn changing_volume_during_a_call() {
        let mut d = Ducker::default();
        let mut apps = [app("game.exe", 1.0), app("chrome.exe", 1.0)];
        run(&mut d, &mut apps, true);
        // The parent picks something else: that applies afterwards too.
        apps[0].volume = d.choose("game.exe", 0.5, true);
        assert!(near(apps[0].volume, 0.1));
        // The child changes one: then we leave it alone.
        apps[1].volume = 0.6;
        assert_eq!(run(&mut d, &mut apps, true), 0);
        // A change in how much quieter it should be applies right away.
        d.set_percent(40);
        assert_eq!(run(&mut d, &mut apps, true), 1);
        assert!(near(apps[0].volume, 0.2));
        run(&mut d, &mut apps, false);
        assert_eq!((apps[0].volume, apps[1].volume), (0.5, 0.6));
        // A hundred percent is simply not quieter.
        d.set_percent(100);
        assert_eq!(run(&mut d, &mut apps, true), 0);
        assert_eq!(run(&mut d, &mut apps, false), 0);
    }

    #[test]
    fn a_game_is_never_left_too_quiet() {
        let file = std::env::temp_dir().join(format!("sidekid-sound-{}.json", std::process::id()));
        let mut d = Ducker::default();
        let mut apps = [app("game.exe", 0.9)];
        run(&mut d, &mut apps, true);
        d.save(&file).unwrap();
        // The pc goes off during the call. Afterwards the game is not running yet.
        let mut d = Ducker::load(&file);
        assert_eq!(run(&mut d, &mut [], false), 0);
        assert!(d.busy(), "that still has to be restored");
        assert_eq!(run(&mut d, &mut apps, false), 1);
        assert_eq!(apps[0].volume, 0.9);
        run(&mut d, &mut apps, false);
        assert!(!d.busy());
        std::fs::remove_file(file).unwrap();
    }
}
