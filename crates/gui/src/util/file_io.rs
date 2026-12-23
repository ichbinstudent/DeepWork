//! Shared async GIO file transfer helpers so file I/O never blocks the GTK
//! main thread and works seamlessly with Flatpak document portals and GVFS
//! remote mounts.

use gtk::gio::prelude::*;
use gtk::{gio, glib};

const READ_CHUNK_BYTES: usize = 64 * 1024;

/// Error returned by [`read_file_bounded_async`].
#[derive(Debug)]
pub enum ReadImportError {
    Cancelled,
    TooLarge(usize),
    Io(glib::Error),
}

fn classify_gio_error(err: glib::Error) -> ReadImportError {
    if err.matches(gio::IOErrorEnum::Cancelled) {
        ReadImportError::Cancelled
    } else {
        ReadImportError::Io(err)
    }
}

/// Asynchronously stream up to `max_bytes` from `file` in 64 KiB chunks.
///
/// Aborts and closes the stream as soon as buffered bytes would exceed
/// `max_bytes`, avoiding unbounded memory allocation on oversized files.
pub async fn read_file_bounded_async(
    file: &gio::File,
    max_bytes: usize,
    cancellable: Option<&gio::Cancellable>,
) -> Result<Vec<u8>, ReadImportError> {
    if cancellable.is_some_and(gio::Cancellable::is_cancelled) {
        return Err(ReadImportError::Cancelled);
    }
    let (tx, rx) = async_channel::bounded(1);
    file.read_async(glib::Priority::DEFAULT, cancellable, move |res| {
        let _ = tx.send_blocking(res);
    });
    let stream = match rx.recv().await {
        Ok(Ok(stream)) => stream,
        Ok(Err(e)) => return Err(classify_gio_error(e)),
        Err(_) => return Err(ReadImportError::Cancelled),
    };

    let mut buf = Vec::new();
    loop {
        if cancellable.is_some_and(gio::Cancellable::is_cancelled) {
            stream.close_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, |_| {});
            return Err(ReadImportError::Cancelled);
        }
        let remaining = max_bytes.saturating_sub(buf.len());
        let chunk_len = READ_CHUNK_BYTES.min(remaining + 1);
        let (tx, rx) = async_channel::bounded(1);
        stream.read_bytes_async(
            chunk_len,
            glib::Priority::DEFAULT,
            cancellable,
            move |res| {
                let _ = tx.send_blocking(res);
            },
        );
        let chunk = match rx.recv().await {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(e)) => {
                stream.close_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, |_| {});
                return Err(classify_gio_error(e));
            }
            Err(_) => {
                stream.close_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, |_| {});
                return Err(ReadImportError::Cancelled);
            }
        };
        if chunk.is_empty() {
            break;
        }
        if buf.len() + chunk.len() > max_bytes {
            stream.close_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, |_| {});
            return Err(ReadImportError::TooLarge(max_bytes));
        }
        buf.extend_from_slice(&chunk);
    }
    stream.close_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, |_| {});
    Ok(buf)
}

/// Asynchronously write `bytes` to `file` using
/// [`gio::File::replace_contents_async`] with
/// [`gio::FileCreateFlags::REPLACE_DESTINATION`].
pub async fn write_file_bytes_async(file: &gio::File, bytes: Vec<u8>) -> Result<(), glib::Error> {
    let (tx, rx) = async_channel::bounded(1);
    file.replace_contents_async(
        bytes,
        None,
        false,
        gio::FileCreateFlags::REPLACE_DESTINATION,
        gio::Cancellable::NONE,
        move |res| {
            let _ = tx.send_blocking(res.map(|_| ()).map_err(|(_, err)| err));
        },
    );
    match rx.recv().await {
        Ok(res) => res,
        Err(_) => Err(glib::Error::new(
            gio::IOErrorEnum::Cancelled,
            "file write cancelled",
        )),
    }
}

#[cfg(test)]
mod tests;
