//! The bar at the bottom: play and stop, the sound's shape, how loud.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::player::{Event, Player};
use crate::{format, fsx, settings, ui};

pub struct PlayBar {
    pub widget: gtk::Box,
    player: Player,
    play: gtk::Button,
    wave: gtk::DrawingArea,
    name: gtk::Label,
    time: gtk::Label,
    outline: RefCell<Vec<(f32, f32)>>,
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
        let (player, events) = Player::start(settings::volume(), settings::repeats());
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
            .height_request(56)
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
        widget.append(&middle);
        widget.append(&gtk::Image::from_icon_name("audio-volume-high-symbolic"));
        widget.append(&volume);

        let bar = Rc::new(PlayBar {
            widget,
            player,
            play,
            wave,
            name,
            time,
            outline: RefCell::default(),
            current: RefCell::default(),
            is_playing: Cell::new(false),
            is_ticking: Cell::new(false),
            is_waiting: Cell::new(false),
            on_error: RefCell::default(),
        });
        let weak = Rc::downgrade(&bar);
        // Written once the slider rests, not at each step of it.
        let rest = ui::Rest::default();
        volume.connect_value_changed(move |v| {
            let Some(b) = weak.upgrade() else { return };
            let value = v.value();
            b.player.set_volume(value);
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
            if b.player.position().is_some() {
                b.player.go_to(position);
            } else {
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
            Event::Ready { path, outline, seconds, is_cut } if is_current(&path) => {
                self.outline.replace(outline);
                let mut time = format::length(seconds);
                if is_cut {
                    time = format!("{time} ({})", t!("player.cut"));
                }
                self.time.set_text(&time);
                self.is_waiting.set(false);
                self.wave.queue_draw();
                self.follow();
            }
            Event::Failed { path, error } if is_current(&path) => {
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
            if b.is_playing.get() && (b.is_waiting.get() || b.player.position().is_some()) {
                return glib::ControlFlow::Continue;
            }
            b.is_ticking.set(false);
            b.set_playing(false);
            glib::ControlFlow::Break
        });
    }

    fn set_current(&self, path: &Path) {
        if self.current.borrow().as_deref() != Some(path) {
            self.outline.borrow_mut().clear();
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
        self.player.show(path);
        self.set_playing(false);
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
        let outline = self.outline.borrow();
        let colour = area.color();
        let position = self.player.position().filter(|_| self.is_playing.get());
        let set = |alpha: f64| {
            let c = |v: f32| f64::from(v);
            cr.set_source_rgba(c(colour.red()), c(colour.green()), c(colour.blue()), alpha);
        };
        set(0.25);
        cr.rectangle(0.0, h / 2.0 - 0.5, w, 1.0);
        let _ = cr.fill();
        let columns = w as usize;
        for x in 0..columns.min(if outline.is_empty() { 0 } else { columns }) {
            let (from, to) = (x * outline.len() / columns, (x + 1) * outline.len() / columns);
            let part = &outline[from..to.max(from + 1).min(outline.len())];
            let (lo, hi) = part.iter().fold((0.0f32, 0.0f32), |(l, m), (a, b)| (l.min(*a), m.max(*b)));
            let (top, bottom) =
                ((1.0 - f64::from(hi.min(1.0))) * h / 2.0, (1.0 - f64::from(lo.max(-1.0))) * h / 2.0);
            // What has been played is drawn fully, the rest fainter.
            set(if position.is_none_or(|p| x as f64 <= p * w) { 0.85 } else { 0.4 });
            cr.rectangle(x as f64, top, 1.0, (bottom - top).max(1.0));
            let _ = cr.fill();
        }
        if let Some(p) = position {
            set(1.0);
            cr.rectangle((p * w).round() - 1.0, 0.0, 2.0, h);
            let _ = cr.fill();
        }
    }
}
