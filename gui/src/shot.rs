//! The screenshot: a picture of the window for the clipboard or a file.
//!
//! A click on the camera takes the picture and opens a menu that says what to do with it. So the picture shows the
//! window at the click, without the menu.
//!
//! The CPU draws the picture like the window itself. It has no title bar and nothing of other windows.

use crate::{AppWindow, Shot};
use slint::{ComponentHandle, Rgba8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, ErrorKind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use mogaki::os::LocalTime;

/// The clipboard, once a picture was put on it. On Linux the picture is only available while this exists.
static CLIPBOARD: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

/// The choices in the menu under the camera.
#[derive(Clone, Copy)]
enum Choice {
    Copy,
    Save,
}

/// The picture that the last click on the camera took, and when. A choice in the menu takes it out. If the menu is
/// closed without one, it stays until the next click replaces it.
type Taken = Rc<RefCell<Option<(SharedPixelBuffer<Rgba8Pixel>, LocalTime)>>>;

/// The folder for the files: `screenshots` beside the runs folder.
pub fn folder() -> PathBuf {
    beside(&mogaki::engine::runs_folder())
}

fn beside(runs: &Path) -> PathBuf {
    runs.parent().map(Path::to_path_buf).unwrap_or_default().join("screenshots")
}

/// Connects the camera in the top row and its menu.
pub fn wire(ui: &AppWindow) {
    let shot = ui.global::<Shot>();
    let taken = Taken::default();
    shot.on_take({
        let (taken, weak) = (taken.clone(), ui.as_weak());
        move || {
            let Some(ui) = weak.upgrade() else { return false };
            let shot = ui.global::<Shot>();
            // One at a time. Copying or saving takes about a tenth of a second.
            if shot.get_busy() {
                return false;
            }
            shot.set_problem("".into());
            shot.set_done(false);
            shot.set_noted(false);
            // The window is drawn again for the picture, with the camera as it looks without the pointer on it.
            shot.set_taking(true);
            let picture = ui.window().take_snapshot();
            shot.set_taking(false);
            match picture {
                Ok(picture) => {
                    *taken.borrow_mut() = Some((picture, mogaki::os::local_time()));
                    true
                }
                Err(e) => {
                    eprintln!("The screenshot couldn't be taken: {e}.");
                    shot.set_problem("The screenshot couldn't be taken.".into());
                    false
                }
            }
        }
    });
    shot.on_copy({
        let (taken, weak) = (taken.clone(), ui.as_weak());
        move || finish(&taken, &weak, Choice::Copy)
    });
    shot.on_save({
        let (taken, weak) = (taken.clone(), ui.as_weak());
        move || finish(&taken, &weak, Choice::Save)
    });
}

/// Copies or saves the picture that was taken, in a thread, so that a moving chart isn't held up. The window then
/// shows whether it worked.
fn finish(taken: &Taken, weak: &slint::Weak<AppWindow>, choice: Choice) {
    let Some(ui) = weak.upgrade() else { return };
    let Some((picture, at)) = taken.borrow_mut().take() else { return };
    ui.global::<Shot>().set_busy(true);
    let (width, height, pixels) = (picture.width(), picture.height(), picture.as_bytes().to_vec());
    let weak = weak.clone();
    std::thread::spawn(move || {
        let went = match choice {
            Choice::Copy => copy(width, height, pixels).map(|_| None),
            Choice::Save => save(&folder(), &at, width, height, &pixels).map(Some).map_err(|e| e.to_string()),
        };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let shot = ui.global::<Shot>();
            shot.set_busy(false);
            match went {
                Ok(file) => {
                    // Only the folder is shown. The file is the newest in it.
                    if let Some(folder) = file.as_deref().and_then(Path::parent) {
                        shot.set_saved_to(folder.display().to_string().into());
                        shot.set_noted(true);
                    }
                    shot.set_done(true);
                }
                Err(e) => {
                    let did = match choice {
                        Choice::Copy => "copied",
                        Choice::Save => "saved",
                    };
                    eprintln!("The screenshot couldn't be {did}: {e}.");
                    shot.set_problem(format!("The screenshot couldn't be {did}.").into());
                }
            }
        });
    });
}

/// Writes the picture to a new file in `folder`, named by the time it was taken: `screenshot_20261221_140533.png`.
/// `pixels` has red, green, blue and alpha of each pixel. The window has no transparency, so the file has none.
fn save(folder: &Path, at: &LocalTime, width: u32, height: u32, pixels: &[u8]) -> std::io::Result<PathBuf> {
    save_as(folder, &format!("screenshot_{}", at.in_a_name()), width, height, pixels)
}

/// Writes the picture to `name`.png in `folder`. If that exists, as for a second picture in the same second, a
/// number is added to the name.
fn save_as(folder: &Path, name: &str, width: u32, height: u32, pixels: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let (path, file) = (1..)
        .find_map(|n| {
            let path = folder.join(if n == 1 { format!("{name}.png") } else { format!("{name}_{n}.png") });
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => None,
                opened => Some(opened.map(|file| (path, file))),
            }
        })
        .expect("a number that is free")?;
    let written = write_png(file, width, height, pixels);
    if written.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    written.map(|_| path)
}

fn write_png(file: File, width: u32, height: u32, pixels: &[u8]) -> std::io::Result<()> {
    let colours: Vec<u8> = pixels.as_chunks::<4>().0.iter().flat_map(|[red, green, blue, _]| [*red, *green, *blue]).collect();
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&colours)?;
    writer.finish()?;
    Ok(())
}

/// Puts the picture on the clipboard.
fn copy(width: u32, height: u32, pixels: Vec<u8>) -> Result<(), String> {
    // `STRESS_GUI_NO_COPY=1` leaves the clipboard alone.
    if mogaki::variables::GUI_NO_COPY.is_set() {
        return Ok(());
    }
    let mut clipboard = CLIPBOARD.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if clipboard.is_none() {
        *clipboard = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
    }
    let picture = arboard::ImageData { width: width as usize, height: height as usize, bytes: pixels.into() };
    clipboard.as_mut().expect("just opened").set_image(picture).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The width, the height and the colours of a PNG file, three bytes a pixel.
    fn read(path: &Path) -> (u32, u32, Vec<u8>) {
        let mut reader = png::Decoder::new(std::io::BufReader::new(File::open(path).unwrap())).read_info().unwrap();
        let mut colours = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut colours).unwrap();
        assert_eq!((info.color_type, info.bit_depth), (png::ColorType::Rgb, png::BitDepth::Eight));
        colours.truncate(info.buffer_size());
        (info.width, info.height, colours)
    }

    fn a_folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("mogaki-shot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    #[test]
    fn the_file_has_the_pictures_colours_and_no_transparency() {
        let folder = a_folder("colours");
        // Two pixels wide, three high. Each pixel is red, green, blue and alpha.
        let pixels: Vec<u8> = (0..6u8).flat_map(|n| [n * 40, 255 - n * 40, n, 255]).collect();
        let path = save_as(&folder.join("not").join("there").join("yet"), "picture", 2, 3, &pixels).unwrap();
        assert_eq!(path.file_name().unwrap(), "picture.png");
        let colours: Vec<u8> = pixels.as_chunks::<4>().0.iter().flat_map(|pixel| pixel[..3].to_vec()).collect();
        assert_eq!(read(&path), (2, 3, colours));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_picture_of_the_same_second_is_another_file() {
        let folder = a_folder("same-second");
        let (dark, light) = ([10, 10, 10, 255], [200, 200, 200, 255]);
        let names: Vec<PathBuf> = [dark, light, dark].iter().map(|pixel| save_as(&folder, "screenshot_20261221_140533", 1, 1, pixel).unwrap()).collect();
        let named: Vec<&str> = names.iter().map(|path| path.file_name().unwrap().to_str().unwrap()).collect();
        assert_eq!(named, ["screenshot_20261221_140533.png", "screenshot_20261221_140533_2.png", "screenshot_20261221_140533_3.png"]);
        // The first file still has the first picture.
        assert_eq!(read(&names[0]).2, [10, 10, 10]);
        assert_eq!(read(&names[1]).2, [200, 200, 200]);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_folder_that_cannot_be_made_is_an_error() {
        let folder = a_folder("no-folder");
        std::fs::create_dir_all(&folder).unwrap();
        // A file is where the folder should be.
        std::fs::write(folder.join("screenshots"), "").unwrap();
        assert!(save(&folder.join("screenshots"), &mogaki::os::local_time(), 1, 1, &[0, 0, 0, 255]).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_files_are_beside_the_runs() {
        assert_eq!(beside(&Path::new("somewhere").join("mogaki").join("runs")), Path::new("somewhere").join("mogaki").join("screenshots"));
        assert_eq!(folder().file_name().unwrap(), "screenshots");
        assert_eq!(folder().parent(), mogaki::engine::runs_folder().parent());
    }
}
