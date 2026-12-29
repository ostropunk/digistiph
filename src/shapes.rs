//! What is on the tiles of the grid: the shapes of sounds, and the covers in folders. Read a few at a time on
//! threads of their own, those asked for last first, and kept while the program runs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gdk_pixbuf, glib};

use crate::audio::{self, Outline};
use crate::classify;
use crate::fsx::{self, lock};

/// The parts that a shape is drawn in.
const COLUMNS: usize = 80;
/// No more of a long sound is read for its shape.
const LONGEST_SECS: u32 = 60;
/// More than these aren't kept.
const MOST: usize = 20_000;
/// The same for covers.
const MOST_COVERS: usize = 500;
/// The size covers are kept in: sharp on a screen with double the dots too.
const COVER_SIZE: i32 = 2 * picture::HEIGHT;
/// The words by which a picture in a folder is known as its cover.
const COVER_WORDS: &[&str] = &["cover", "artwork", "art", "front", "folder", "album"];

/// The outline of each channel; none for a file that can't be read.
type Shape = Rc<Vec<Outline>>;

/// Something to read.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Job {
    Shape(PathBuf),
    /// Of the folder.
    Cover(PathBuf),
}

enum Read {
    Shape(PathBuf, Vec<Outline>),
    Cover(PathBuf, Option<gdk::Texture>),
}

/// What is to be read, the next one last. `None`: nothing more will be.
type Queue = Arc<(Mutex<Option<Vec<Job>>>, Condvar)>;

/// The cover in a folder: a picture with a name that says so.
fn cover_in(folder: &Path) -> Option<PathBuf> {
    let place = |path: &Path| {
        let words = classify::words(path.file_stem()?.to_str()?);
        COVER_WORDS.iter().position(|c| words.iter().any(|w| w.eq_ignore_ascii_case(c)))
    };
    let files = std::fs::read_dir(folder).ok()?.flatten().map(|e| e.path());
    let pictures = files.filter(|p| fsx::has_ending(p, &["jpg", "jpeg", "png"]));
    pictures.filter_map(|p| Some((place(&p)?, p))).filter(|(_, p)| p.is_file()).min().map(|(_, p)| p)
}

/// The covers that have been read, by their files, and when each was changed.
type Covers = Mutex<HashMap<PathBuf, (SystemTime, gdk::Texture)>>;

/// The cover in a folder, only read if it isn't among `known` as the file is now.
fn read_cover(folder: &Path, known: &Covers) -> Option<gdk::Texture> {
    let file = cover_in(folder)?;
    let changed = file.metadata().ok()?.modified().ok()?;
    if let Some((_, cover)) = lock(known).get(&file).filter(|(at, _)| *at == changed) {
        return Some(cover.clone());
    }
    let small = gdk_pixbuf::Pixbuf::from_file_at_scale(&file, COVER_SIZE, COVER_SIZE, true).ok()?;
    let format = if small.has_alpha() { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
    let (bytes, row) = (small.read_pixel_bytes(), small.rowstride() as usize);
    let cover: gdk::Texture =
        gdk::MemoryTexture::new(small.width(), small.height(), format, &bytes, row).upcast();
    let mut known = lock(known);
    if known.len() >= MOST_COVERS {
        known.clear();
    }
    known.insert(file, (changed, cover.clone()));
    Some(cover)
}

pub struct Shapes {
    known: RefCell<HashMap<PathBuf, Shape>>,
    /// The covers of folders; `None`: there is none.
    covers: RefCell<HashMap<PathBuf, Option<gdk::Texture>>>,
    /// The tiles that wait for each.
    waiting: RefCell<HashMap<Job, Vec<glib::WeakRef<Picture>>>>,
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
        let covers = Arc::new(Covers::default());
        let (tell, told) = async_channel::unbounded::<Read>();
        for _ in 0..2 {
            let (queue, tell, covers) = (queue.clone(), tell.clone(), covers.clone());
            let work = move || {
                while let Some(job) = next(&queue) {
                    let read = match job {
                        Job::Shape(path) => {
                            let sound = audio::read(&path, LONGEST_SECS);
                            let shape = sound.map(|s| audio::outlines(&s, COLUMNS)).unwrap_or_default();
                            Read::Shape(path, shape)
                        }
                        Job::Cover(folder) => {
                            let cover = read_cover(&folder, &covers);
                            Read::Cover(folder, cover)
                        }
                    };
                    if tell.send_blocking(read).is_err() {
                        return;
                    }
                }
            };
            std::thread::Builder::new().name("digistiph-shapes".into()).spawn(work).expect("a thread");
        }
        let shapes = Rc::new(Shapes {
            known: RefCell::default(),
            covers: RefCell::default(),
            waiting: RefCell::default(),
            showing: RefCell::default(),
            queue,
        });
        let weak = Rc::downgrade(&shapes);
        glib::spawn_future_local(async move {
            while let Ok(read) = told.recv().await {
                let Some(s) = weak.upgrade() else { return };
                match read {
                    Read::Shape(path, shape) => s.shape_has_come(path, Rc::new(shape)),
                    Read::Cover(folder, cover) => s.cover_has_come(folder, cover),
                }
            }
        });
        shapes
    }

    /// The tiles that waited for it.
    fn waited(&self, job: &Job) -> Vec<Picture> {
        self.waiting.borrow_mut().remove(job).into_iter().flatten().filter_map(|p| p.upgrade()).collect()
    }

    fn cover_has_come(&self, folder: PathBuf, cover: Option<gdk::Texture>) {
        let pictures = self.waited(&Job::Cover(folder.clone()));
        pictures.iter().for_each(|p| self.put_cover(p, cover.clone()));
        let mut covers = self.covers.borrow_mut();
        if covers.values().flatten().count() >= MOST_COVERS {
            covers.clear();
        }
        covers.insert(folder, cover);
    }

    /// Shows the folder's cover, or if there is none the shapes of its sounds.
    fn put_cover(&self, picture: &Picture, cover: Option<gdk::Texture>) {
        let has_cover = cover.is_some();
        picture.imp().cover.replace(cover);
        picture.queue_draw();
        if !has_cover {
            self.show_shapes(picture);
        }
    }

    fn shape_has_come(&self, path: PathBuf, shape: Shape) {
        for picture in self.waited(&Job::Shape(path.clone())) {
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

    /// Has `picture` show these sounds, as soon as they have been read, or the folder's cover if it has one.
    pub fn show(&self, picture: &Picture, look: Look, sounds: Vec<PathBuf>) {
        self.forget(picture);
        picture.begin(look, sounds);
        self.showing.borrow_mut().push(picture.downgrade());
        self.fill(picture);
    }

    fn fill(&self, picture: &Picture) {
        let Some(folder) = picture.folder() else { return self.show_shapes(picture) };
        let known = self.covers.borrow().get(&folder).cloned();
        match known {
            Some(cover) => self.put_cover(picture, cover),
            None => self.ask(picture, Job::Cover(folder)),
        }
    }

    fn show_shapes(&self, picture: &Picture) {
        for path in picture.sounds() {
            let known = self.known.borrow().get(&path).cloned();
            match known {
                Some(shape) => picture.put(&path, &shape),
                None => self.ask(picture, Job::Shape(path)),
            }
        }
    }

    fn ask(&self, picture: &Picture, job: Job) {
        self.waiting.borrow_mut().entry(job.clone()).or_default().push(picture.downgrade());
        if let Some(todo) = lock(&self.queue.0).as_mut() {
            todo.retain(|j| *j != job);
            todo.push(job);
        }
        self.queue.1.notify_one();
    }

    /// Files may have changed: looks for the covers again, and reads the shapes again if it was among the
    /// sounds. Those on screen now, the others when they show.
    pub fn read_again(&self, sounds_changed: bool) {
        self.covers.borrow_mut().clear();
        if sounds_changed {
            self.known.borrow_mut().clear();
        }
        let showing: Vec<Picture> = self.showing.borrow().iter().filter_map(|p| p.upgrade()).collect();
        showing.iter().for_each(|p| self.fill(p));
    }

    /// The picture has gone off the screen: what only it waited for needn't be read.
    pub fn forget(&self, picture: &Picture) {
        self.showing.borrow_mut().retain(|p| p.upgrade().is_some_and(|p| p != *picture));
        let mut waiting = self.waiting.borrow_mut();
        let mut unwanted = vec![];
        let folder = picture.folder().map(Job::Cover);
        for job in picture.sounds().into_iter().map(Job::Shape).chain(folder) {
            let Some(all) = waiting.get_mut(&job) else { continue };
            all.retain(|p| p.upgrade().is_some_and(|p| p != *picture));
            if all.is_empty() {
                waiting.remove(&job);
                unwanted.push(job);
            }
        }
        if let Some(todo) = lock(&self.queue.0).as_mut().filter(|_| !unwanted.is_empty()) {
            todo.retain(|p| !unwanted.contains(p));
        }
    }
}

/// Waits for something to read.
fn next(queue: &Queue) -> Option<Job> {
    let mut todo = lock(&queue.0);
    loop {
        if let Some(job) = todo.as_mut()?.pop() {
            return Some(job);
        }
        todo = queue.1.wait(todo).unwrap_or_else(|e| e.into_inner());
    }
}

/// What a tile of the grid looks like.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Look {
    /// One shape.
    #[default]
    Sound,
    /// One sound on others.
    Group,
    /// A folder with its cover, or four shapes on it.
    Folder(PathBuf),
    /// Four beside each other: a kit or pack.
    Collection,
}

glib::wrapper! {
    /// The picture on a tile: a sound's shape, or a folder, kit or pack with the shapes of four of its sounds, or
    /// with its cover.
    pub struct Picture(ObjectSubclass<picture::Picture>) @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Picture {
    pub fn new() -> Picture {
        glib::Object::new()
    }

    fn sounds(&self) -> Vec<PathBuf> {
        self.imp().sounds.borrow().iter().map(|(p, _)| p.clone()).collect()
    }

    /// The one that it is of, if it is of a folder.
    fn folder(&self) -> Option<PathBuf> {
        match &*self.imp().look.borrow() {
            Look::Folder(folder) => Some(folder.clone()),
            _ => None,
        }
    }

    fn begin(&self, look: Look, sounds: Vec<PathBuf>) {
        self.imp().look.replace(look);
        self.imp().cover.replace(None);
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
    use gtk::{graphene, gsk};

    pub const WIDTH: i32 = 176;
    pub const HEIGHT: i32 = 120;

    #[derive(Default)]
    pub struct Picture {
        pub look: RefCell<Look>,
        /// The sounds it is of, and the shapes of those that have been read.
        pub sounds: RefCell<Vec<(PathBuf, Option<Shape>)>>,
        /// The folder's, once it has been read.
        pub cover: RefCell<Option<gdk::Texture>>,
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

    /// All of it, as large as there is room for, in the middle.
    fn draw_cover(snapshot: &gtk::Snapshot, room: &graphene::Rect, cover: &gdk::Texture) {
        let (w, h) = (cover.width() as f32, cover.height() as f32);
        let scale = (room.width() / w).min(room.height() / h);
        let (w, h) = (w * scale, h * scale);
        let (x, y) = (room.x() + (room.width() - w) / 2.0, room.y() + (room.height() - h) / 2.0);
        let at = graphene::Rect::new(x, y, w, h);
        snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(at, 5.0));
        snapshot.append_scaled_texture(cover, gsk::ScalingFilter::Trilinear, &at);
        snapshot.pop();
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
            let look = self.look.borrow();
            if matches!(*look, Look::Sound | Look::Group) {
                // The edges of the cards behind it.
                let behind = if *look == Look::Group { 2 } else { 0 };
                let (edge, front) = (6.0, 6.0 * behind as f32);
                for i in 0..behind {
                    let (top, side) = (i as f32 * edge, (behind - i) as f32 * 9.0);
                    snapshot.push_clip(&graphene::Rect::new(left, top, w, edge - 1.5));
                    let card = graphene::Rect::new(left + side, top, w - 2.0 * side, 30.0);
                    block(snapshot, &card, 8.0, &faint(0.25));
                    snapshot.pop();
                }
                let card = graphene::Rect::new(left, front, w, h - front);
                block(snapshot, &card, 10.0, &faint(0.07));
                draw_shape(snapshot, &card.inset_r(10.0, 12.0), shape(0), &faint(0.85));
                return;
            }
            let accent = adw::StyleManager::default().accent_color_rgba();
            let is_folder = matches!(*look, Look::Folder(_));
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
            if let Some(cover) = &*self.cover.borrow() {
                draw_cover(snapshot, &body.inset_r(6.0, 6.0), cover);
                return;
            }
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
        let queue: Queue = Arc::new((
            Mutex::new(Some(vec![Job::Shape("a".into()), Job::Cover("b".into())])),
            Condvar::new(),
        ));
        assert_eq!(
            (next(&queue), next(&queue)),
            (Some(Job::Cover("b".into())), Some(Job::Shape("a".into())))
        );
        let other = queue.clone();
        let waits = std::thread::spawn(move || next(&other));
        lock(&queue.0).take();
        queue.1.notify_all();
        assert_eq!(waits.join().unwrap(), None);
    }

    #[test]
    fn covers() {
        let d = crate::testutil::TempDir::new("covers");
        let make = |name: &str, width: i32, height: i32| {
            let picture =
                gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, false, 8, width, height).unwrap();
            picture.fill(0xffb000ff);
            picture.savev(d.path().join(name), "png", &[]).unwrap();
        };
        let found = || cover_in(d.path()).map(|p| crate::fsx::name_of(&p));
        assert_eq!(found(), None);
        make("Studio.png", 10, 10);
        make("Particles.png", 10, 10);
        std::fs::write(d.path().join("Cover.txt"), "").unwrap();
        std::fs::write(d.path().join("._Cover.png"), "").unwrap();
        std::fs::create_dir(d.path().join("Front.png")).unwrap();
        assert_eq!(found(), None);
        make("Artwork - Some Pack.PNG", 600, 300);
        assert_eq!(found().as_deref(), Some("Artwork - Some Pack.PNG"));
        let known = Covers::default();
        let cover = read_cover(d.path(), &known).unwrap();
        assert_eq!((cover.width(), cover.height()), (COVER_SIZE, COVER_SIZE / 2));
        // Only read again when the file has changed.
        assert_eq!(read_cover(d.path(), &known).unwrap(), cover);
        make("Artwork - Some Pack.PNG", 300, 600);
        let time = SystemTime::now() + std::time::Duration::from_secs(9);
        let file = std::fs::File::options().write(true).open(d.path().join("Artwork - Some Pack.PNG"));
        file.unwrap().set_modified(time).unwrap();
        assert_eq!(read_cover(d.path(), &known).unwrap().width(), COVER_SIZE / 2);
        // The plainest name first.
        std::fs::write(d.path().join("cover.jpg"), "no picture").unwrap();
        assert_eq!(found().as_deref(), Some("cover.jpg"));
        assert!(read_cover(d.path(), &known).is_none());
    }
}
