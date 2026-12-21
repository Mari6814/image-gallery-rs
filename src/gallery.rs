use std::{
    collections::hash_map::DefaultHasher,
    fs,
    hash::{Hash, Hasher},
    io,
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

use walkdir::{DirEntry, WalkDir};

pub const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "bmp", "avif", "svg"];

/// One image discovered in the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageEntry {
    /// Path relative to the workspace, always with `/` separators.
    pub id: String,
    /// File name, e.g. `lake.jpg`.
    pub name: String,
    /// Directory relative to the workspace, empty for the root.
    pub dir: String,
    /// Last modification time in nanoseconds since the Unix epoch.
    pub modified: u128,
}

impl ImageEntry {
    pub fn path(&self) -> String {
        if self.dir.is_empty() {
            self.name.clone()
        } else {
            format!("{}/{}", self.dir, self.name)
        }
    }
}

/// The workspace being served, plus the cache directory for thumbnails.
#[derive(Debug, Clone)]
pub struct Gallery {
    root: PathBuf,
    cache_dir: PathBuf,
    /// How many directory levels below the workspace to scan.
    max_depth: usize,
}

impl Gallery {
    pub fn new(root: PathBuf, cache_dir: PathBuf) -> io::Result<Self> {
        Self::with_depth(root, cache_dir, 3)
    }

    pub fn with_depth(root: PathBuf, cache_dir: PathBuf, max_depth: usize) -> io::Result<Self> {
        Ok(Self {
            root: root.canonicalize()?,
            cache_dir,
            max_depth,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn max_depth(&self) -> usize {
        self.max_depth
    }

    /// Walk the workspace and return every image, sorted by path.
    pub fn list(&self) -> Vec<ImageEntry> {
        let mut images: Vec<ImageEntry> = Vec::new();
        // WalkDir counts the workspace itself as depth 0, so files in the
        // workspace root are depth 1. A max depth of N descends N directories.
        let walker = WalkDir::new(&self.root)
            .max_depth(self.max_depth.saturating_add(1))
            .follow_links(false)
            .into_iter()
            .filter_entry(visible);
        for entry in walker.filter_map(Result::ok) {
            if !entry.file_type().is_file() || !is_image_path(entry.path()) {
                continue;
            }
            let Ok(relative) = entry.path().strip_prefix(&self.root) else {
                continue;
            };
            let parts: Vec<String> = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect();
            let Some((name, dir)) = parts.split_last() else {
                continue;
            };
            let modified = entry
                .metadata()
                .ok()
                .and_then(|meta| meta.modified().ok())
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            images.push(ImageEntry {
                id: parts.join("/"),
                name: name.clone(),
                dir: dir.join("/"),
                modified,
            });
        }
        images.sort_by(|a, b| {
            a.id.to_lowercase()
                .cmp(&b.id.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });
        images
    }

    /// Resolve an id from the URL to a real file inside the workspace.
    /// Rejects absolute paths, `..`, non-images and symlinks that escape the
    /// workspace.
    pub fn resolve(&self, id: &str) -> Option<PathBuf> {
        if id.is_empty() || id.starts_with('/') || id.contains('\0') {
            return None;
        }
        let relative = Path::new(id);
        if !is_image_path(relative) {
            return None;
        }
        for component in relative.components() {
            match component {
                Component::Normal(_) | Component::CurDir => {}
                _ => return None,
            }
        }
        let canonical = fs::canonicalize(self.root.join(relative)).ok()?;
        if canonical.starts_with(&self.root) && canonical.is_file() {
            Some(canonical)
        } else {
            None
        }
    }

    /// Return a cached JPEG thumbnail for `id`, rendering it on first use.
    /// Returns `None` when the image cannot be decoded; callers fall back to
    /// serving the original file.
    pub fn thumbnail(&self, id: &str, width: u32) -> Option<PathBuf> {
        let source = self.resolve(id)?;
        let meta = fs::metadata(&source).ok()?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);

        let mut hasher = DefaultHasher::new();
        id.hash(&mut hasher);
        width.hash(&mut hasher);
        meta.len().hash(&mut hasher);
        modified.hash(&mut hasher);
        let key = format!("{:016x}", hasher.finish());

        let cache_dir = self.cache_dir.join("thumbs");
        let target = cache_dir.join(format!("{key}.jpg"));
        if target.is_file() {
            return Some(target);
        }

        if let Err(err) = fs::create_dir_all(&cache_dir) {
            eprintln!("thumbnail cache {}: {err}", cache_dir.display());
            return None;
        }

        let bytes = match render_thumbnail(&source, width) {
            Ok(bytes) => bytes,
            Err(err) => {
                eprintln!("thumbnail {}: {err}", source.display());
                return None;
            }
        };

        let tmp = cache_dir.join(format!("{key}.{}.tmp", std::process::id()));
        if let Err(err) = fs::write(&tmp, &bytes) {
            eprintln!("thumbnail write {}: {err}", tmp.display());
            return None;
        }
        if fs::rename(&tmp, &target).is_err() {
            let _ = fs::remove_file(&tmp);
            if !target.is_file() {
                return None;
            }
        }
        Some(target)
    }
}

fn visible(entry: &DirEntry) -> bool {
    if entry.depth() == 0 {
        return true;
    }
    // Don't descend into hidden directories such as .git, but keep hidden
    // files (an image called .cover.png is still an image).
    !(entry.file_type().is_dir() && entry.file_name().to_string_lossy().starts_with('.'))
}

pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            IMAGE_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
        .unwrap_or(false)
}

fn render_thumbnail(source: &Path, width: u32) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;

    let image = image::ImageReader::open(source)
        .map_err(|err| err.to_string())?
        .with_guessed_format()
        .map_err(|err| err.to_string())?
        .decode()
        .map_err(|err| err.to_string())?;
    let thumb = image.thumbnail(width, width);
    let rgb = flatten(&thumb);

    let mut out = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82);
    encoder
        .write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|err| err.to_string())?;
    Ok(out)
}

/// Composite transparent pixels onto the app's dark background before
/// encoding as JPEG.
fn flatten(image: &image::DynamicImage) -> image::RgbImage {
    const BG: [u8; 3] = [12, 12, 14];
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut out = image::RgbImage::new(width, height);
    for (x, y, pixel) in rgba.enumerate_pixels() {
        let alpha = u32::from(pixel[3]);
        let blend = |channel: u8, background: u8| {
            ((u32::from(channel) * alpha + u32::from(background) * (255 - alpha)) / 255) as u8
        };
        out.put_pixel(
            x,
            y,
            image::Rgb([
                blend(pixel[0], BG[0]),
                blend(pixel[1], BG[1]),
                blend(pixel[2], BG[2]),
            ]),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("nature")).unwrap();
        let image = image::RgbImage::from_pixel(4, 3, image::Rgb([200, 40, 90]));
        image.save(dir.path().join("nature/lake.png")).unwrap();
        image.save(dir.path().join("root.jpg")).unwrap();
        std::fs::write(dir.path().join("notes.txt"), "not an image").unwrap();
        dir
    }

    #[test]
    fn lists_only_images_with_relative_paths() {
        let dir = workspace();
        let gallery = Gallery::new(dir.path().to_path_buf(), dir.path().join("cache")).unwrap();
        let images = gallery.list();
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].id, "nature/lake.png");
        assert_eq!(images[0].dir, "nature");
        assert_eq!(images[0].name, "lake.png");
        assert_eq!(images[1].id, "root.jpg");
        assert_eq!(images[1].path(), "root.jpg");
    }

    #[test]
    fn resolve_rejects_traversal_and_non_images() {
        let dir = workspace();
        let gallery = Gallery::new(dir.path().to_path_buf(), dir.path().join("cache")).unwrap();
        assert!(gallery.resolve("nature/lake.png").is_some());
        assert!(gallery.resolve("./nature/./lake.png").is_some());
        for bad in [
            "..",
            "../root.jpg",
            "nature/../../root.jpg",
            "./../root.jpg",
            "nature/../..",
            "/etc/passwd",
            "//etc/passwd",
            "C:\\Windows\\x.png",
            "lake\0.png",
            "notes.txt",
            "missing.png",
        ] {
            assert!(gallery.resolve(bad).is_none(), "should reject {bad:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn resolve_rejects_symlinks_that_escape_the_workspace() {
        let dir = workspace();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.jpg");
        image::RgbImage::from_pixel(2, 2, image::Rgb([1, 2, 3]))
            .save(&secret)
            .unwrap();
        std::os::unix::fs::symlink(&secret, dir.path().join("escape.jpg")).unwrap();

        let gallery = Gallery::new(dir.path().to_path_buf(), dir.path().join("cache")).unwrap();
        assert!(gallery.resolve("escape.jpg").is_none());
        assert!(gallery.list().iter().all(|entry| entry.id != "escape.jpg"));
    }

    #[test]
    fn depth_limits_nested_directories() {
        let dir = tempfile::tempdir().unwrap();
        let image = image::RgbImage::from_pixel(2, 2, image::Rgb([10, 20, 30]));
        std::fs::create_dir_all(dir.path().join("a/b/c/d")).unwrap();
        image.save(dir.path().join("root.png")).unwrap();
        image.save(dir.path().join("a/one.png")).unwrap();
        image.save(dir.path().join("a/b/two.png")).unwrap();
        image.save(dir.path().join("a/b/c/three.png")).unwrap();
        image.save(dir.path().join("a/b/c/d/four.png")).unwrap();

        let shallow =
            Gallery::with_depth(dir.path().to_path_buf(), dir.path().join("cache"), 2).unwrap();
        let ids: Vec<String> = shallow.list().into_iter().map(|image| image.id).collect();
        assert_eq!(ids, vec!["a/b/two.png", "a/one.png", "root.png"]);

        let default = Gallery::new(dir.path().to_path_buf(), dir.path().join("cache")).unwrap();
        assert_eq!(default.list().len(), 4);

        let root_only =
            Gallery::with_depth(dir.path().to_path_buf(), dir.path().join("cache"), 0).unwrap();
        assert_eq!(root_only.list().len(), 1);
    }

    #[test]
    fn thumbnails_are_jpegs_and_cached() {
        let dir = workspace();
        let gallery = Gallery::new(dir.path().to_path_buf(), dir.path().join("cache")).unwrap();
        let first = gallery.thumbnail("nature/lake.png", 320).unwrap();
        let second = gallery.thumbnail("nature/lake.png", 320).unwrap();
        assert_eq!(first, second);
        let bytes = std::fs::read(&first).unwrap();
        assert_eq!(&bytes[..2], &[0xff, 0xd8], "JPEG magic");
        assert!(gallery.thumbnail("missing.png", 320).is_none());
    }
}
