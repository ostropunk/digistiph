//! The shapes of sounds in the grid: read a few at a time on threads of their own, those asked for last first,
//! and kept while the program runs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use crate::audio::{self, Outline};
use crate::fsx::lock;

/// The parts that a shape is drawn in.
const COLUMNS: usize = 80;
/// No more of a long sound is read for its shape.
const LONGEST_SECS: u32 = 60;
/// More than these aren't kept.
const MOST: usize = 20_000;

/// The outline of each channel; none for a file that can't be read.
type Shape = Rc<Vec<Outline>>;

/// What is to be read, the next one last. `None`: nothing more will be.
type Queue = Arc<(Mutex<Option<Vec<PathBuf>>>, Condvar)>;

pub struct Shapes {
    known: RefCell<HashMap<PathBuf, Shape>>,
    /// The tiles that wait for each.
    waiting: RefCell<HashMap<PathBuf, Vec<glib::WeakRef<Picture>>>>,
    /// Those on screen, and just off it.
    showing: RefCell<Vec<glib::WeakRef<Picture>>>,
    queue: Queue,
}

impl Drop for Shapes {
    fn drop(&mut self) {
        lock(&self.queue.0).take();
        self.queue.1.notify_all();
    }
}

impl Shapes {
    pub fn new() -> Rc<Shapes> {
        let queue: Queue = Arc::new((Mutex::new(Some(vec![])), Condvar::new()));
        let (tell, told) = async_channel::unbounded::<(PathBuf, Vec<Outline>)>();
        for _ in 0..2 {
            let (queue, tell) = (queue.clone(), tell.clone());
            let work = move || {
                while let Some(path) = next(&queue) {
                    let sound = audio::read(&path, LONGEST_SECS);
                    let shape = sound.map(|s| audio::outlines(&s, COLUMNS)).unwrap_or_default();
                    if tell.send_blocking((path, shape)).is_err() {
                        return;
                    }
                }
            };
            std::thread::Builder::new().name("digistiph-shapes".into()).spawn(work).expect("a thread");
        }
        let shapes = Rc::new(Shapes {
            known: RefCell::default(),
            waiting: RefCell::default(),
            showing: RefCell::default(),
            queue,
        });
        let weak = Rc::downgrade(&shapes);
        glib::spawn_future_local(async move {
            while let Ok((path, shape)) = told.recv().await {
                let Some(s) = weak.upgrade() else { return };
                s.has_come(path, Rc::new(shape));
            }
        });
        shapes
    }

    fn has_come(&self, path: PathBuf, shape: Shape) {
        for picture in
            self.waiting.borrow_mut().remove(&path).into_iter().flatten().filter_map(|p| p.upgrade())
        {
            picture.put(&path, &shape);
        }
        // (One that couldn't be read may be another time: it isn't there, or is still being copied.)
        if shape.is_empty() {
            return;
        }
        let mut known = self.known.borrow_mut();
        if known.len() >= MOST {
            known.clear();
        }
        known.insert(path, shape);
    }

    /// Has `picture` show these sounds, as soon as they have been read.
    pub fn show(&self, picture: &Picture, look: Look, sounds: Vec<PathBuf>) {
        self.forget(picture);
        picture.begin(look, sounds.clone());
        self.showing.borrow_mut().push(picture.downgrade());
        for path in sounds {
            let known = self.known.borrow().get(&path).cloned();
            match known {
                Some(shape) => picture.put(&path, &shape),
                None => self.ask(picture, path),
            }
        }
    }

    fn ask(&self, picture: &Picture, path: PathBuf) {
        self.waiting.borrow_mut().entry(path.clone()).or_default().push(picture.downgrade());
        if let Some(todo) = lock(&self.queue.0).as_mut() {
            todo.retain(|p| *p != path);
            todo.push(path);
        }
        self.queue.1.notify_one();
    }

    /// Reads the shapes again, for files may have changed: of those on screen now, the others when they show.
    pub fn read_again(&self) {
        self.known.borrow_mut().clear();
        for picture in self.showing.borrow().iter().filter_map(|p| p.upgrade()) {
            let sounds: Vec<PathBuf> = picture.imp().sounds.borrow().iter().map(|(p, _)| p.clone()).collect();
            sounds.into_iter().for_each(|path| self.ask(&picture, path));
        }
    }

    /// The picture has gone off the screen: what only it waited for needn't be read.
    pub fn forget(&self, picture: &Picture) {
        self.showing.borrow_mut().retain(|p| p.upgrade().is_some_and(|p| p != *picture));
        let mut waiting = self.waiting.borrow_mut();
        let mut unwanted = vec![];
        for (path, _) in picture.imp().sounds.borrow().iter() {
            let Some(all) = waiting.get_mut(path) else { continue };
            all.retain(|p| p.upgrade().is_some_and(|p| p != *picture));
            if all.is_empty() {
                waiting.remove(path);
                unwanted.push(path.clone());
            }
        }
        if let Some(todo) = lock(&self.queue.0).as_mut().filter(|_| !unwanted.is_empty()) {
            todo.retain(|p| !unwanted.contains(p));
        }
    }
}

/// Waits for something to read.
fn next(queue: &Queue) -> Option<PathBuf> {
    let mut todo = lock(&queue.0);
    loop {
        if let Some(path) = todo.as_mut()?.pop() {
            return Some(path);
        }
        todo = queue.1.wait(todo).unwrap_or_else(|e| e.into_inner());
    }
}

/// What a tile of the grid looks like.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Look {
    /// One shape.
    #[default]
    Sound,
    /// A folder with four on it.
    Folder,
    /// Four beside each other: a kit or pack.
    Collection,
}

glib::wrapper! {
    /// The picture on a tile: a sound's shape, or a folder, kit or pack with the shapes of four of its sounds.
    pub struct Picture(ObjectSubclass<picture::Picture>) @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Picture {
    pub fn new() -> Picture {
        glib::Object::new()
    }

    fn begin(&self, look: Look, sounds: Vec<PathBuf>) {
        self.imp().look.set(look);
        self.imp().sounds.replace(sounds.into_iter().map(|path| (path, None)).collect());
        self.queue_draw();
    }

    fn put(&self, path: &PathBuf, shape: &Shape) {
        for (_, place) in self.imp().sounds.borrow_mut().iter_mut().filter(|(p, _)| p == path) {
            *place = Some(shape.clone());
        }
        self.queue_draw();
    }
}

mod picture {
    use super::*;
    use gtk::{gdk, graphene, gsk};
    use std::cell::Cell;

    pub const WIDTH: i32 = 176;
    pub const HEIGHT: i32 = 120;

    #[derive(Default)]
    pub struct Picture {
        pub look: Cell<Look>,
        /// The sounds it is of, and the shapes of those that have been read.
        pub sounds: RefCell<Vec<(PathBuf, Option<Shape>)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Picture {
        const NAME: &'static str = "DigistiphPicture";
        type Type = super::Picture;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Picture {}

    fn block(snapshot: &gtk::Snapshot, at: &graphene::Rect, radius: f32, colour: &gdk::RGBA) {
        snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(*at, radius));
        snapshot.append_color(colour, at);
        snapshot.pop();
    }

    /// A channel as bars from the middle, up and down.
    fn draw_channel(snapshot: &gtk::Snapshot, at: &graphene::Rect, outline: &Outline, colour: &gdk::RGBA) {
        let bars = ((at.width() / 2.0) as usize).clamp(1, COLUMNS).min(outline.len());
        let (step, half) = (at.width() / bars as f32, at.height() / 2.0);
        for (i, (lo, hi)) in audio::narrowed(outline, bars).enumerate() {
            let (x, y) = (at.x() + i as f32 * step, at.y() + half - hi * half);
            let bar = graphene::Rect::new(x, y, (step - 0.6).max(0.8), ((hi - lo) * half).max(1.0));
            snapshot.append_color(colour, &bar);
        }
    }

    /// All channels, one below the other.
    fn draw_shape(snapshot: &gtk::Snapshot, at: &graphene::Rect, shape: &[Outline], colour: &gdk::RGBA) {
        let lane = at.height() / shape.len().max(1) as f32;
        let gap = if shape.len() > 1 { 2.0 } else { 0.0 };
        for (i, outline) in shape.iter().enumerate() {
            let at = graphene::Rect::new(at.x(), at.y() + i as f32 * lane, at.width(), (lane - gap).max(1.0));
            draw_channel(snapshot, &at, outline, colour);
        }
    }

    impl WidgetImpl for Picture {
        fn measure(&self, side: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let size = if side == gtk::Orientation::Horizontal { WIDTH } else { HEIGHT };
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (width, height) = (widget.width() as f32, WidgetExt::height(&*widget) as f32);
            let left = ((width - WIDTH as f32) / 2.0).max(0.0);
            let (w, h) = (width.min(WIDTH as f32), height.min(HEIGHT as f32));
            let ink = widget.color();
            let faint = |alpha: f32| ink.with_alpha(alpha);
            let sounds = self.sounds.borrow();
            let shape = |i: usize| sounds.get(i).and_then(|(_, s)| s.as_deref()).map_or(&[][..], |s| &s[..]);
            if self.look.get() == Look::Sound {
                let card = graphene::Rect::new(left, 0.0, w, h);
                block(snapshot, &card, 10.0, &faint(0.07));
                draw_shape(snapshot, &card.inset_r(10.0, 12.0), shape(0), &faint(0.85));
                return;
            }
            let accent = adw::StyleManager::default().accent_color_rgba();
            let is_folder = self.look.get() == Look::Folder;
            let top = if is_folder { 12.0 } else { 0.0 };
            if is_folder {
                // The folder's tab, which its front lies over.
                block(
                    snapshot,
                    &graphene::Rect::new(left, 0.0, w * 0.4, 30.0),
                    7.0,
                    &accent.with_alpha(0.75),
                );
            }
            let body = graphene::Rect::new(left, top, w, h - top);
            block(snapshot, &body, 10.0, &if is_folder { accent.with_alpha(0.45) } else { faint(0.1) });
            let (gap, inner) = (6.0, body.inset_r(8.0, 8.0));
            let (cw, ch) = ((inner.width() - gap) / 2.0, (inner.height() - gap) / 2.0);
            for i in 0..sounds.len().min(4) {
                let (column, row) = ((i % 2) as f32, (i / 2) as f32);
                let card = graphene::Rect::new(
                    inner.x() + column * (cw + gap),
                    inner.y() + row * (ch + gap),
                    cw,
                    ch,
                );
                let paper =
                    if adw::StyleManager::default().is_dark() { gdk::RGBA::BLACK } else { gdk::RGBA::WHITE };
                block(snapshot, &card, 5.0, &paper.with_alpha(0.55));
                draw_shape(snapshot, &card.inset_r(5.0, 5.0), shape(i), &faint(0.85));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_asked_for_comes_first_and_it_ends() {
        let queue: Queue = Arc::new((Mutex::new(Some(vec!["a".into(), "b".into()])), Condvar::new()));
        assert_eq!((next(&queue), next(&queue)), (Some("b".into()), Some("a".into())));
        let other = queue.clone();
        let waits = std::thread::spawn(move || next(&other));
        lock(&queue.0).take();
        queue.1.notify_all();
        assert_eq!(waits.join().unwrap(), None);
    }
}
