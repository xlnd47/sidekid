//! The icon in the menu bar, or next to the clock on Windows.

use crate::os::{self, Place};
use anyhow::Result;
use sidekid_lang::t;
use tray_icon::menu::{Menu, MenuId, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

/// Orange: the time is almost up.
const SOON: [u8; 3] = [0xF2, 0x7B, 0x1B];

pub struct Tray {
    icon: TrayIcon,
    pub open: MenuId,
    pub quit: MenuId,
    items: (MenuItem, MenuItem),
    shown: (String, bool),
}

impl Tray {
    pub fn new() -> Result<Self> {
        let menu = Menu::new();
        let open = MenuItem::new(t!("Open the window"), true, None);
        let quit = MenuItem::new(t!("Quit Sidekid"), true, None);
        menu.append_items(&[&open, &quit])?;
        let icon = TrayIconBuilder::new()
            .with_icon(gamepad(os::ICON)?)
            .with_tooltip("Sidekid")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?;
        draw(&icon, false);
        Ok(Self { icon, open: open.id().clone(), quit: quit.id().clone(), items: (open.clone(), quit.clone()), shown: (String::new(), false) })
    }

    pub fn speak(&self) {
        self.items.0.set_text(t!("Open the window"));
        self.items.1.set_text(t!("Quit Sidekid"));
    }

    /// `soon`: time is almost up, then the icon turns another colour.
    pub fn show(&mut self, text: &str, soon: bool) {
        if self.shown.0 != text {
            // Windows has no text next to the clock, but does show this when you point at the icon.
            self.icon.set_title(Some(format!(" {text}")));
            let _ = self.icon.set_tooltip(Some(if text.is_empty() { "Sidekid".into() } else { format!("Sidekid: {text}") }));
        }
        if self.shown.1 != soon {
            draw(&self.icon, soon);
        }
        self.shown = (text.into(), soon);
    }

    /// Where our icon is, in physical pixels.
    pub fn place(&self) -> Option<Place> {
        let r = self.icon.rect()?;
        let (width, height) = (r.size.width as f64, r.size.height as f64);
        Some(Place { x: r.position.x + width / 2.0, top: r.position.y, bottom: r.position.y + height })
    }
}

fn draw(icon: &TrayIcon, soon: bool) {
    let Ok(image) = gamepad(if soon { SOON } else { os::ICON }) else { return };
    // macOS makes a template white or black by itself, to fit the menu bar.
    #[cfg(target_os = "macos")]
    if !soon {
        let _ = icon.set_icon_templated(Some(image));
        return;
    }
    let _ = icon.set_icon(Some(image));
}

/// A game controller, drawn so no separate file has to ship.
fn gamepad(rgb: [u8; 3]) -> Result<Icon> {
    const W: i32 = 48;
    const H: i32 = 36;
    let mut px = Vec::with_capacity((W * H * 4) as usize);
    let cover = |d: f32| (0.5 - d).clamp(0.0, 1.0);
    let bar = |x: f32, y: f32, cx: f32, cy: f32, w: f32, h: f32| (x - cx).abs().max(0.0).max((y - cy).abs() * w / h) - w;
    for y in 0..H {
        for x in 0..W {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // Outline: a rounded rectangle 3 pixels thick.
            let (qx, qy) = ((fx - 24.0).abs() - 11.0, (fy - 18.0).abs() - 1.0);
            let body = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - 11.0;
            let ring = (body + 1.6).abs() - 1.6;
            let pad = bar(fx, fy, 16.0, 18.0, 5.0, 1.5).min(bar(fy, fx, 18.0, 16.0, 5.0, 1.5));
            let dots = (fx - 30.0).hypot(fy - 20.5).min((fx - 35.0).hypot(fy - 15.5)) - 2.2;
            let a = cover(ring).max(cover(pad)).max(cover(dots));
            px.extend_from_slice(&[rgb[0], rgb[1], rgb[2], (a * 255.0) as u8]);
        }
    }
    Ok(Icon::from_rgba(px, W as u32, H as u32)?)
}
