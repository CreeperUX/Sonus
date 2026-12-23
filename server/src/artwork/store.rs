//! Ported from Navidrome (GPL-3.0), © the Navidrome authors.
//!
//! The pictures that are in no file of their own (`core/artwork/image_store.go`): those taken out of songs, put together for
//! playlists, or fetched from outside. Each is `<DataFolder>/artwork/hashed/<ab>/<cd>/<hash>.<ext>`, named by its bytes.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// `extForMime`: part of where a picture is, so it never changes.
pub fn extension(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => ".jpg",
        "image/png" => ".png",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        _ => ".img",
    }
}

/// `validHash`: 16 lowercase hexadecimal digits. Anything else must not become a path.
pub fn is_hash(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub struct Store {
    root: PathBuf,
}

/// What a sweep did.
#[derive(Debug, Default, PartialEq)]
pub struct Swept {
    pub removed: usize,
    pub failed: usize,
}

impl Store {
    /// The store of a data folder.
    pub fn of(data_folder: &Path) -> Store {
        Store::at(data_folder.join("artwork").join("hashed"))
    }

    /// A store in a folder of its own.
    pub fn at(root: PathBuf) -> Store {
        Store { root }
    }

    /// Where a picture is. `hash` is one ([`is_hash`]).
    pub fn file(&self, hash: &str, mime: &str) -> PathBuf {
        self.root.join(&hash[0..2]).join(&hash[2..4]).join(format!("{hash}{}", extension(mime)))
    }

    /// Puts a picture there: whole, or not at all. One that is there already is only touched, so that a sweep spares it.
    pub fn write(&self, hash: &str, mime: &str, bytes: &[u8]) -> io::Result<()> {
        if !is_hash(hash) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("not a picture's hash: {hash:?}")));
        }
        let file = self.file(hash, mime);
        let touched = File::options().append(true).open(&file).and_then(|there| {
            // (its name is its content: another length can only be a file cut short)
            if there.metadata()?.len() != bytes.len() as u64 {
                return Err(io::Error::other("cut short"));
            }
            there.set_modified(SystemTime::now())
        });
        if touched.is_ok() {
            return Ok(());
        }
        let folder = file.parent().expect("a file in a folder");
        fs::create_dir_all(folder)?;
        let random = crate::id::random_hex(6).map_err(|e| io::Error::other(e.to_string()))?;
        let draft = folder.join(format!(".{hash}.tmp{random}"));
        let written = (|| {
            let mut out = File::create_new(&draft)?;
            out.write_all(bytes)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                out.set_permissions(fs::Permissions::from_mode(0o640))?;
            }
            // (its bytes before its name: after a power cut there is no empty file under it)
            out.sync_all()?;
            drop(out);
            fs::rename(&draft, &file)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&draft);
        }
        written
    }

    /// Whether there is anything in the store.
    pub fn holds_any(&self) -> bool {
        fs::read_dir(&self.root).is_ok_and(|mut entries| entries.next().is_some())
    }

    /// `Sweep`: removes the files last written before `before` that `keep` (their hash, their extension with its dot) does
    /// not want, and drafts nobody finished. One that cannot be removed does not stop the rest.
    pub fn sweep(&self, before: SystemTime, keep: &dyn Fn(&str, &str) -> bool) -> io::Result<Swept> {
        let mut swept = Swept::default();
        let mut folders = vec![self.root.clone()];
        while let Some(folder) = folders.pop() {
            let entries = match fs::read_dir(&folder) {
                Ok(entries) => entries,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            for entry in entries {
                let entry = entry?;
                // (of the entry itself: a link is neither followed nor taken for a folder)
                let meta = entry.metadata()?;
                if meta.is_dir() {
                    folders.push(entry.path());
                    continue;
                }
                if meta.modified()? >= before {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let (hash, extension) = name.rfind('.').map_or((name.as_str(), ""), |at| name.split_at(at));
                if !name.starts_with('.') && keep(hash, extension) {
                    continue;
                }
                match fs::remove_file(entry.path()) {
                    Ok(()) => swept.removed += 1,
                    Err(_) => swept.failed += 1,
                }
            }
        }
        Ok(swept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_picture_is_written_whole_and_swept_when_nobody_wants_it() {
        let root = std::env::temp_dir().join(format!("sonus-store-{}", crate::id::random_hex(8).unwrap()));
        let store = Store::at(root.clone());
        let (one, two) = ("33401af5b95c979a", "560ad02e92edcc95");
        assert!(store.file(one, "image/jpeg").ends_with(Path::new("33").join("40").join("33401af5b95c979a.jpg")));
        assert!(store.file(one, "application/octet-stream").to_string_lossy().ends_with(".img"));
        assert_eq!(store.sweep(SystemTime::now(), &|_, _| false).unwrap(), Swept::default(), "no store yet");
        store.write(one, "image/jpeg", b"one").unwrap();
        store.write(two, "image/png", b"two").unwrap();
        assert_eq!(fs::read(store.file(one, "image/jpeg")).unwrap(), b"one");
        assert_eq!(fs::read_dir(store.file(one, "image/jpeg").parent().unwrap()).unwrap().count(), 1, "no draft is left");
        for bad in ["../../../etc/pas", "33401AF5B95C979A", "", "33401af5b95c979a0"] {
            assert!(store.write(bad, "image/jpeg", b"x").is_err(), "{bad}");
        }
        // one that was cut short is written anew; one that is whole is only touched
        fs::write(store.file(one, "image/jpeg"), b"o").unwrap();
        store.write(one, "image/jpeg", b"one").unwrap();
        assert_eq!(fs::read(store.file(one, "image/jpeg")).unwrap(), b"one");
        let long_ago = SystemTime::now() - Duration::from_secs(7200);
        let age = |file: PathBuf| File::options().append(true).open(file).unwrap().set_modified(long_ago).unwrap();
        age(store.file(one, "image/jpeg"));
        store.write(one, "image/jpeg", b"one").unwrap();
        assert!(fs::metadata(store.file(one, "image/jpeg")).unwrap().modified().unwrap() > long_ago);
        // swept: what is old and unwanted, under another extension than its own, or a draft
        let hour_ago = SystemTime::now() - Duration::from_secs(3600);
        let draft = store.file(two, "image/png").with_file_name(".560ad02e92edcc95.tmp1");
        fs::write(&draft, b"half").unwrap();
        fs::write(store.file(two, "image/jpeg"), b"two").unwrap();
        for file in [store.file(two, "image/png"), store.file(two, "image/jpeg"), draft.clone()] {
            age(file);
        }
        let wanted = |hash: &str, extension: &str| hash == two && extension == ".png";
        assert_eq!(store.sweep(hour_ago, &wanted).unwrap(), Swept { removed: 2, failed: 0 });
        assert!(store.file(one, "image/jpeg").exists(), "written a moment ago");
        assert!(store.file(two, "image/png").exists() && !draft.exists() && !store.file(two, "image/jpeg").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
