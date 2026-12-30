//! The pictures on the tiles of the grid: the shapes of sounds, and the covers of folders. Other threads read them, a
//! few at a time, and begin with those that were asked for last. They are kept while the program runs.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gdk_pixbuf, glib};

use digistiph_core::audio::{self, Outline};
use digistiph_core::browse::evenly_spaced;
use digistiph_core::covers::covers_of;
use digistiph_core::fsx::lock_mutex;

/// How many bars wide a sound's shape is at most.
const MAX_SHAPE_BARS: usize = 80;
/// Only this much of a long sound is read for its shape.
const MAX_SHAPE_SECS: u32 = 60;
/// When this many shapes are kept, all are thrown away and reading begins anew.
const MAX_KEPT_SHAPES: usize = 20_000;
/// When this many covers are kept, all are thrown away and reading begins anew.
const MAX_KEPT_COVERS: usize = 500;
/// The most pixels that a kept cover is wide or high: twice the tile's height, so that it is sharp on a screen with
/// double resolution too.
const COVER_SIZE: i32 = 2 * picture::HEIGHT;
/// A picture with more pixels than this isn't read as a cover.
const MAX_COVER_PIXELS: u64 = 100_000_000;
/// The most covers on one tile.
const MAX_COVERS_ON_TILE: usize = 6;
/// The outline of each channel. Empty for a file that can't be read.
type Shape = Rc<Vec<Outline>>;

/// Something to read.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ReadJob {
    Shape(PathBuf),
    /// The covers of this folder, or of the packs in it.
    Covers(PathBuf),
}

enum ReadResult {
    /// The file, its shape, and the value of `SharedCovers::sound_generation` when the reading began.
    Shape(PathBuf, Vec<Outline>, u64),
    Covers(PathBuf, Vec<gdk::Texture>, u64),
}

/// What is to be read, the next one last. `None`: nothing more will be.
type Queue = Arc<(Mutex<Option<Vec<ReadJob>>>, Condvar)>;

/// What the window and the reading threads share.
#[derive(Default)]
struct SharedCovers {
    /// Those that have been read, by their files, and when each was changed.
    by_file: Mutex<HashMap<PathBuf, (SystemTime, gdk::Texture)>>,
    /// The folders that the user left out of the library.
    left_out_folders: Mutex<HashSet<PathBuf>>,
    /// Goes up when files may have changed: what was looked for before is out of date.
    cover_generation: AtomicU64,
    /// The same number for the shapes of sounds.
    sound_generation: AtomicU64,
}

/// The pictures on a folder's tile: its own cover, or else some of the covers of the packs in it, spread evenly among them.
fn read_covers(folder: &Path, shared: &SharedCovers) -> Vec<gdk::Texture> {
    let left_out = lock_mutex(&shared.left_out_folders).clone();
    let files = covers_of(folder, &left_out);
    evenly_spaced(&files, MAX_COVERS_ON_TILE).filter_map(|file| read_cover(file.clone(), shared)).collect()
}

/// Whether the picture isn't too large to read. A small file can say that it is a huge picture, and GDK's own library
/// ends the whole program if there isn't room for it.
fn has_readable_size(file: &Path) -> bool {
    let reader = image::ImageReader::open(file).and_then(|reader| reader.with_guessed_format());
    let size = reader.ok().and_then(|reader| reader.into_dimensions().ok());
    size.is_some_and(|(width, height)| u64::from(width) * u64::from(height) <= MAX_COVER_PIXELS)
}

/// Reads a picture with GDK's own library. It is quick with large JPEG pictures, but which formats it knows depends on the
/// system: in the Mac app only JPEG and PNG are certain.
fn load_with_gdk_pixbuf(file: &Path) -> Option<gdk::Texture> {
    let pixbuf = gdk_pixbuf::Pixbuf::from_file_at_scale(file, COVER_SIZE, COVER_SIZE, true).ok()?;
    let format = if pixbuf.has_alpha() { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
    let (bytes, row_bytes) = (pixbuf.read_pixel_bytes(), pixbuf.rowstride() as usize);
    Some(gdk::MemoryTexture::new(pixbuf.width(), pixbuf.height(), format, &bytes, row_bytes).upcast())
}

/// Reads a picture with the crate `image`, which knows the same formats on all systems. It goes by the file's contents,
/// not by its name.
fn load_with_image_crate(file: &Path) -> Option<gdk::Texture> {
    let reader = image::ImageReader::open(file).ok()?.with_guessed_format().ok()?;
    let picture = reader.decode().ok()?.thumbnail(COVER_SIZE as u32, COVER_SIZE as u32).into_rgba8();
    let (width, height) = picture.dimensions();
    let bytes = glib::Bytes::from_owned(picture.into_raw());
    let format = gdk::MemoryFormat::R8g8b8a8;
    Some(gdk::MemoryTexture::new(width as i32, height as i32, format, &bytes, 4 * width as usize).upcast())
}

/// A cover. It is only read if it isn't in `shared` already, or if the file has changed since.
fn read_cover(file: PathBuf, shared: &SharedCovers) -> Option<gdk::Texture> {
    let modified = file.metadata().ok()?.modified().ok()?;
    if let Some((_, cover)) =
        lock_mutex(&shared.by_file).get(&file).filter(|(known_modified, _)| *known_modified == modified)
    {
        return Some(cover.clone());
    }
    if !has_readable_size(&file) {
        return None;
    }
    let cover = load_with_gdk_pixbuf(&file).or_else(|| load_with_image_crate(&file))?;
    let mut kept_covers = lock_mutex(&shared.by_file);
    if kept_covers.len() >= MAX_KEPT_COVERS {
        kept_covers.clear();
    }
    kept_covers.insert(file, (modified, cover.clone()));
    Some(cover)
}

pub struct TilePictures {
    kept_shapes: RefCell<HashMap<PathBuf, Shape>>,
    /// The covers for each folder's tile. Empty: the folder has none.
    kept_covers: RefCell<HashMap<PathBuf, Vec<gdk::Texture>>>,
    /// The tiles that wait for each file or folder to be read.
    waiting_pictures: RefCell<HashMap<ReadJob, Vec<glib::WeakRef<Picture>>>>,
    /// Those on screen, and just off it.
    shown_pictures: RefCell<Vec<glib::WeakRef<Picture>>>,
    /// The covers that the reading threads share.
    shared_covers: Arc<SharedCovers>,
    /// Sounds and covers have a queue each, because looking for covers can take long and sounds shouldn't wait for it.
    shape_queue: Queue,
    cover_queue: Queue,
}

impl Drop for TilePictures {
    fn drop(&mut self) {
        for queue in [&self.shape_queue, &self.cover_queue] {
            lock_mutex(&queue.0).take();
            queue.1.notify_all();
        }
    }
}

impl TilePictures {
    pub fn new() -> Rc<TilePictures> {
        let new_queue = || -> Queue { Arc::new((Mutex::new(Some(vec![])), Condvar::new())) };
        let (shape_queue, cover_queue) = (new_queue(), new_queue());
        let shared_covers = Arc::new(SharedCovers::default());
        let (sender, receiver) = async_channel::unbounded::<ReadResult>();
        for queue in [&shape_queue, &shape_queue, &cover_queue, &cover_queue] {
            let (queue, sender, shared_covers) = (queue.clone(), sender.clone(), shared_covers.clone());
            let read_jobs = move || {
                while let Some(job) = wait_for_job(&queue) {
                    let result = match job {
                        ReadJob::Shape(path) => {
                            let generation = shared_covers.sound_generation.load(Ordering::SeqCst);
                            let sound = audio::read_sound(&path, MAX_SHAPE_SECS);
                            let shape = sound
                                .map(|samples| audio::channel_outlines(&samples, MAX_SHAPE_BARS))
                                .unwrap_or_default();
                            ReadResult::Shape(path, shape, generation)
                        }
                        ReadJob::Covers(folder) => {
                            let generation = shared_covers.cover_generation.load(Ordering::SeqCst);
                            let covers = read_covers(&folder, &shared_covers);
                            ReadResult::Covers(folder, covers, generation)
                        }
                    };
                    if sender.send_blocking(result).is_err() {
                        return;
                    }
                }
            };
            std::thread::Builder::new().name("digistiph-shapes".into()).spawn(read_jobs).expect("a thread");
        }
        let pictures = Rc::new(TilePictures {
            kept_shapes: RefCell::default(),
            kept_covers: RefCell::default(),
            waiting_pictures: RefCell::default(),
            shown_pictures: RefCell::default(),
            shared_covers,
            shape_queue,
            cover_queue,
        });
        let weak = Rc::downgrade(&pictures);
        glib::spawn_future_local(async move {
            while let Ok(result) = receiver.recv().await {
                let Some(pictures) = weak.upgrade() else { return };
                match result {
                    // (What is out of date is dropped. It has been asked for again, and the tiles wait for that.)
                    ReadResult::Shape(path, shape, generation) => {
                        if generation == pictures.shared_covers.sound_generation.load(Ordering::SeqCst) {
                            pictures.receive_shape(path, Rc::new(shape));
                        }
                    }
                    ReadResult::Covers(folder, covers, generation) => {
                        if generation == pictures.shared_covers.cover_generation.load(Ordering::SeqCst) {
                            pictures.receive_covers(folder, covers);
                        }
                    }
                }
            }
        });
        pictures
    }

    /// Gives the tiles that waited for this, and takes them off the waiting list.
    fn take_waiting_pictures(&self, job: &ReadJob) -> Vec<Picture> {
        self.waiting_pictures
            .borrow_mut()
            .remove(job)
            .into_iter()
            .flatten()
            .filter_map(|picture| picture.upgrade())
            .collect()
    }

    fn receive_covers(&self, folder: PathBuf, covers: Vec<gdk::Texture>) {
        let pictures = self.take_waiting_pictures(&ReadJob::Covers(folder.clone()));
        pictures.iter().for_each(|picture| self.show_covers_or_shapes(picture, covers.clone()));
        let mut kept_covers = self.kept_covers.borrow_mut();
        if kept_covers.values().map(Vec::len).sum::<usize>() >= MAX_KEPT_COVERS {
            kept_covers.clear();
        }
        kept_covers.insert(folder, covers);
    }

    /// Shows the folder's covers, or if there are none the shapes of its sounds.
    fn show_covers_or_shapes(&self, picture: &Picture, covers: Vec<gdk::Texture>) {
        let has_covers = !covers.is_empty();
        picture.imp().covers.replace(covers);
        picture.queue_draw();
        if !has_covers {
            self.show_shapes(picture);
        }
    }

    fn receive_shape(&self, path: PathBuf, shape: Shape) {
        for picture in self.take_waiting_pictures(&ReadJob::Shape(path.clone())) {
            picture.set_shape(&path, &shape);
        }
        // (A file that couldn't be read isn't remembered, so that it is tried again later. It may still be being copied.)
        if shape.is_empty() {
            return;
        }
        let mut kept_shapes = self.kept_shapes.borrow_mut();
        if kept_shapes.len() >= MAX_KEPT_SHAPES {
            kept_shapes.clear();
        }
        kept_shapes.insert(path, shape);
    }

    /// Has `picture` show these sounds, as soon as they have been read, or the folder's covers if there are any.
    pub fn fill_picture(&self, picture: &Picture, look: TileLook, sound_paths: Vec<PathBuf>) {
        self.stop_loading(picture);
        picture.reset(look, sound_paths);
        self.shown_pictures.borrow_mut().push(picture.downgrade());
        self.load_picture(picture);
    }

    fn load_picture(&self, picture: &Picture) {
        let Some(folder) = picture.folder() else { return self.show_shapes(picture) };
        let kept_covers = self.kept_covers.borrow().get(&folder).cloned();
        match kept_covers {
            Some(covers) => self.show_covers_or_shapes(picture, covers),
            None => self.request_job(picture, ReadJob::Covers(folder)),
        }
    }

    fn show_shapes(&self, picture: &Picture) {
        for path in picture.sound_paths() {
            let kept_shape = self.kept_shapes.borrow().get(&path).cloned();
            match kept_shape {
                Some(shape) => picture.set_shape(&path, &shape),
                None => self.request_job(picture, ReadJob::Shape(path)),
            }
        }
    }

    fn request_job(&self, picture: &Picture, job: ReadJob) {
        self.waiting_pictures.borrow_mut().entry(job.clone()).or_default().push(picture.downgrade());
        let queue = if matches!(job, ReadJob::Covers(_)) { &self.cover_queue } else { &self.shape_queue };
        if let Some(jobs) = lock_mutex(&queue.0).as_mut() {
            jobs.retain(|queued_job| *queued_job != job);
            jobs.push(job);
        }
        queue.1.notify_one();
    }

    /// Call this when files may have changed. It looks for the covers again, and if `have_sounds_changed`, it reads the shapes
    /// again too: at once for the tiles on screen, and for the others when they show.
    pub fn reload_all(&self, have_sounds_changed: bool) {
        self.shared_covers.cover_generation.fetch_add(1, Ordering::SeqCst);
        self.kept_covers.borrow_mut().clear();
        if have_sounds_changed {
            self.shared_covers.sound_generation.fetch_add(1, Ordering::SeqCst);
            self.kept_shapes.borrow_mut().clear();
        }
        let shown_pictures: Vec<Picture> =
            self.shown_pictures.borrow().iter().filter_map(|picture| picture.upgrade()).collect();
        shown_pictures.iter().for_each(|picture| self.load_picture(picture));
    }

    /// The folders that are left out of the library: their covers don't count.
    pub fn set_left_out_folders(&self, folders: Vec<PathBuf>) {
        let left_out_folders: HashSet<PathBuf> = folders.into_iter().collect();
        if std::mem::replace(&mut *lock_mutex(&self.shared_covers.left_out_folders), left_out_folders.clone())
            != left_out_folders
        {
            self.reload_all(false);
        }
    }

    /// Call this when the picture has gone off the screen. What only this picture waited for is no longer read.
    pub fn stop_loading(&self, picture: &Picture) {
        self.shown_pictures.borrow_mut().retain(|weak_picture| {
            weak_picture.upgrade().is_some_and(|other_picture| other_picture != *picture)
        });
        let mut waiting_pictures = self.waiting_pictures.borrow_mut();
        let mut unwanted_jobs = vec![];
        let cover_job = picture.folder().map(ReadJob::Covers);
        for job in picture.sound_paths().into_iter().map(ReadJob::Shape).chain(cover_job) {
            let Some(pictures) = waiting_pictures.get_mut(&job) else { continue };
            pictures.retain(|weak_picture| {
                weak_picture.upgrade().is_some_and(|other_picture| other_picture != *picture)
            });
            if pictures.is_empty() {
                waiting_pictures.remove(&job);
                unwanted_jobs.push(job);
            }
        }
        for queue in [&self.shape_queue, &self.cover_queue] {
            if let Some(jobs) = lock_mutex(&queue.0).as_mut().filter(|_| !unwanted_jobs.is_empty()) {
                jobs.retain(|job| !unwanted_jobs.contains(job));
            }
        }
    }
}

/// Waits until there is something to read, and takes it from the queue. `None`: the queue is closed.
fn wait_for_job(queue: &Queue) -> Option<ReadJob> {
    let mut jobs = lock_mutex(&queue.0);
    loop {
        if let Some(job) = jobs.as_mut()?.pop() {
            return Some(job);
        }
        jobs = queue.1.wait(jobs).unwrap_or_else(|e| e.into_inner());
    }
}

/// What a tile of the grid looks like.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum TileLook {
    /// One shape.
    #[default]
    Sound,
    /// One shape, with the edges of two cards behind it, like a stack.
    Group,
    /// A folder: its cover, or those of the packs in it, or the shapes of up to four of its sounds.
    Folder(PathBuf),
    /// A kit or pack: the shapes of up to four of its sounds.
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

    fn sound_paths(&self) -> Vec<PathBuf> {
        self.imp().sounds.borrow().iter().map(|(path, _)| path.clone()).collect()
    }

    /// The folder that the picture is of. `None`: it is of something else.
    fn folder(&self) -> Option<PathBuf> {
        match &*self.imp().look.borrow() {
            TileLook::Folder(folder) => Some(folder.clone()),
            _ => None,
        }
    }

    fn reset(&self, look: TileLook, sound_paths: Vec<PathBuf>) {
        self.imp().look.replace(look);
        self.imp().covers.replace(vec![]);
        self.imp().sounds.replace(sound_paths.into_iter().map(|path| (path, None)).collect());
        self.queue_draw();
    }

    fn set_shape(&self, path: &PathBuf, shape: &Shape) {
        for (_, sound_shape) in
            self.imp().sounds.borrow_mut().iter_mut().filter(|(sound_path, _)| sound_path == path)
        {
            *sound_shape = Some(shape.clone());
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
        pub look: RefCell<TileLook>,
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

    fn draw_block(snapshot: &gtk::Snapshot, area: &graphene::Rect, radius: f32, colour: &gdk::RGBA) {
        snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(*area, radius));
        snapshot.append_color(colour, area);
        snapshot.pop();
    }

    /// A channel as bars from the middle, up and down.
    fn draw_channel(snapshot: &gtk::Snapshot, area: &graphene::Rect, outline: &Outline, colour: &gdk::RGBA) {
        let bar_count = ((area.width() / 2.0) as usize).clamp(1, MAX_SHAPE_BARS).min(outline.len());
        let (bar_width, half_height) = (area.width() / bar_count as f32, area.height() / 2.0);
        for (i, (lo, hi)) in audio::resize_outline(outline, bar_count).enumerate() {
            let (x, y) = (area.x() + i as f32 * bar_width, area.y() + half_height - hi * half_height);
            let bar =
                graphene::Rect::new(x, y, (bar_width - 0.6).max(0.8), ((hi - lo) * half_height).max(1.0));
            snapshot.append_color(colour, &bar);
        }
    }

    /// All channels, one below the other.
    fn draw_shape(snapshot: &gtk::Snapshot, area: &graphene::Rect, shape: &[Outline], colour: &gdk::RGBA) {
        let lane_height = area.height() / shape.len().max(1) as f32;
        let gap = if shape.len() > 1 { 2.0 } else { 0.0 };
        for (i, outline) in shape.iter().enumerate() {
            let lane = graphene::Rect::new(
                area.x(),
                area.y() + i as f32 * lane_height,
                area.width(),
                (lane_height - gap).max(1.0),
            );
            draw_channel(snapshot, &lane, outline, colour);
        }
    }

    /// Draws the whole cover, as large as there is room for, in the middle.
    fn draw_cover(snapshot: &gtk::Snapshot, room: &graphene::Rect, cover: &gdk::Texture) {
        let (cover_width, cover_height) = (cover.width() as f32, cover.height() as f32);
        let scale = (room.width() / cover_width).min(room.height() / cover_height);
        let (scaled_width, scaled_height) = (cover_width * scale, cover_height * scale);
        let (x, y) = (
            room.x() + (room.width() - scaled_width) / 2.0,
            room.y() + (room.height() - scaled_height) / 2.0,
        );
        let area = graphene::Rect::new(x, y, scaled_width, scaled_height);
        snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(area, 5.0));
        snapshot.append_scaled_texture(cover, gsk::ScalingFilter::Trilinear, &area);
        snapshot.pop();
    }

    /// Where the covers in a collage go: in squares as large as there is room for, in the middle. Of three covers, the
    /// first is large and the two others are beside it.
    pub fn collage_squares(count: usize, room: &graphene::Rect) -> Vec<graphene::Rect> {
        const GAP: f32 = 4.0;
        let (columns, rows) = match count {
            0 | 1 => (1, 1),
            2 => (2, 1),
            4 => (2, 2),
            _ => (3, 2),
        };
        let side_for =
            |total: f32, count_in_row: usize| (total - (count_in_row - 1) as f32 * GAP) / count_in_row as f32;
        let side = side_for(room.width(), columns).min(side_for(room.height(), rows));
        let step = side + GAP;
        // (`columns_in_row`: how many squares wide this row is, so that it can be put in the middle.)
        let square = |column: usize, row: usize, size: f32, columns_in_row: usize| {
            let x =
                room.x() + (room.width() - columns_in_row as f32 * step + GAP) / 2.0 + column as f32 * step;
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
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let size = if orientation == gtk::Orientation::Horizontal { WIDTH } else { HEIGHT };
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (width, height) = (widget.width() as f32, WidgetExt::height(&*widget) as f32);
            let left = ((width - WIDTH as f32) / 2.0).max(0.0);
            let (card_width, card_height) = (width.min(WIDTH as f32), height.min(HEIGHT as f32));
            let text_colour = widget.color();
            let with_alpha = |alpha: f32| text_colour.with_alpha(alpha);
            let sounds = self.sounds.borrow();
            let shape_of = |i: usize| {
                sounds
                    .get(i)
                    .and_then(|(_, sound_shape)| sound_shape.as_deref())
                    .map_or(&[][..], |shape| &shape[..])
            };
            let look = self.look.borrow();
            if matches!(*look, TileLook::Sound | TileLook::Group) {
                // The edges of the cards behind it.
                let cards_behind = if *look == TileLook::Group { 2 } else { 0 };
                let (card_edge, front_top) = (6.0, 6.0 * cards_behind as f32);
                for i in 0..cards_behind {
                    let (top, inset) = (i as f32 * card_edge, (cards_behind - i) as f32 * 9.0);
                    snapshot.push_clip(&graphene::Rect::new(left, top, card_width, card_edge - 1.5));
                    let card = graphene::Rect::new(left + inset, top, card_width - 2.0 * inset, 30.0);
                    draw_block(snapshot, &card, 8.0, &with_alpha(0.25));
                    snapshot.pop();
                }
                let card = graphene::Rect::new(left, front_top, card_width, card_height - front_top);
                draw_block(snapshot, &card, 10.0, &with_alpha(0.07));
                draw_shape(snapshot, &card.inset_r(10.0, 12.0), shape_of(0), &with_alpha(0.85));
                return;
            }
            let covers = self.covers.borrow();
            let card = graphene::Rect::new(left, 0.0, card_width, card_height);
            draw_block(snapshot, &card, 10.0, &with_alpha(0.1));
            if !covers.is_empty() {
                for (cover, square) in
                    covers.iter().zip(collage_squares(covers.len(), &card.inset_r(5.0, 5.0)))
                {
                    draw_cover(snapshot, &square, cover);
                }
                return;
            }
            let (gap, inner) = (6.0, card.inset_r(8.0, 8.0));
            let count = sounds.len().min(4);
            let (columns, rows) = (if count > 2 { 2 } else { 1 }, if count > 1 { 2 } else { 1 });
            let side_for =
                |total: f32, part_count: usize| (total - (part_count - 1) as f32 * gap) / part_count as f32;
            let (small_width, small_height) =
                (side_for(inner.width(), columns), side_for(inner.height(), rows));
            for i in 0..count {
                let (column, row) = ((i % columns) as f32, (i / columns) as f32);
                let small_card = graphene::Rect::new(
                    inner.x() + column * (small_width + gap),
                    inner.y() + row * (small_height + gap),
                    small_width,
                    small_height,
                );
                let background =
                    if adw::StyleManager::default().is_dark() { gdk::RGBA::BLACK } else { gdk::RGBA::WHITE };
                draw_block(snapshot, &small_card, 5.0, &background.with_alpha(0.55));
                draw_shape(snapshot, &small_card.inset_r(5.0, 5.0), shape_of(i), &with_alpha(0.85));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use digistiph_core::covers::find_cover_and_folders;

    #[test]
    fn the_last_job_added_comes_first_and_waiting_ends_with_the_queue() {
        let queue: Queue = Arc::new((
            Mutex::new(Some(vec![ReadJob::Shape("a".into()), ReadJob::Covers("b".into())])),
            Condvar::new(),
        ));
        assert_eq!(
            (wait_for_job(&queue), wait_for_job(&queue)),
            (Some(ReadJob::Covers("b".into())), Some(ReadJob::Shape("a".into())))
        );
        let queue_in_thread = queue.clone();
        let waiting_thread = std::thread::spawn(move || wait_for_job(&queue_in_thread));
        lock_mutex(&queue.0).take();
        queue.1.notify_all();
        assert_eq!(waiting_thread.join().unwrap(), None);
    }

    fn make_picture(file: &Path, width: i32, height: i32) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let pixbuf = gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, false, 8, width, height).unwrap();
        pixbuf.fill(0xffb000ff);
        pixbuf.savev(file, "png", &[]).unwrap();
    }

    /// The beginning of a PNG file that says it is `side` pixels wide and high.
    fn huge_png(side: u32) -> Vec<u8> {
        let mut small_png = std::io::Cursor::new(vec![]);
        image::GrayImage::new(1, 1).write_to(&mut small_png, image::ImageFormat::Png).unwrap();
        let mut bytes = small_png.into_inner();
        // (The width and height are at bytes 16 to 23, after the word IHDR, and a checksum of both comes at byte 29.)
        bytes[16..20].copy_from_slice(&side.to_be_bytes());
        bytes[20..24].copy_from_slice(&side.to_be_bytes());
        let checksum = bytes[12..29].iter().fold(u32::MAX, |crc, byte| {
            (0..8)
                .fold(crc ^ u32::from(*byte), |crc, _| (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg()))
        });
        bytes[29..33].copy_from_slice(&(!checksum).to_be_bytes());
        bytes
    }

    /// Each format that counts as a cover is read, also where GDK's library doesn't know it, and by its contents: the
    /// ending of the name may be wrong.
    #[test]
    fn covers_in_all_formats() {
        let temp_dir = digistiph_core::testutil::TempDir::new("cover-formats");
        // (Twice as wide as high, and larger than a kept cover.)
        let picture = image::RgbImage::from_pixel(
            4 * COVER_SIZE as u32,
            2 * COVER_SIZE as u32,
            image::Rgb([255, 176, 0]),
        );
        let right_size = (COVER_SIZE, COVER_SIZE / 2);
        for ending in digistiph_core::covers::PICTURE_ENDINGS {
            let folder = temp_dir.path().join(ending);
            std::fs::create_dir(&folder).unwrap();
            let file = folder.join(format!("Cover.{ending}"));
            picture.save(&file).unwrap();
            assert_eq!(find_cover_and_folders(&folder).0.as_ref(), Some(&file));
            let misnamed_file = folder.join("Front.png");
            std::fs::copy(&file, &misnamed_file).unwrap();
            for file in [&file, &misnamed_file] {
                let cover = load_with_image_crate(file).unwrap_or_else(|| panic!("{}", file.display()));
                assert_eq!((cover.width(), cover.height()), right_size, "{}", file.display());
                assert!(read_cover(file.clone(), &SharedCovers::default()).is_some(), "{}", file.display());
            }
        }
        let no_picture = temp_dir.path().join("Cover.png");
        std::fs::write(&no_picture, "no picture").unwrap();
        assert!(read_cover(no_picture, &SharedCovers::default()).is_none());
        // A small file with a picture that would take 2.7 GB.
        let huge_picture = temp_dir.path().join("Huge.png");
        std::fs::write(&huge_picture, huge_png(30_000)).unwrap();
        assert!(!has_readable_size(&huge_picture));
        assert!(read_cover(huge_picture, &SharedCovers::default()).is_none());
    }

    #[test]
    fn a_tile_has_six_covers_at_most() {
        let temp_dir = digistiph_core::testutil::TempDir::new("collage-tile");
        let make_cover = |name: &str| make_picture(&temp_dir.path().join(name), 10, 10);
        let cover_count = || read_covers(temp_dir.path(), &SharedCovers::default()).len();
        (1..=3).for_each(|i| make_cover(&format!("Pack {i}/Cover.png")));
        assert_eq!(cover_count(), 3);
        (4..=13).for_each(|i| make_cover(&format!("Pack {i}/Cover.png")));
        assert_eq!(cover_count(), MAX_COVERS_ON_TILE);
        // Its own cover alone.
        make_cover("Cover.png");
        assert_eq!(cover_count(), 1);
    }

    #[test]
    fn collage_squares_are_inside_the_tile_and_apart() {
        let room = gtk::graphene::Rect::new(5.0, 5.0, 166.0, 110.0);
        for count in 1..=MAX_COVERS_ON_TILE {
            let squares = picture::collage_squares(count, &room);
            assert_eq!(squares.len(), count);
            for (i, square) in squares.iter().enumerate() {
                assert!(room.inset_r(-0.1, -0.1).contains_rect(square), "{count}: {square:?}");
                assert!(
                    squares[..i].iter().all(|other_square| square.intersection(other_square).is_none()),
                    "{count}: {square:?}"
                );
            }
        }
    }

    #[test]
    fn covers_are_found_by_name_and_read_again_when_changed() {
        let temp_dir = digistiph_core::testutil::TempDir::new("covers");
        let make_cover =
            |name: &str, width: i32, height: i32| make_picture(&temp_dir.path().join(name), width, height);
        let found_name =
            || find_cover_and_folders(temp_dir.path()).0.map(|path| digistiph_core::fsx::name_of(&path));
        assert_eq!(found_name(), None);
        make_cover("Studio.png", 10, 10);
        make_cover("Particles.png", 10, 10);
        std::fs::write(temp_dir.path().join("Cover.txt"), "").unwrap();
        std::fs::write(temp_dir.path().join("._Cover.png"), "").unwrap();
        std::fs::create_dir(temp_dir.path().join("Front.png")).unwrap();
        assert_eq!(found_name(), None);
        make_cover("Artwork - Some Pack.PNG", 600, 300);
        assert_eq!(found_name().as_deref(), Some("Artwork - Some Pack.PNG"));
        let shared = SharedCovers::default();
        let cover = read_cover(find_cover_and_folders(temp_dir.path()).0.unwrap(), &shared).unwrap();
        assert_eq!((cover.width(), cover.height()), (COVER_SIZE, COVER_SIZE / 2));
        // Only read again when the file has changed.
        assert_eq!(read_cover(find_cover_and_folders(temp_dir.path()).0.unwrap(), &shared).unwrap(), cover);
        make_cover("Artwork - Some Pack.PNG", 300, 600);
        let later_time = SystemTime::now() + std::time::Duration::from_secs(9);
        let file = std::fs::File::options().write(true).open(temp_dir.path().join("Artwork - Some Pack.PNG"));
        file.unwrap().set_modified(later_time).unwrap();
        assert_eq!(
            read_cover(find_cover_and_folders(temp_dir.path()).0.unwrap(), &shared).unwrap().width(),
            COVER_SIZE / 2
        );
        // The plainest name first.
        std::fs::write(temp_dir.path().join("cover.jpg"), "no picture").unwrap();
        assert_eq!(found_name().as_deref(), Some("cover.jpg"));
        assert!(read_covers(temp_dir.path(), &shared).is_empty());
    }
}
