//! System thumbnails: the last resort before the file info card.
//!
//! Uses GNOME's thumbnail factory (libgnome-desktop-4, the library Nautilus uses), so the
//! preview is exactly the thumbnail Nautilus shows: the same freedesktop cache
//! (`~/.cache/thumbnails`), the same thumbnailers (`/usr/share/thumbnailers/*.thumbnailer`,
//! installed by FreeCAD, f3d, LibreOffice, ffmpegthumbnailer…), the same `bwrap` sandbox.
//! Every format someone wrote a thumbnailer for gets a preview, with no code here.
//!
//! The library is opened at runtime: without it there are simply no thumbnails.

use gtk::glib;
use gtk::glib::translate::from_glib_full;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::OnceLock;

type Factory = *mut c_void;
type GBool = c_int;

/// `GnomeDesktopThumbnailSize`.
#[derive(Clone, Copy)]
#[repr(C)]
#[allow(dead_code)]
enum Size {
    Normal = 0,  // 128 px
    Large = 1,   // 256 px
    XLarge = 2,  // 512 px
    XXLarge = 3, // 1024 px
}

/// Largest first: the best cached thumbnail wins.
const LOOKUP_SIZES: [Size; 4] = [Size::XXLarge, Size::XLarge, Size::Large, Size::Normal];
/// Size of the thumbnails we generate ourselves (the one Nautilus uses at its larger zooms).
const GENERATE_SIZE: Size = Size::XLarge;

struct Api {
    _lib: libloading::Library,
    new: unsafe extern "C" fn(Size) -> Factory,
    lookup: unsafe extern "C" fn(Factory, *const c_char, libc_time_t) -> *mut c_char,
    has_valid_failed: unsafe extern "C" fn(Factory, *const c_char, libc_time_t) -> GBool,
    can_thumbnail: unsafe extern "C" fn(Factory, *const c_char, *const c_char, libc_time_t) -> GBool,
    generate: unsafe extern "C" fn(Factory, *const c_char, *const c_char, *mut c_void, *mut *mut glib::ffi::GError) -> *mut c_void,
    save: unsafe extern "C" fn(Factory, *mut c_void, *const c_char, libc_time_t, *mut c_void, *mut *mut glib::ffi::GError) -> GBool,
    create_failed: unsafe extern "C" fn(Factory, *const c_char, libc_time_t, *mut c_void, *mut *mut glib::ffi::GError) -> GBool,
}

#[allow(non_camel_case_types)]
type libc_time_t = i64;

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: loading a system library and looking up functions with the signatures of
        // libgnome-desktop/gnome-desktop-thumbnail.h (time_t is 64-bit on our targets).
        unsafe {
            let lib = libloading::Library::new("libgnome-desktop-4.so.2").ok()?;
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get($name).ok()?
                };
            }
            Some(Api {
                new: sym!("gnome_desktop_thumbnail_factory_new"),
                lookup: sym!("gnome_desktop_thumbnail_factory_lookup"),
                has_valid_failed: sym!("gnome_desktop_thumbnail_factory_has_valid_failed_thumbnail"),
                can_thumbnail: sym!("gnome_desktop_thumbnail_factory_can_thumbnail"),
                generate: sym!("gnome_desktop_thumbnail_factory_generate_thumbnail"),
                save: sym!("gnome_desktop_thumbnail_factory_save_thumbnail"),
                create_failed: sym!("gnome_desktop_thumbnail_factory_create_failed_thumbnail"),
                _lib: lib,
            })
        }
    })
    .as_ref()
}

/// A factory, unref'd on drop.
struct FactoryRef(Factory);

impl FactoryRef {
    fn new(api: &Api, size: Size) -> Option<Self> {
        // SAFETY: returns a new GObject reference (or NULL).
        let f = unsafe { (api.new)(size) };
        (!f.is_null()).then_some(Self(f))
    }
}

impl Drop for FactoryRef {
    fn drop(&mut self) {
        // SAFETY: we own one reference.
        unsafe { glib::gobject_ffi::g_object_unref(self.0.cast()) }
    }
}

/// Take a `char*` owned by the caller (g_free) and turn it into a path.
unsafe fn take_path(p: *mut c_char) -> Option<PathBuf> {
    if p.is_null() {
        return None;
    }
    let path = PathBuf::from(CStr::from_ptr(p).to_string_lossy().into_owned());
    glib::ffi::g_free(p.cast());
    Some(path)
}

unsafe fn take_error(err: *mut glib::ffi::GError) -> String {
    if err.is_null() {
        return "unknown error".into();
    }
    let err: glib::Error = from_glib_full(err);
    err.message().to_string()
}

/// Where the thumbnail failed, if it did: shown in the info card.
pub enum Outcome {
    Found(PathBuf),
    /// No thumbnailer for this type, or a previous attempt failed (cached as failed).
    Unavailable,
    Failed(String),
}

/// Find the thumbnail of `uri`, or make one. Blocking: call from `gio::spawn_blocking`.
/// `mtime` is the file's modification time (Unix seconds): stale thumbnails are ignored.
pub fn find_or_generate(uri: &str, mime: &str, mtime: i64) -> Outcome {
    let Some(api) = api() else { return Outcome::Unavailable };
    let (Ok(c_uri), Ok(c_mime)) = (CString::new(uri), CString::new(mime)) else { return Outcome::Unavailable };

    for size in LOOKUP_SIZES {
        let Some(factory) = FactoryRef::new(api, size) else { continue };
        // SAFETY: valid factory and NUL-terminated strings; the result is ours to free.
        if let Some(path) = unsafe { take_path((api.lookup)(factory.0, c_uri.as_ptr(), mtime)) } {
            return Outcome::Found(path);
        }
    }

    let Some(factory) = FactoryRef::new(api, GENERATE_SIZE) else { return Outcome::Unavailable };
    // SAFETY: as above; the pixbuf returned by generate is a new reference, unref'd here.
    unsafe {
        if (api.has_valid_failed)(factory.0, c_uri.as_ptr(), mtime) != 0
            || (api.can_thumbnail)(factory.0, c_uri.as_ptr(), c_mime.as_ptr(), mtime) == 0
        {
            return Outcome::Unavailable;
        }
        let mut err = std::ptr::null_mut();
        let pixbuf = (api.generate)(factory.0, c_uri.as_ptr(), c_mime.as_ptr(), std::ptr::null_mut(), &mut err);
        if pixbuf.is_null() {
            let msg = take_error(err);
            // Remember the failure, like Nautilus: the thumbnailer is not run again until
            // the file changes.
            let mut err2 = std::ptr::null_mut();
            if (api.create_failed)(factory.0, c_uri.as_ptr(), mtime, std::ptr::null_mut(), &mut err2) == 0 {
                let _ = take_error(err2);
            }
            return Outcome::Failed(msg);
        }
        let mut err = std::ptr::null_mut();
        let saved = (api.save)(factory.0, pixbuf, c_uri.as_ptr(), mtime, std::ptr::null_mut(), &mut err) != 0;
        glib::gobject_ffi::g_object_unref(pixbuf.cast());
        if !saved {
            return Outcome::Failed(format!("cannot save the thumbnail: {}", take_error(err)));
        }
        match take_path((api.lookup)(factory.0, c_uri.as_ptr(), mtime)) {
            Some(path) => Outcome::Found(path),
            None => Outcome::Failed("the thumbnail was saved but cannot be found".into()),
        }
    }
}
