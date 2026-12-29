//! The bar at the bottom: play and stop, the sound's shape, how loud, and the button that adds it to a kit.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::system_sound::SystemSound;
use crate::ui;
use digistiph_core::audio::{Outline, resize_outline};
use digistiph_core::player::{Event, KeyPress, Player};
use digistiph_core::{format, fsx, settings};

pub struct PlayBar {
    pub widget: gtk::Box,
    player: Player,
    play_button: gtk::Button,
    waveform: gtk::DrawingArea,
    name_label: gtk::Label,
    time_label: gtk::Label,
    /// The outline of each channel of the current sound. Empty until it has been read.
    outlines: RefCell<Vec<Outline>>,
    /// Opens the choice of which MIDI keyboards are heard, and what they play. Hidden when there are no keyboards.
    pub midi_button: gtk::MenuButton,
    mute_button: gtk::Button,
    volume_slider: gtk::Scale,
    system_sound: Rc<SystemSound>,
    /// The user has muted Digistiph. (The computer's own sound can be off too: see `system_sound`.)
    is_muted: Cell<bool>,
    pub add_button: gtk::Button,
    add_target_label: gtk::Label,
    /// The sound the bar is about.
    current_path: RefCell<Option<PathBuf>>,
    /// The sound plays, or will as soon as it has been read.
    is_playing: Cell<bool>,
    is_redrawing: Cell<bool>,
    /// The file is being read.
    is_reading: Cell<bool>,
    pub on_error: RefCell<Option<Box<dyn Fn(String)>>>,
}

impl PlayBar {
    pub fn new() -> Rc<PlayBar> {
        let (player, events) =
            Player::start(settings::volume(), settings::is_muted(), settings::is_repeating());
        let play_button = gtk::Button::builder()
            .icon_name("media-playback-start-symbolic")
            .sensitive(false)
            .focus_on_click(false)
            .css_classes(["circular"])
            .build();
        ui::set_tooltip_and_label(&play_button, &t!("player.play"));
        let repeat_button = gtk::ToggleButton::builder()
            .icon_name("media-playlist-repeat-symbolic")
            .action_name("win.repeat")
            .focus_on_click(false)
            .css_classes(["flat"])
            .build();
        ui::set_tooltip_and_label(&repeat_button, &t!("player.repeat"));
        let waveform = gtk::DrawingArea::builder()
            .hexpand(true)
            .height_request(68)
            .tooltip_text(t!("player.wave"))
            .accessible_role(gtk::AccessibleRole::Img)
            .build();
        waveform.update_property(&[gtk::accessible::Property::Label(&t!("player.wave"))]);
        let name_label = gtk::Label::builder()
            .label(t!("player.nothing"))
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        let time_label = gtk::Label::builder().css_classes(["dim-label", "numeric"]).build();
        let volume_slider = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.05);
        volume_slider.set_width_request(110);
        volume_slider.set_value(settings::volume());
        ui::set_tooltip_and_label(&volume_slider, &t!("player.volume"));

        let text_line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        text_line.append(&name_label);
        text_line.append(&time_label);
        let middle = gtk::Box::new(gtk::Orientation::Vertical, 2);
        middle.set_hexpand(true);
        middle.append(&text_line);
        middle.append(&waveform);
        let widget = gtk::Box::builder()
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(8)
            .build();
        for button in [play_button.upcast_ref::<gtk::Widget>(), repeat_button.upcast_ref()] {
            button.set_valign(gtk::Align::Center);
            widget.append(button);
        }
        let midi_button = gtk::MenuButton::builder()
            .icon_name("input-keyboard-symbolic")
            .valign(gtk::Align::Center)
            .direction(gtk::ArrowType::Up)
            .visible(false)
            .css_classes(["flat"])
            .build();
        ui::set_tooltip_and_label(&midi_button, &t!("midi.title"));
        widget.append(&midi_button);
        widget.append(&middle);
        let mute_button = gtk::Button::builder()
            .action_name("win.mute")
            .focus_on_click(false)
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let volume_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        volume_box.append(&mute_button);
        volume_box.append(&volume_slider);
        widget.append(&volume_box);

        let add_target_label = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .max_width_chars(14)
            .css_classes(["caption"])
            .build();
        let add_button_line = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).build();
        add_button_line.append(&gtk::Image::from_icon_name("list-add-symbolic"));
        add_button_line
            .append(&gtk::Label::builder().label(t!("player.add")).css_classes(["title-4"]).build());
        let add_button_content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .margin_start(6)
            .margin_end(6)
            .build();
        add_button_content.append(&add_button_line);
        add_button_content.append(&add_target_label);
        let add_button = gtk::Button::builder()
            .child(&add_button_content)
            .action_name("win.add-heard")
            .width_request(130)
            .height_request(64)
            .valign(gtk::Align::Center)
            .css_classes(["suggested-action"])
            .build();
        widget.append(&add_button);

        let bar = Rc::new_cyclic(|weak: &std::rc::Weak<PlayBar>| {
            let weak = weak.clone();
            let system_sound = SystemSound::new(move || {
                if let Some(bar) = weak.upgrade() {
                    bar.show_loudness();
                }
            });
            PlayBar {
                widget,
                player,
                play_button,
                waveform,
                name_label,
                time_label,
                outlines: RefCell::default(),
                midi_button,
                mute_button,
                volume_slider,
                system_sound,
                is_muted: Cell::new(settings::is_muted()),
                add_button,
                add_target_label,
                current_path: RefCell::default(),
                is_playing: Cell::new(false),
                is_redrawing: Cell::new(false),
                is_reading: Cell::new(false),
                on_error: RefCell::default(),
            }
        });
        bar.show_loudness();
        let weak = Rc::downgrade(&bar);
        // The volume is saved half a second after the slider stops, not at each step.
        let saving_delay = ui::DelayedCall::default();
        bar.volume_slider.connect_value_changed(move |slider| {
            let Some(bar) = weak.upgrade() else { return };
            let value = slider.value();
            bar.player.set_volume(value);
            // Whoever moves the slider wants to hear the sound.
            bar.set_muted(false);
            saving_delay.call_after(500, move || settings::set_volume(value));
        });
        let weak = Rc::downgrade(&bar);
        bar.waveform.set_draw_func(move |area, context, width, height| {
            if let Some(bar) = weak.upgrade() {
                bar.draw(area, context, f64::from(width), f64::from(height));
            }
        });
        let weak = Rc::downgrade(&bar);
        bar.play_button.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.play_or_stop();
            }
        });
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(&bar);
        click.connect_pressed(move |_, _, x, _| {
            let Some(bar) = weak.upgrade() else { return };
            let position = x / f64::from(bar.waveform.width().max(1));
            if !bar.current_path().is_some_and(|path| bar.player.seek(&path, position)) {
                bar.play_current_sound(position);
            }
        });
        bar.waveform.add_controller(click);
        let weak = Rc::downgrade(&bar);
        glib::spawn_future_local(async move {
            while let Ok(event) = events.recv().await {
                let Some(bar) = weak.upgrade() else { return };
                bar.handle_player_event(event);
            }
        });
        bar
    }

    fn handle_player_event(self: &Rc<Self>, event: Event) {
        let is_current = |event_path: &Path| self.current_path.borrow().as_deref() == Some(event_path);
        match event {
            Event::SoundRead { path, outlines, seconds, is_cut } if is_current(&path) => {
                self.outlines.replace(outlines);
                let mut time = format::duration(seconds);
                if is_cut {
                    time = format!("{time} ({})", t!("player.cut"));
                }
                self.time_label.set_text(&time);
                self.is_reading.set(false);
                self.waveform.queue_draw();
                self.redraw_while_playing();
            }
            Event::ReadFailed { path, error } if is_current(&path) => {
                self.is_reading.set(false);
                self.set_playing(false);
                let name = fsx::name_of(&path);
                self.report_error(t!("window.play_failed", name = name, error = error));
            }
            Event::NoSoundCard(error) => {
                self.set_playing(false);
                self.report_error(t!("player.no_card", error = error));
            }
            _ => {}
        }
    }

    fn set_muted(&self, is_on: bool) {
        if self.is_muted.replace(is_on) != is_on {
            self.player.set_muted(is_on);
            settings::set_muted(is_on);
        }
        self.show_loudness();
    }

    /// A click on the loudspeaker: silences Digistiph, or makes it heard again, also if it was the computer's
    /// sound that was off.
    pub fn toggle_mute(&self) {
        if self.system_sound.is_muted() {
            self.system_sound.unmute();
            self.set_muted(false);
        } else {
            self.set_muted(!self.is_muted.get());
        }
    }

    /// Makes room in a narrow window: the volume slider is hidden, but not the loudspeaker beside it, and the Add
    /// button can be narrower.
    pub fn add_narrow_setters(&self, breakpoint: &adw::Breakpoint) {
        breakpoint.add_setter(&self.volume_slider, "visible", Some(&false.to_value()));
        breakpoint.add_setter(&self.add_button, "width-request", Some(&(-1).to_value()));
    }

    /// Shows how loud it is, and whether anything can be heard at all.
    fn show_loudness(&self) {
        let is_silent = self.is_muted.get() || self.system_sound.is_muted();
        let icon = match self.volume_slider.value() {
            _ if is_silent => "audio-volume-muted-symbolic",
            volume if volume < 0.34 => "audio-volume-low-symbolic",
            volume if volume < 0.67 => "audio-volume-medium-symbolic",
            _ => "audio-volume-high-symbolic",
        };
        self.mute_button.set_icon_name(icon);
        let label = if self.system_sound.is_muted() {
            t!("player.unmute_system")
        } else if self.is_muted.get() {
            t!("player.unmute")
        } else {
            t!("player.mute")
        };
        ui::set_tooltip_and_label(&self.mute_button, &label);
        // (While nothing can be heard, the loudspeaker is marked and the slider is faint.)
        ui::mark_chosen(&self.mute_button, is_silent);
        self.volume_slider.set_opacity(if is_silent { 0.4 } else { 1.0 });
    }

    /// How far the current sound has played, 0 to 1. `None`: it isn't playing.
    fn position(&self) -> Option<f64> {
        self.player.position(self.current_path.borrow().as_deref()?)
    }

    /// The sound that the bar is about.
    pub fn current_path(&self) -> Option<PathBuf> {
        self.current_path.borrow().clone()
    }

    /// Shows on the Add button where it adds sounds. `collection_name`: the open kit or pack, if any.
    pub fn show_add_target(&self, collection_name: Option<&str>) {
        let (short, long) = match collection_name {
            Some(name) => (t!("player.add_to", name = name), t!("player.add_to_this", name = name)),
            None => (t!("player.add_to_any"), t!("player.add_to_which")),
        };
        self.add_target_label.set_text(&short);
        ui::set_tooltip_and_label(&self.add_button, &long);
    }

    fn report_error(&self, text: String) {
        if let Some(on_error) = self.on_error.borrow().as_ref() {
            on_error(text);
        }
    }

    fn set_playing(&self, is_on: bool) {
        self.is_playing.set(is_on);
        let (icon, label) = if is_on {
            ("media-playback-stop-symbolic", t!("player.stop"))
        } else {
            ("media-playback-start-symbolic", t!("player.play"))
        };
        self.play_button.set_icon_name(icon);
        ui::set_tooltip_and_label(&self.play_button, &label);
        self.waveform.queue_draw();
    }

    /// Draws the shape anew at each frame while the sound plays, so that the line that shows how far it has come moves.
    fn redraw_while_playing(self: &Rc<Self>) {
        if !self.is_playing.get() || self.is_redrawing.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        self.waveform.add_tick_callback(move |waveform, _| {
            let Some(bar) = weak.upgrade() else { return glib::ControlFlow::Break };
            waveform.queue_draw();
            if bar.is_playing.get()
                && (bar.is_reading.get() || bar.player.is_key_waiting() || bar.position().is_some())
            {
                return glib::ControlFlow::Continue;
            }
            bar.is_redrawing.set(false);
            bar.set_playing(false);
            glib::ControlFlow::Break
        });
    }

    fn set_current_sound(&self, path: &Path) {
        if self.current_path.borrow().as_deref() != Some(path) {
            self.outlines.borrow_mut().clear();
            self.time_label.set_text("");
        }
        self.current_path.replace(Some(path.to_path_buf()));
        self.name_label.set_text(&fsx::stem_of(path));
        self.is_reading.set(true);
        self.play_button.set_sensitive(true);
    }

    pub fn play(self: &Rc<Self>, path: &Path) {
        self.play_from(path, 0.0);
    }

    fn play_from(self: &Rc<Self>, path: &Path, position: f64) {
        self.set_current_sound(path);
        self.player.play(path, position);
        self.set_playing(true);
        self.redraw_while_playing();
    }

    /// Shows a sound without playing it.
    pub fn show_without_playing(&self, path: &Path) {
        self.set_current_sound(path);
        self.player.stop();
        self.player.read_outline(path);
        self.set_playing(false);
    }

    /// Reads the sounds that the keys play in advance, so that they are heard at once. `kit_paths`: the sounds of the
    /// open kit. `group_paths`: the notes of the chosen group.
    pub fn load_key_sounds(&self, kit_paths: Vec<PathBuf>, group_paths: Vec<PathBuf>) {
        self.player.preload(kit_paths, group_paths);
    }

    /// Plays this sound for a key that was pressed, along with the sounds of other keys that are down.
    pub fn press_key(self: &Rc<Self>, path: &Path, key: KeyPress) {
        let is_same = self.current_path.borrow().as_deref() == Some(path);
        let is_read = self.player.press_key(path, key);
        // (The outlines may be missing because the sound was stopped before it had been read. Then it is read again.)
        if !is_same || !is_read || self.outlines.borrow().is_empty() && !self.is_reading.get() {
            self.set_current_sound(path);
            self.player.read_outline(path);
        }
        self.set_playing(true);
        self.redraw_while_playing();
    }

    pub fn release_keys(&self, is_let_go: impl Fn(u32) -> bool) {
        self.player.release_keys(is_let_go);
    }

    pub fn play_from_start(self: &Rc<Self>) {
        self.play_current_sound(0.0);
    }

    fn play_current_sound(self: &Rc<Self>, position: f64) {
        let current_path = self.current_path.borrow().clone();
        if let Some(path) = current_path {
            self.play_from(&path, position);
        }
    }

    pub fn play_or_stop(self: &Rc<Self>) {
        if self.is_playing.get() {
            self.player.stop();
            self.is_reading.set(false);
            self.set_playing(false);
        } else {
            self.play_from_start();
        }
    }

    pub fn set_repeating(&self, is_on: bool) {
        self.player.set_repeating(is_on);
    }

    fn draw(&self, area: &gtk::DrawingArea, context: &gtk::cairo::Context, width: f64, height: f64) {
        let outlines = self.outlines.borrow();
        let colour = area.color();
        let position = self.position().filter(|_| self.is_playing.get());
        let set_alpha = |alpha: f64| {
            let to_f64 = |component: f32| f64::from(component);
            context.set_source_rgba(
                to_f64(colour.red()),
                to_f64(colour.green()),
                to_f64(colour.blue()),
                alpha,
            );
        };
        // The channels are drawn one below the other: in stereo, left above right.
        let lane_count = outlines.len().max(1);
        let gap = if lane_count > 1 { 3.0 } else { 0.0 };
        let lane_height = (height + gap) / lane_count as f64 - gap;
        for lane_index in 0..lane_count {
            let middle = lane_index as f64 * (lane_height + gap) + lane_height / 2.0;
            set_alpha(0.25);
            context.rectangle(0.0, middle - 0.5, width, 1.0);
            let _ = context.fill();
            let outline = outlines.get(lane_index).map_or(&[][..], |channel_outline| &channel_outline[..]);
            let columns: Vec<(f64, f64, f64)> = resize_outline(outline, width as usize)
                .enumerate()
                .map(|(x, (lowest, highest))| {
                    (x as f64, f64::from(highest) * lane_height / 2.0, f64::from(-lowest) * lane_height / 2.0)
                })
                .collect();
            // What has been played is drawn fully, the rest fainter.
            let played_count = position.map_or(columns.len(), |played_part| {
                columns.partition_point(|(x, ..)| *x <= played_part * width)
            });
            for (part_columns, alpha) in [(&columns[..played_count], 0.85), (&columns[played_count..], 0.4)] {
                set_alpha(alpha);
                for (x, up, down) in part_columns {
                    context.rectangle(*x, middle - up, 1.0, (up + down).max(1.0));
                }
                let _ = context.fill();
            }
        }
        if let Some(played_part) = position {
            set_alpha(1.0);
            context.rectangle((played_part * width).round() - 1.0, 0.0, 2.0, height);
            let _ = context.fill();
        }
    }
}
