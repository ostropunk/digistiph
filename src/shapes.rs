//! What is on the tiles of the grid: the shapes of sounds, and the covers in folders. Read a few at a time on
//! threads of their own, those asked for last first, and kept while the program runs.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gdk_pixbuf, glib};

use crate::audio::{self, Outline};
use crate::browse::{name_key, spread};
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
/// The most covers on one tile.
const MOST_ON_TILE: usize = 6;
/// How far down in a folder packs are looked for, and in how many folders at most.
const DEEPEST: usize = 4;
const MOST_FOLDERS: usize = 2_000;
/// The words by which a picture in a folder is known as its cover.
const COVER_WORDS: &[&str] = &["cover", "artwork", "art", "front", "folder", "album"];

/// The outline of each channel; none for a file that can't be read.
type Shape = Rc<Vec<Outline>>;

/// Something to read.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Job {
    Shape(PathBuf),
    /// Of the folder, or of the packs in it.
    Covers(PathBuf),
}

enum Read {
    Shape(PathBuf, Vec<Outline>),
    /// The number is the round they were looked for in.
    Covers(PathBuf, Vec<gdk::Texture>, u64),
}

/// What is to be read, the next one last. `None`: nothing more will be.
type Queue = Arc<(Mutex<Option<Vec<Job>>>, Condvar)>;

/// What is known of covers, on all threads.
#[derive(Default)]
struct Covers {
    /// Those that have been read, by their files, and when each was changed.
    read: Mutex<HashMap<PathBuf, (SystemTime, gdk::Texture)>>,
    /// The folders that the user left out of the library.
    left_out: Mutex<HashSet<PathBuf>>,
    /// Goes up when files may have changed: what was looked for before is out of date.
    round: AtomicU64,
}

/// The cover in a folder, a picture with a name that says so, and the folders in it by name.
fn look_in(folder: &Path) -> (Option<PathBuf>, Vec<PathBuf>) {
    let place = |path: &Path| {
        let words = classify::words(path.file_stem()?.to_str()?);
        COVER_WORDS.iter().position(|c| words.iter().any(|w| w.eq_ignore_ascii_case(c)))
    };
    let (mut pictures, mut folders) = (vec![], vec![]);
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            if !audio::is_skipped_folder(&entry.file_name().to_string_lossy()) {
                folders.push(path);
            }
        } else if fsx::has_ending(&path, &["jpg", "jpeg", "png"]) {
            pictures.extend(place(&path).map(|place| (place, path)));
        }
    }
    folders.sort_by_cached_key(|p| name_key(&fsx::name_of(p)));
    pictures.sort();
    (pictures.into_iter().map(|(_, p)| p).find(|p| p.is_file()), folders)
}

/// The cover of a folder, or else those of the packs in it, the nearest first and by name. `most`: how many
/// folders may be looked in.
fn covers_of(folder: &Path, left_out: &HashSet<PathBuf>, most: usize) -> Vec<PathBuf> {
    let mut found = vec![];
    let mut todo = VecDeque::from([(folder.to_path_buf(), 0)]);
    for _ in 0..most {
        let Some((folder, depth)) = todo.pop_front() else { break };
        let (cover, folders) = look_in(&folder);
        if cover.is_some() {
            found.extend(cover);
        } else if depth < DEEPEST {
            let folders = folders.into_iter().filter(|f| !left_out.contains(f));
            todo.extend(folders.map(|f| (f, depth + 1)));
        }
    }
    found
}

/// What a folder's tile shows: its cover, or else some of those of the packs in it, from all through them.
fn read_covers(folder: &Path, known: &Covers) -> Vec<gdk::Texture> {
    let left_out = lock(&known.left_out).clone();
    let files = covers_of(folder, &left_out, MOST_FOLDERS);
    spread(&files, MOST_ON_TILE).filter_map(|file| read_cover(file.clone(), known)).collect()
}

/// A cover, only read if it isn't among `known` as the file is now.
fn read_cover(file: PathBuf, known: &Covers) -> Option<gdk::Texture> {
    let changed = file.metadata().ok()?.modified().ok()?;
    if let Some((_, cover)) = lock(&known.read).get(&file).filter(|(at, _)| *at == changed) {
        return Some(cover.clone());
    }
    let small = gdk_pixbuf::Pixbuf::from_file_at_scale(&file, COVER_SIZE, COVER_SIZE, true).ok()?;
    let format = if small.has_alpha() { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
    let (bytes, row) = (small.read_pixel_bytes(), small.rowstride() as usize);
    let cover: gdk::Texture =
        gdk::MemoryTexture::new(small.width(), small.height(), format, &bytes, row).upcast();
    let mut known = lock(&known.read);
    if known.len() >= MOST_COVERS {
        known.clear();
    }
    known.insert(file, (changed, cover.clone()));
    Some(cover)
}

pub struct Shapes {
    known: RefCell<HashMap<PathBuf, Shape>>,
    /// What the tiles of folders show; empty: there is no cover.
    covers: RefCell<HashMap<PathBuf, Vec<gdk::Texture>>>,
    /// The tiles that wait for each.
    waiting: RefCell<HashMap<Job, Vec<glib::WeakRef<Picture>>>>,
    /// Those on screen, and just off it.
    showing: RefCell<Vec<glib::WeakRef<Picture>>>,
    /// What the threads know of covers.
    on_disk: Arc<Covers>,
    /// Sounds to read, and covers: looking for these can take long, which sounds don't wait for.
    sound_queue: Queue,
    cover_queue: Queue,
}

impl Drop for Shapes {
    fn drop(&mut self) {
        for queue in [&self.sound_queue, &self.cover_queue] {
            lock(&queue.0).take();
            queue.1.notify_all();
        }
    }
}

impl Shapes {
    pub fn new() -> Rc<Shapes> {
        let queue = || -> Queue { Arc::new((Mutex::new(Some(vec![])), Condvar::new())) };
        let (sound_queue, cover_queue) = (queue(), queue());
        let on_disk = Arc::new(Covers::default());
        let (tell, told) = async_channel::unbounded::<Read>();
        for queue in [&sound_queue, &sound_queue, &cover_queue, &cover_queue] {
            let (queue, tell, covers) = (queue.clone(), tell.clone(), on_disk.clone());
            let work = move || {
                while let Some(job) = next(&queue) {
                    let read = match job {
                        Job::Shape(path) => {
                            let sound = audio::read(&path, LONGEST_SECS);
                            let shape = sound.map(|s| audio::outlines(&s, COLUMNS)).unwrap_or_default();
                            Read::Shape(path, shape)
                        }
                        Job::Covers(folder) => {
                            let round = covers.round.load(Ordering::SeqCst);
                            let found = read_covers(&folder, &covers);
                            Read::Covers(folder, found, round)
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
            on_disk,
            sound_queue,
            cover_queue,
        });
        let weak = Rc::downgrade(&shapes);
        glib::spawn_future_local(async move {
            while let Ok(read) = told.recv().await {
                let Some(s) = weak.upgrade() else { return };
                match read {
                    Read::Shape(path, shape) => s.shape_has_come(path, Rc::new(shape)),
                    Read::Covers(folder, covers, round) => {
                        // (If it is out of date, the tiles wait for the next: it has been asked for.)
                        if round == s.on_disk.round.load(Ordering::SeqCst) {
                            s.covers_have_come(folder, covers);
                        }
                    }
                }
            }
        });
        shapes
    }

    /// The tiles that waited for it.
    fn waited(&self, job: &Job) -> Vec<Picture> {
        self.waiting.borrow_mut().remove(job).into_iter().flatten().filter_map(|p| p.upgrade()).collect()
    }

    fn covers_have_come(&self, folder: PathBuf, found: Vec<gdk::Texture>) {
        let pictures = self.waited(&Job::Covers(folder.clone()));
        pictures.iter().for_each(|p| self.put_covers(p, found.clone()));
        let mut covers = self.covers.borrow_mut();
        if covers.values().map(Vec::len).sum::<usize>() >= MOST_COVERS {
            covers.clear();
        }
        covers.insert(folder, found);
    }

    /// Shows the folder's covers, or if there are none the shapes of its sounds.
    fn put_covers(&self, picture: &Picture, covers: Vec<gdk::Texture>) {
        let has_covers = !covers.is_empty();
        picture.imp().covers.replace(covers);
        picture.queue_draw();
        if !has_covers {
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

    /// Has `picture` show these sounds, as soon as they have been read, or the folder's covers if there are any.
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
            Some(covers) => self.put_covers(picture, covers),
            None => self.ask(picture, Job::Covers(folder)),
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
        let queue = if matches!(job, Job::Covers(_)) { &self.cover_queue } else { &self.sound_queue };
        if let Some(todo) = lock(&queue.0).as_mut() {
            todo.retain(|j| *j != job);
            todo.push(job);
        }
        queue.1.notify_one();
    }

    /// Files may have changed: looks for the covers again, and reads the shapes again if it was among the
    /// sounds. Those on screen now, the others when they show.
    pub fn read_again(&self, sounds_changed: bool) {
        self.on_disk.round.fetch_add(1, Ordering::SeqCst);
        self.covers.borrow_mut().clear();
        if sounds_changed {
            self.known.borrow_mut().clear();
        }
        let showing: Vec<Picture> = self.showing.borrow().iter().filter_map(|p| p.upgrade()).collect();
        showing.iter().for_each(|p| self.fill(p));
    }

    /// The folders that are left out of the library: their covers don't count.
    pub fn leave_out(&self, folders: Vec<PathBuf>) {
        let new: HashSet<PathBuf> = folders.into_iter().collect();
        if std::mem::replace(&mut *lock(&self.on_disk.left_out), new.clone()) != new {
            self.read_again(false);
        }
    }

    /// The picture has gone off the screen: what only it waited for needn't be read.
    pub fn forget(&self, picture: &Picture) {
        self.showing.borrow_mut().retain(|p| p.upgrade().is_some_and(|p| p != *picture));
        let mut waiting = self.waiting.borrow_mut();
        let mut unwanted = vec![];
        let folder = picture.folder().map(Job::Covers);
        for job in picture.sounds().into_iter().map(Job::Shape).chain(folder) {
            let Some(all) = waiting.get_mut(&job) else { continue };
            all.retain(|p| p.upgrade().is_some_and(|p| p != *picture));
            if all.is_empty() {
                waiting.remove(&job);
                unwanted.push(job);
            }
        }
        for queue in [&self.sound_queue, &self.cover_queue] {
            if let Some(todo) = lock(&queue.0).as_mut().filter(|_| !unwanted.is_empty()) {
                todo.retain(|p| !unwanted.contains(p));
            }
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
    /// A folder with its cover or four shapes on it, or the covers of the packs in it.
    Folder(PathBuf),
    /// Four beside each other: a kit or pack.
    Collection,
}

glib::wrapper! {
    /// The picture on a tile: a sound's shape, or a folder, kit or pack with the shapes of four of its sounds, or
    /// with its cover, or the covers of the packs in it.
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
        self.imp().covers.replace(vec![]);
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
        /// The folder's own, or those of the packs in it, once they have been read.
        pub covers: RefCell<Vec<gdk::Texture>>,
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

    /// Where covers are in a collage: squares as large as fit, in the middle. Six fill it, three too, with the
    /// first one large.
    pub fn places(count: usize, room: &graphene::Rect) -> Vec<graphene::Rect> {
        const GAP: f32 = 4.0;
        let (columns, rows) = match count {
            0 | 1 => (1, 1),
            2 => (2, 1),
            4 => (2, 2),
            _ => (3, 2),
        };
        let part = |all: f32, of: usize| (all - (of - 1) as f32 * GAP) / of as f32;
        let side = part(room.width(), columns).min(part(room.height(), rows));
        let step = side + GAP;
        // (A column and a row, how large, and how many columns there are in the row.)
        let square = |column: usize, row: usize, size: f32, of: usize| {
            let x = room.x() + (room.width() - of as f32 * step + GAP) / 2.0 + column as f32 * step;
            let y = room.y() + (room.height() - rows as f32 * step + GAP) / 2.0 + row as f32 * step;
            graphene::Rect::new(x, y, size, size)
        };
        if count == 3 {
            return vec![square(0, 0, side + step, 3), square(2, 0, side, 3), square(2, 1, side, 3)];
        }
        let in_row = |row: usize| (count - row * columns).min(columns);
        (0..count).map(|i| square(i % columns, i / columns, side, in_row(i / columns))).collect()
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
            let covers = self.covers.borrow();
            if covers.len() > 1 {
                let card = graphene::Rect::new(left, 0.0, w, h);
                block(snapshot, &card, 10.0, &faint(0.1));
                for (cover, at) in covers.iter().zip(places(covers.len(), &card.inset_r(5.0, 5.0))) {
                    draw_cover(snapshot, &at, cover);
                }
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
            if let Some(cover) = covers.first() {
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
            Mutex::new(Some(vec![Job::Shape("a".into()), Job::Covers("b".into())])),
            Condvar::new(),
        ));
        assert_eq!(
            (next(&queue), next(&queue)),
            (Some(Job::Covers("b".into())), Some(Job::Shape("a".into())))
        );
        let other = queue.clone();
        let waits = std::thread::spawn(move || next(&other));
        lock(&queue.0).take();
        queue.1.notify_all();
        assert_eq!(waits.join().unwrap(), None);
    }

    fn make_picture(file: &Path, width: i32, height: i32) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let picture = gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, false, 8, width, height).unwrap();
        picture.fill(0xffb000ff);
        picture.savev(file, "png", &[]).unwrap();
    }

    #[test]
    fn a_collage_of_the_packs() {
        let d = crate::testutil::TempDir::new("collage");
        let make = |name: &str, width: i32| make_picture(&d.path().join(name), width, 10);
        make("Pack 10/Cover.png", 10);
        make("Pack 2/Cover.png", 2);
        make("Pack 2/Extra/Cover.png", 99);
        make("Shop/Pack 3/Cover.png", 3);
        make(".Hidden/Cover.png", 99);
        make("a/b/c/d/e/Cover.png", 99);
        std::fs::create_dir(d.path().join("Pack 1")).unwrap();
        let below = |left_out: &[&str], most: usize| -> Vec<String> {
            let left_out = left_out.iter().map(|n| d.path().join(n)).collect();
            covers_of(d.path(), &left_out, most).iter().map(|p| fsx::name_of(p.parent().unwrap())).collect()
        };
        assert_eq!(below(&[], 100), ["Pack 2", "Pack 10", "Pack 3"]);
        assert_eq!(below(&["Pack 2", "Shop"], 100), ["Pack 10"]);
        // A large folder doesn't keep the others from being looked in.
        (0..20).for_each(|i| std::fs::create_dir_all(d.path().join(format!("Aaa/{i}"))).unwrap());
        assert_eq!(below(&[], 10), ["Pack 2", "Pack 10"]);
        assert_eq!(read_covers(d.path(), &Covers::default()).len(), 3);
        // Six at most, and its own cover alone.
        (20..30).for_each(|i| make(&format!("Pack {i}/Cover.png"), 10));
        assert_eq!(read_covers(d.path(), &Covers::default()).len(), MOST_ON_TILE);
        make("Cover.png", 10);
        assert_eq!(read_covers(d.path(), &Covers::default()).len(), 1);
    }

    #[test]
    fn a_collage_has_room_for_all() {
        let room = gtk::graphene::Rect::new(5.0, 5.0, 166.0, 110.0);
        for count in 1..=MOST_ON_TILE {
            let places = picture::places(count, &room);
            assert_eq!(places.len(), count);
            for (i, a) in places.iter().enumerate() {
                assert!(room.inset_r(-0.1, -0.1).contains_rect(a), "{count}: {a:?}");
                assert!(places[..i].iter().all(|b| a.intersection(b).is_none()), "{count}: {a:?}");
            }
        }
    }

    #[test]
    fn covers() {
        let d = crate::testutil::TempDir::new("covers");
        let make = |name: &str, width: i32, height: i32| make_picture(&d.path().join(name), width, height);
        let found = || look_in(d.path()).0.map(|p| crate::fsx::name_of(&p));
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
        let cover = read_cover(look_in(d.path()).0.unwrap(), &known).unwrap();
        assert_eq!((cover.width(), cover.height()), (COVER_SIZE, COVER_SIZE / 2));
        // Only read again when the file has changed.
        assert_eq!(read_cover(look_in(d.path()).0.unwrap(), &known).unwrap(), cover);
        make("Artwork - Some Pack.PNG", 300, 600);
        let time = SystemTime::now() + std::time::Duration::from_secs(9);
        let file = std::fs::File::options().write(true).open(d.path().join("Artwork - Some Pack.PNG"));
        file.unwrap().set_modified(time).unwrap();
        assert_eq!(read_cover(look_in(d.path()).0.unwrap(), &known).unwrap().width(), COVER_SIZE / 2);
        // The plainest name first.
        std::fs::write(d.path().join("cover.jpg"), "no picture").unwrap();
        assert_eq!(found().as_deref(), Some("cover.jpg"));
        assert!(read_covers(d.path(), &known).is_empty());
    }
}
