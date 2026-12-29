//! The scan cursor on disk: one file per config under the state directory, so the module, the
//! command line tool and the app continue one another's scan.

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use lee::AccountId;
use sdk::scan::Cursor;

use crate::error::{Error, Result};

/// Bump when [`Cursor`]'s encoding changes: a file of another version is started over.
const VERSION: u8 = 1;

/// `<state_dir>/<config>.v04.cursor`. Not the name the v0.2.4 tools use, whose file is JSON.
#[must_use]
pub fn path(state_dir: &Path, config: AccountId) -> PathBuf {
    state_dir.join(format!("{config}.v04.cursor"))
}

fn io_err(path: &Path, reason: impl ToString) -> Error {
    Error::Io {
        path: path.display().to_string(),
        reason: reason.to_string(),
    }
}

/// The stored cursor. No file, or one written by another version, is a fresh start; a damaged one
/// is an error that names the file, since starting over silently would hide a broken disk.
pub fn load(path: &Path) -> Result<Cursor> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Cursor::default()),
        Err(err) => return Err(io_err(path, err)),
    };
    match bytes.split_first() {
        Some((&VERSION, cursor)) => borsh::from_slice(cursor).map_err(|err| {
            io_err(
                path,
                format!("not a scan cursor ({err}); delete it to rescan"),
            )
        }),
        Some(_) => Ok(Cursor::default()),
        None => Err(io_err(path, "empty; delete it to rescan")),
    }
}

/// Replaces the file in one step, so a reader sees the old cursor or the new one.
pub fn save(path: &Path, cursor: &Cursor) -> Result<()> {
    let mut bytes = vec![VERSION];
    borsh::to_writer(&mut bytes, cursor).map_err(|err| io_err(path, err))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|err| io_err(dir, err))?;
    }
    let partial = path.with_extension(format!("cursor.{}.tmp", std::process::id()));
    fs::write(&partial, bytes)
        .and_then(|()| fs::rename(&partial, path))
        .map_err(|err| {
            let _leftover = fs::remove_file(&partial);
            io_err(path, err)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_round_trips_and_no_file_is_a_fresh_start() {
        let dir = tempfile::tempdir().expect("dir");
        let file = path(&dir.path().join("new"), AccountId::new([7; 32]));
        assert_eq!(load(&file), Ok(Cursor::default()));
        let cursor = Cursor {
            last_block: 9,
            last_hash: Some([1; 32]),
            ..Cursor::default()
        };
        save(&file, &cursor).expect("saves");
        assert_eq!(load(&file), Ok(cursor));
        let left = fs::read_dir(file.parent().expect("dir")).expect("lists");
        assert_eq!(left.count(), 1, "no temporary file stays");
    }

    #[test]
    fn a_damaged_file_is_an_error_and_another_version_starts_over() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("x.v04.cursor");
        for damaged in [vec![], vec![VERSION, 1, 2]] {
            fs::write(&file, damaged).expect("writes");
            assert_eq!(load(&file).expect_err("refused").kind(), "io");
        }
        fs::write(&file, [VERSION + 1, 1, 2]).expect("writes");
        assert_eq!(load(&file), Ok(Cursor::default()));
    }
}
