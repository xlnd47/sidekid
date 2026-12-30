//! Who may come in from outside the house, and through which guide. Only changed at home.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sidekid_away::{Door, Secret};
use sidekid_lang::t;
use sidekid_proto::{self as proto, Bell, DeviceId, DeviceKey, Guide};
use std::path::Path;
use std::time::{Duration, Instant};

const MOST_DEVICES: usize = 10;
/// Waiting for a parent at the same time.
const MOST_WAITING: usize = 4;
/// Starts this program as the part for outside.
pub const DOOR_ARG: &str = "--away";
/// After the parent opens the door for a new device, there is this long to introduce it and let it in.
const LET_IN: Duration = Duration::from_secs(5 * 60);
/// Not a write to the disk for every time someone comes in.
const SEEN_AGAIN: i64 = 10 * 60;

#[derive(Clone, Serialize, Deserialize)]
struct Known {
    key: DeviceKey,
    name: String,
    /// Its public key for the outer lock.
    line: [u8; 32],
    #[serde(default)]
    last_seen: i64,
    /// How it can be made to ring when Sidekid is closed there.
    #[serde(default)]
    bell: Option<Bell>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Away {
    identity: Secret,
    guide: Option<Guide>,
    #[serde(default)]
    devices: Vec<Known>,
    #[serde(skip)]
    letting_in: Option<Instant>,
    /// Introduced, but not let in yet, with the connection it came from.
    #[serde(skip)]
    waiting: Vec<(usize, Known)>,
}

impl Default for Away {
    fn default() -> Self {
        Self { identity: Secret(sidekid_away::new_identity()), guide: None, devices: vec![], letting_in: None, waiting: vec![] }
    }
}

impl Away {
    /// What was kept, or a fresh start. A file that cannot be read lets nobody in.
    pub fn load(path: &Path) -> Self {
        let Ok(bytes) = std::fs::read(path) else { return Self::default() };
        serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            crate::log(&format!("the list of who may come in from afar cannot be read, so nobody may: {e}"));
            Self::default()
        })
    }

    /// Only while holding the lock on this, so an older list can never land after a newer one.
    pub fn save(&self, path: &Path) -> Result<()> {
        let half = path.with_extension("tmp");
        std::fs::write(&half, serde_json::to_vec(self)?).and_then(|()| std::fs::rename(&half, path)).context("cannot keep who may come in from afar")
    }

    /// `None` closes the door. Every time it opens the pc has a new identity and nobody is known yet: whoever knew the old
    /// one, or the old token, has nothing any more.
    pub fn set_guide(&mut self, guide: Option<Guide>) -> Result<()> {
        if let Some(g) = &guide {
            let local = g.url.starts_with("http://127.0.0.1:") || g.url.starts_with("http://localhost:");
            ensure!(g.url.starts_with("https://") || local, "{}", t!("The address has to start with https://"));
            ensure!(g.token.len() >= 32 && g.url.len() < 200 && sidekid_away::is_address(&g.url), "{}", t!("That is not a complete invitation of a guide."));
        }
        *self = Self { guide, ..Self::default() };
        // Usually the phone is right there.
        self.let_in();
        Ok(())
    }

    /// The guide stays, but nobody is known any more.
    pub fn start_over(&mut self) {
        *self = Self { guide: self.guide.take(), ..Self::default() };
    }

    /// Only for a short while, and for one device.
    pub fn let_in(&mut self) {
        self.waiting.clear();
        self.letting_in = self.guide.is_some().then(|| Instant::now() + LET_IN);
    }

    pub fn letting_in(&self) -> bool {
        self.letting_in.is_some_and(|until| Instant::now() < until)
    }

    /// A device at home, on this connection, that also wants to come in from afar. It gets nothing yet but a code to show.
    pub fn introduce(&mut self, from: usize, name: &str, offer: &[u8], line: [u8; 32]) -> Result<(DeviceId, Vec<u8>)> {
        ensure!(self.guide.is_some(), "{}", t!("Away from home is turned off."));
        ensure!(self.letting_in(), "{}", t!("First choose Add a phone in Sidekid on your computer."));
        self.gone(from);
        ensure!(self.devices.len() < MOST_DEVICES && self.waiting.len() < MOST_WAITING, "{}", t!("There are too many devices. Remove one first."));
        let (key, answer) = proto::introduce(offer)?;
        // Two with the same code would be a strange coincidence. Then neither the parent nor we can tell them apart.
        ensure!(self.waiting.iter().all(|(_, w)| w.key.check() != key.check()), "try again");
        let name: String = name.trim().chars().filter(|c| !c.is_control()).take(40).collect();
        let id = key.id;
        self.waiting.push((from, Known { key, name, line, last_seen: 0, bell: None }));
        Ok((id, answer))
    }

    /// That connection is over, so its code is not on any screen any more.
    pub fn gone(&mut self, from: usize) -> bool {
        let before = self.waiting.len();
        self.waiting.retain(|(f, _)| *f != from);
        before != self.waiting.len()
    }

    /// The parent saw the same code on both screens. Gives the connection to tell, and what it needs to know.
    pub fn welcome(&mut self, id: &DeviceId) -> Result<(usize, [u8; 32], Guide)> {
        let at = self.waiting.iter().position(|(_, w)| w.key.id == *id).filter(|_| self.letting_in());
        let (Some(at), Some(guide)) = (at, self.guide.clone()) else { anyhow::bail!("{}", t!("That phone is no longer waiting. Choose Add a phone again.")) };
        let (from, new) = self.waiting.swap_remove(at);
        self.devices.push(new);
        // One at a time.
        self.letting_in = None;
        self.waiting.clear();
        Ok((from, sidekid_away::public(&self.identity.0), guide))
    }

    pub fn forget(&mut self, id: &DeviceId) {
        self.devices.retain(|d| d.key.id != *id);
    }

    pub fn find(&self, id: &DeviceId) -> Option<DeviceKey> {
        // With the door closed nobody is known, whatever gets through.
        self.guide.as_ref()?;
        self.devices.iter().find(|d| d.key.id == *id).map(|d| d.key.clone())
    }

    /// Whether that is worth keeping.
    pub fn seen(&mut self, id: &DeviceId, now: i64) -> bool {
        let Some(d) = self.devices.iter_mut().find(|d| d.key.id == *id) else { return false };
        let keep = now - d.last_seen > SEEN_AGAIN;
        d.last_seen = now;
        keep
    }

    pub fn name(&self, id: &DeviceId) -> String {
        self.devices.iter().find(|d| d.key.id == *id).map_or(String::new(), |d| d.name.clone())
    }

    /// Whether that is news. A phone that we do not know has no bell either.
    pub fn set_bell(&mut self, id: &DeviceId, bell: Option<Bell>) -> bool {
        let Some(d) = self.devices.iter_mut().find(|d| d.key.id == *id).filter(|d| d.bell != bell) else { return false };
        d.bell = bell;
        true
    }

    /// That phone can no longer ring.
    pub fn drop_bell(&mut self, bell: &Bell) {
        self.devices.iter_mut().filter(|d| d.bell.as_ref() == Some(bell)).for_each(|d| d.bell = None);
    }

    /// Everyone who can be made to ring. Nobody when the door is closed.
    pub fn bells(&self) -> Vec<Bell> {
        // Two with the same one are one phone, that was let in twice.
        let mut bells: Vec<Bell> = vec![];
        for bell in self.devices.iter().filter(|_| self.guide.is_some()).filter_map(|d| d.bell.clone()) {
            if !bells.contains(&bell) {
                bells.push(bell);
            }
        }
        bells
    }

    pub fn allowed(&self) -> Vec<[u8; 32]> {
        self.devices.iter().map(|d| d.line).collect()
    }

    /// `None` as long as there is nobody to open it for.
    pub fn door(&self) -> Option<Door> {
        let allowed = self.allowed();
        let guide = self.guide.clone().filter(|_| !allowed.is_empty())?;
        Some(Door { identity: self.identity.clone(), guide, allowed })
    }

    pub fn shown(&self, online: bool) -> proto::Away {
        let devices = self.devices.iter().map(|d| proto::Device { id: d.key.id, name: d.name.clone(), last_seen: d.last_seen });
        let waiting = self.waiting.iter().filter(|_| self.letting_in());
        let waiting = waiting.map(|(_, w)| proto::Waiting { id: w.key.id, name: w.name.clone(), check: w.key.check() });
        proto::Away {
            guide: self.guide.as_ref().map_or(String::new(), |g| g.url.clone()),
            online,
            letting_in: self.letting_in(),
            devices: devices.collect(),
            waiting: waiting.collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidekid_proto::Offer;

    fn guide() -> Option<Guide> {
        Some(Guide { url: "https://guide.example".into(), token: "t".repeat(64) })
    }

    /// Introduces a phone on that connection, and gives its key as the phone knows it.
    fn phone(a: &mut Away, from: usize) -> Result<DeviceKey> {
        let offer = Offer::new().unwrap();
        let (id, answer) = a.introduce(from, " phone\n", &offer.public, [from as u8; 32])?;
        offer.introduced(id, &answer)
    }

    #[test]
    fn only_the_device_that_a_parent_lets_in() {
        let mut a = Away::default();
        a.let_in();
        assert!(phone(&mut a, 1).is_err(), "closed");
        for wrong in ["http://guide.example", "guide.example", "", "https://", "https://no good"] {
            assert!(a.set_guide(Some(Guide { url: wrong.into(), token: "t".repeat(64) })).is_err(), "{wrong}");
        }
        assert!(a.set_guide(Some(Guide { url: "https://guide.example".into(), token: "short".into() })).is_err());
        a.set_guide(guide()).unwrap();

        // Two phones in the house. Introducing yourself is not enough: the parent picks the one with the right code.
        let (other, mine) = (phone(&mut a, 1).unwrap(), phone(&mut a, 2).unwrap());
        assert!(a.find(&mine.id).is_none() && a.door().is_none());
        let shown = a.shown(true);
        assert_eq!(shown.waiting.iter().map(|w| w.check.clone()).collect::<Vec<_>>(), [other.check(), mine.check()]);
        assert_eq!((shown.waiting[1].name.as_str(), shown.devices.len()), ("phone", 0));
        let (to, pc, _) = a.welcome(&mine.id).unwrap();
        assert!(to == 2 && a.find(&mine.id) == Some(mine.clone()) && a.door().unwrap().allowed == [[2; 32]]);
        // The other one is not, and neither is anyone after that.
        assert!(a.welcome(&other.id).is_err() && a.find(&other.id).is_none() && phone(&mut a, 3).is_err());

        // Removed is removed, until a parent does it all again.
        a.forget(&mine.id);
        assert!(a.find(&mine.id).is_none() && a.door().is_none() && phone(&mut a, 2).is_err());
        a.let_in();
        // The same connection again replaces what it said before, and leaving takes it back.
        let (first, second) = (phone(&mut a, 2).unwrap(), phone(&mut a, 2).unwrap());
        assert!(a.welcome(&first.id).is_err() && a.shown(true).waiting.len() == 1);
        assert!(a.gone(2) && a.welcome(&second.id).is_err());
        for from in 10..14 {
            phone(&mut a, from).unwrap();
        }
        assert!(phone(&mut a, 14).is_err(), "too many");
        // And it must be quick.
        a.let_in();
        let late = phone(&mut a, 2).unwrap();
        a.letting_in = Some(Instant::now());
        assert!(a.welcome(&late.id).is_err() && a.shown(true).waiting.is_empty() && phone(&mut a, 3).is_err());

        // Starting over: the same guide, and everyone out.
        a.let_in();
        let id = phone(&mut a, 2).unwrap().id;
        a.welcome(&id).unwrap();
        a.start_over();
        assert!(a.find(&id).is_none() && a.door().is_none() && !a.letting_in() && a.shown(true).guide == "https://guide.example");

        // Closed is closed, and after opening again nobody from before gets in.
        a.let_in();
        let id = phone(&mut a, 2).unwrap().id;
        a.welcome(&id).unwrap();
        a.set_guide(None).unwrap();
        assert!(a.find(&id).is_none() && a.door().is_none() && !a.letting_in());
        a.set_guide(guide()).unwrap();
        assert!(a.find(&id).is_none() && sidekid_away::public(&a.identity.0) != pc);
    }

    #[test]
    fn only_a_phone_that_is_in_can_ring() {
        let bell = |n| Bell { token: vec![n; 32], sandbox: false };
        let mut a = Away::default();
        a.set_guide(guide()).unwrap();
        let first = phone(&mut a, 1).unwrap().id;
        assert!(!a.set_bell(&first, Some(bell(1))) && a.bells().is_empty(), "not in yet");
        a.welcome(&first).unwrap();
        assert!(a.set_bell(&first, Some(bell(1))) && !a.set_bell(&first, Some(bell(1))), "only news is worth keeping");
        a.let_in();
        let second = phone(&mut a, 2).unwrap().id;
        a.welcome(&second).unwrap();
        a.set_bell(&second, Some(bell(1)));
        assert_eq!(a.bells(), [bell(1)], "the same phone, let in twice, rings once");
        a.set_bell(&second, Some(bell(2)));
        assert_eq!(a.bells(), [bell(1), bell(2)]);
        a.drop_bell(&bell(1));
        assert_eq!(a.bells(), [bell(2)]);
        a.forget(&second);
        assert!(a.bells().is_empty());
        // The list of before knows no bells.
        let old = serde_json::to_string(&a).unwrap().replace(r#","bell":null"#, "");
        assert!(!old.contains("bell") && serde_json::from_str::<Away>(&old).unwrap().find(&first).is_some());
    }

    #[test]
    fn a_damaged_list_lets_nobody_in() {
        let path = std::env::temp_dir().join(format!("sidekid-away-{}.json", std::process::id()));
        let mut a = Away::default();
        a.set_guide(guide()).unwrap();
        let id = phone(&mut a, 1).unwrap().id;
        a.save(&path).unwrap();
        assert!(Away::load(&path).welcome(&id).is_err(), "whoever waits is not kept");
        a.welcome(&id).unwrap();
        a.save(&path).unwrap();
        let back = Away::load(&path);
        assert!(back.find(&id).is_some() && !back.letting_in(), "a restart does not leave the door open for new ones");
        std::fs::write(&path, &std::fs::read(&path).unwrap()[..40]).unwrap();
        assert!(Away::load(&path).find(&id).is_none());
        std::fs::remove_file(&path).unwrap();
        assert!(a.save(std::path::Path::new("/nowhere/at/all.json")).is_err());
    }
}
