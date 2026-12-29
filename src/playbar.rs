//! The bar at the bottom: play and stop, the sound's shape, how loud, and the button that adds it to a kit.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::system_sound::SystemSound;
use crate::ui;
use digistiph_core::audio::{Outline, narrow_outline};
use digistiph_core::player::{Event, KeyPress, Player};
use digistiph_core::{format, fsx, settings};

pub struct PlayBar {
    pub widget: gtk::Box,
    player: Player,
    play: gtk::Button,
    wave: gtk::DrawingArea,
    name: gtk::Label,
    time: gtk::Label,
    /// Of each channel.
    outlines: RefCell<Vec<Outline>>,
    /// Which MIDI keyboards are heard, and what they play. Shown when there are any.
    pub midi: gtk::MenuButton,
    mute: gtk::Button,
    volume: gtk::Scale,
    system: Rc<SystemSound>,
    /// Silent by the user's wish.
    is_muted: Cell<bool>,
    pub add: gtk::Button,
    add_to: gtk::Label,
    /// The sound the bar is about.
    current: RefCell<Option<PathBuf>>,
    /// It was asked for, and plays or will as soon as it has been read.
    is_playing: Cell<bool>,
    is_ticking: Cell<bool>,
    /// The file is being read.
    is_waiting: Cell<bool>,
    pub on_error: RefCell<Option<Box<dyn Fn(String)>>>,
}

impl PlayBar {
    pub fn new() -> Rc<PlayBar> {
        let (player, events) = Player::start(settings::volume(), settings::is_muted(), settings::repeats());
        let play = gtk::Button::builder()
            .icon_name("media-playback-start-symbolic")
            .sensitive(false)
            .focus_on_click(false)
            .css_classes(["circular"])
            .build();
        ui::set_label(&play, &t!("player.play"));
        let repeat = gtk::ToggleButton::builder()
            .icon_name("media-playlist-repeat-symbolic")
            .action_name("win.repeat")
            .focus_on_click(false)
            .css_classes(["flat"])
            .build();
        ui::set_label(&repeat, &t!("player.repeat"));
        let wave = gtk::DrawingArea::builder()
            .hexpand(true)
            .height_request(68)
            .tooltip_text(t!("player.wave"))
            .accessible_role(gtk::AccessibleRole::Img)
            .build();
        wave.update_property(&[gtk::accessible::Property::Label(&t!("player.wave"))]);
        let name = gtk::Label::builder()
            .label(t!("player.nothing"))
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        let time = gtk::Label::builder().css_classes(["dim-label", "numeric"]).build();
        let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.05);
        volume.set_width_request(110);
        volume.set_value(settings::volume());
        ui::set_label(&volume, &t!("player.volume"));

        let text = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        text.append(&name);
        text.append(&time);
        let middle = gtk::Box::new(gtk::Orientation::Vertical, 2);
        middle.set_hexpand(true);
        middle.append(&text);
        middle.append(&wave);
        let widget = gtk::Box::builder()
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(8)
            .build();
        for w in [play.upcast_ref::<gtk::Widget>(), repeat.upcast_ref()] {
            w.set_valign(gtk::Align::Center);
            widget.append(w);
        }
        let midi = gtk::MenuButton::builder()
            .icon_name("input-keyboard-symbolic")
            .valign(gtk::Align::Center)
            .direction(gtk::ArrowType::Up)
            .visible(false)
            .css_classes(["flat"])
            .build();
        ui::set_label(&midi, &t!("midi.title"));
        widget.append(&midi);
        widget.append(&middle);
        let mute = gtk::Button::builder()
            .action_name("win.mute")
            .focus_on_click(false)
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let loud = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        loud.append(&mute);
        loud.append(&volume);
        widget.append(&loud);

        let add_to = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .max_width_chars(14)
            .css_classes(["caption"])
            .build();
        let line = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).build();
        line.append(&gtk::Image::from_icon_name("list-add-symbolic"));
        line.append(&gtk::Label::builder().label(t!("player.add")).css_classes(["title-4"]).build());
        let words = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .margin_start(6)
            .margin_end(6)
            .build();
        words.append(&line);
        words.append(&add_to);
        let add = gtk::Button::builder()
            .child(&words)
            .action_name("win.add-heard")
            .width_request(130)
            .height_request(64)
            .valign(gtk::Align::Center)
            .css_classes(["suggested-action"])
            .build();
        widget.append(&add);

        let bar = Rc::new_cyclic(|weak: &std::rc::Weak<PlayBar>| {
            let weak = weak.clone();
            let system = SystemSound::new(move || {
                if let Some(b) = weak.upgrade() {
                    b.show_loudness();
                }
            });
            PlayBar {
                widget,
                player,
                play,
                wave,
                name,
                time,
                outlines: RefCell::default(),
                midi,
                mute,
                volume,
                system,
                is_muted: Cell::new(settings::is_muted()),
                add,
                add_to,
                current: RefCell::default(),
                is_playing: Cell::new(false),
                is_ticking: Cell::new(false),
                is_waiting: Cell::new(false),
                on_error: RefCell::default(),
            }
        });
        bar.show_loudness();
        let weak = Rc::downgrade(&bar);
        // Written once the slider rests, not at each step of it.
        let rest = ui::Rest::default();
        bar.volume.connect_value_changed(move |v| {
            let Some(b) = weak.upgrade() else { return };
            let value = v.value();
            b.player.set_volume(value);
            // Who turns it up wants to hear it.
            b.set_muted(false);
            rest.after(500, move || settings::set_volume(value));
        });
        let weak = Rc::downgrade(&bar);
        bar.wave.set_draw_func(move |area, cr, w, h| {
            if let Some(b) = weak.upgrade() {
                b.draw(area, cr, f64::from(w), f64::from(h));
            }
        });
        let weak = Rc::downgrade(&bar);
        bar.play.connect_clicked(move |_| {
            if let Some(b) = weak.upgrade() {
                b.play_or_stop();
            }
        });
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(&bar);
        click.connect_pressed(move |_, _, x, _| {
            let Some(b) = weak.upgrade() else { return };
            let position = x / f64::from(b.wave.width().max(1));
            if !b.current().is_some_and(|c| b.player.seek(&c, position)) {
                b.play_current(position);
            }
        });
        bar.wave.add_controller(click);
        let weak = Rc::downgrade(&bar);
        glib::spawn_future_local(async move {
            while let Ok(event) = events.recv().await {
                let Some(b) = weak.upgrade() else { return };
                b.hear(event);
            }
        });
        bar
    }

    fn hear(self: &Rc<Self>, event: Event) {
        let is_current = |p: &Path| self.current.borrow().as_deref() == Some(p);
        match event {
            Event::SoundRead { path, outlines, seconds, is_cut } if is_current(&path) => {
                self.outlines.replace(outlines);
                let mut time = format::duration(seconds);
                if is_cut {
                    time = format!("{time} ({})", t!("player.cut"));
                }
                self.time.set_text(&time);
                self.is_waiting.set(false);
                self.wave.queue_draw();
                self.follow();
            }
            Event::ReadFailed { path, error } if is_current(&path) => {
                self.is_waiting.set(false);
                self.set_playing(false);
                let name = fsx::name_of(&path);
                self.fail(t!("window.play_failed", name = name, error = error));
            }
            Event::NoSoundCard(error) => {
                self.set_playing(false);
                self.fail(t!("player.no_card", error = error));
            }
            _ => {}
        }
    }

    fn set_muted(&self, on: bool) {
        if self.is_muted.replace(on) != on {
            self.player.set_muted(on);
            settings::set_muted(on);
        }
        self.show_loudness();
    }

    /// A click on the loudspeaker: silences Digistiph, or makes it heard again, also if it was the computer's
    /// sound that was off.
    pub fn mute_or_not(&self) {
        if self.system.is_muted() {
            self.system.unmute();
            self.set_muted(false);
        } else {
            self.set_muted(!self.is_muted.get());
        }
    }

    /// What makes room in a narrow window: the slider goes, the loudspeaker beside it stays.
    pub fn set_up_narrow(&self, narrow: &adw::Breakpoint) {
        narrow.add_setter(&self.volume, "visible", Some(&false.to_value()));
        narrow.add_setter(&self.add, "width-request", Some(&(-1).to_value()));
    }

    /// Shows how loud it is, and whether anything can be heard at all.
    fn show_loudness(&self) {
        let is_silent = self.is_muted.get() || self.system.is_muted();
        let icon = match self.volume.value() {
            _ if is_silent => "audio-volume-muted-symbolic",
            v if v < 0.34 => "audio-volume-low-symbolic",
            v if v < 0.67 => "audio-volume-medium-symbolic",
            _ => "audio-volume-high-symbolic",
        };
        self.mute.set_icon_name(icon);
        let label = if self.system.is_muted() {
            t!("player.unmute_system")
        } else if self.is_muted.get() {
            t!("player.unmute")
        } else {
            t!("player.mute")
        };
        ui::set_label(&self.mute, &label);
        // (The icon stands out, and the slider steps back.)
        ui::mark_on(&self.mute, is_silent);
        self.volume.set_opacity(if is_silent { 0.4 } else { 1.0 });
    }

    /// How far that has come, 0 to 1. None: it doesn't play.
    fn position(&self) -> Option<f64> {
        self.player.position(self.current.borrow().as_deref()?)
    }

    /// The sound that the bar is about.
    pub fn current(&self) -> Option<PathBuf> {
        self.current.borrow().clone()
    }

    /// Says where the button adds sounds: to the open kit or pack, if any.
    pub fn show_add(&self, open: Option<&str>) {
        let (short, long) = match open {
            Some(name) => (t!("player.add_to", name = name), t!("player.add_to_this", name = name)),
            None => (t!("player.add_to_any"), t!("player.add_to_which")),
        };
        self.add_to.set_text(&short);
        ui::set_label(&self.add, &long);
    }

    fn fail(&self, text: String) {
        if let Some(f) = self.on_error.borrow().as_ref() {
            f(text);
        }
    }

    fn set_playing(&self, on: bool) {
        self.is_playing.set(on);
        let (icon, label) = if on {
            ("media-playback-stop-symbolic", t!("player.stop"))
        } else {
            ("media-playback-start-symbolic", t!("player.play"))
        };
        self.play.set_icon_name(icon);
        ui::set_label(&self.play, &label);
        self.wave.queue_draw();
    }

    /// Draws where it has come to while it plays.
    fn follow(self: &Rc<Self>) {
        if !self.is_playing.get() || self.is_ticking.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        self.wave.add_tick_callback(move |wave, _| {
            let Some(b) = weak.upgrade() else { return glib::ControlFlow::Break };
            wave.queue_draw();
            if b.is_playing.get()
                && (b.is_waiting.get() || b.player.is_key_waiting() || b.position().is_some())
            {
                return glib::ControlFlow::Continue;
            }
            b.is_ticking.set(false);
            b.set_playing(false);
            glib::ControlFlow::Break
        });
    }

    fn set_current(&self, path: &Path) {
        if self.current.borrow().as_deref() != Some(path) {
            self.outlines.borrow_mut().clear();
            self.time.set_text("");
        }
        self.current.replace(Some(path.to_path_buf()));
        self.name.set_text(&fsx::stem_of(path));
        self.is_waiting.set(true);
        self.play.set_sensitive(true);
    }

    pub fn play(self: &Rc<Self>, path: &Path) {
        self.play_from(path, 0.0);
    }

    fn play_from(self: &Rc<Self>, path: &Path, position: f64) {
        self.set_current(path);
        self.player.play(path, position);
        self.set_playing(true);
        self.follow();
    }

    /// Shows a sound without playing it.
    pub fn show(&self, path: &Path) {
        self.set_current(path);
        self.player.stop();
        self.player.read_outline(path);
        self.set_playing(false);
    }

    /// What the keys play is read, so that it is heard at once: the open kit's sounds, and the notes of a group.
    pub fn set_keys(&self, kit: Vec<PathBuf>, instrument: Vec<PathBuf>) {
        self.player.preload(kit, instrument);
    }

    /// A key goes down that plays this sound, along with those of the other keys.
    pub fn strike(self: &Rc<Self>, path: &Path, key: KeyPress) {
        let is_same = self.current.borrow().as_deref() == Some(path);
        let is_read = self.player.press_key(path, key);
        // (It may have been stopped before it was read.)
        if !is_same || !is_read || self.outlines.borrow().is_empty() && !self.is_waiting.get() {
            self.set_current(path);
            self.player.read_outline(path);
        }
        self.set_playing(true);
        self.follow();
    }

    pub fn release(&self, is_let_go: impl Fn(u32) -> bool) {
        self.player.release_keys(is_let_go);
    }

    pub fn play_again(self: &Rc<Self>) {
        self.play_current(0.0);
    }

    fn play_current(self: &Rc<Self>, position: f64) {
        let current = self.current.borrow().clone();
        if let Some(path) = current {
            self.play_from(&path, position);
        }
    }

    pub fn play_or_stop(self: &Rc<Self>) {
        if self.is_playing.get() {
            self.player.stop();
            self.is_waiting.set(false);
            self.set_playing(false);
        } else {
            self.play_again();
        }
    }

    pub fn set_repeats(&self, on: bool) {
        self.player.set_repeats(on);
    }

    fn draw(&self, area: &gtk::DrawingArea, cr: &gtk::cairo::Context, w: f64, h: f64) {
        let outlines = self.outlines.borrow();
        let colour = area.color();
        let position = self.position().filter(|_| self.is_playing.get());
        let set = |alpha: f64| {
            let c = |v: f32| f64::from(v);
            cr.set_source_rgba(c(colour.red()), c(colour.green()), c(colour.blue()), alpha);
        };
        // One below the other: left and right, of a sound in stereo.
        let lanes = outlines.len().max(1);
        let gap = if lanes > 1 { 3.0 } else { 0.0 };
        let lane = (h + gap) / lanes as f64 - gap;
        for nr in 0..lanes {
            let middle = nr as f64 * (lane + gap) + lane / 2.0;
            set(0.25);
            cr.rectangle(0.0, middle - 0.5, w, 1.0);
            let _ = cr.fill();
            let outline = outlines.get(nr).map_or(&[][..], |o| &o[..]);
            let bars: Vec<(f64, f64, f64)> = narrow_outline(outline, w as usize)
                .enumerate()
                .map(|(x, (lo, hi))| (x as f64, f64::from(hi) * lane / 2.0, f64::from(-lo) * lane / 2.0))
                .collect();
            // What has been played is drawn fully, the rest fainter.
            let played = position.map_or(bars.len(), |p| bars.partition_point(|(x, ..)| *x <= p * w));
            for (bars, alpha) in [(&bars[..played], 0.85), (&bars[played..], 0.4)] {
                set(alpha);
                for (x, up, down) in bars {
                    cr.rectangle(*x, middle - up, 1.0, (up + down).max(1.0));
                }
                let _ = cr.fill();
            }
        }
        if let Some(p) = position {
            set(1.0);
            cr.rectangle((p * w).round() - 1.0, 0.0, 2.0, h);
            let _ = cr.fill();
        }
    }
}
