//! File dialogs, and reading and writing files without holding up the main
//! loop. This also works with Flatpak's document portal and remote folders.

use gtk::gio::prelude::*;
use gtk::{gio, glib};

const PRIORITY: glib::Priority = glib::Priority::DEFAULT;

/// Why a file couldn't be read.
#[derive(Debug)]
pub enum ReadError {
    TooLarge(usize),
    Io(glib::Error),
}

/// A dialog for files called `name` in it, with the MIME types and patterns
/// `kinds`, or for all others.
pub fn file_dialog(title: &str, name: &str, kinds: &[&str]) -> gtk::FileDialog {
    let filters = [(name, kinds), ("All files", &["*"][..])].map(|(name, kinds)| {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(name));
        let (types, patterns): (Vec<&str>, Vec<_>) = kinds.iter().partition(|k| k.contains('/'));
        types.into_iter().for_each(|t| filter.add_mime_type(t));
        patterns.into_iter().for_each(|p| filter.add_pattern(p));
        filter
    });
    let filters = gio::ListStore::from_iter(filters);
    gtk::FileDialog::builder()
        .title(title)
        .modal(true)
        .filters(&filters)
        .build()
}

/// The name of `file` without its folder.
pub fn file_name(file: &gio::File) -> String {
    file.basename().unwrap_or_default().to_string_lossy().into()
}

/// The content of `file`. Stops as soon as that is more than `limit` bytes.
pub async fn read_file(file: &gio::File, limit: usize) -> Result<Vec<u8>, ReadError> {
    let stream = file.read_future(PRIORITY).await.map_err(ReadError::Io)?;
    let mut content = vec![];
    let result = loop {
        let wanted = (limit + 1 - content.len()).min(64 * 1024);
        match stream.read_bytes_future(wanted, PRIORITY).await {
            Err(e) => break Err(ReadError::Io(e)),
            Ok(chunk) if chunk.is_empty() => break Ok(content),
            Ok(chunk) => content.extend_from_slice(&chunk),
        }
        if content.len() > limit {
            break Err(ReadError::TooLarge(limit));
        }
    };
    stream.close_async(PRIORITY, gio::Cancellable::NONE, |_| {});
    result
}

/// Writes `content` to `file` in place of what's there.
pub async fn write_file(file: &gio::File, content: Vec<u8>) -> Result<(), glib::Error> {
    let flags = gio::FileCreateFlags::REPLACE_DESTINATION;
    let written = file.replace_contents_future(content, None, false, flags);
    written.await.map(drop).map_err(|(_, e)| e)
}

#[cfg(test)]
pub(crate) mod tests;
