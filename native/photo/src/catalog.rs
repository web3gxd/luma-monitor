//! Optional, read-only snapshot of a closed Lightroom catalog beside the selected photos.
use super::{
    Rating,
    files::{Asset, Root, absent},
    key,
};
use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_void};
use std::fmt::Write as _;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

#[derive(Default)]
pub struct Catalog {
    pub marks: HashMap<String, Rating>,
    pub warning: String,
}

fn busy(path: &Path) -> bool {
    [".lock", "-wal", "-shm", "-journal"]
        .into_iter()
        .any(|suffix| {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            !absent(Path::new(&name)).unwrap_or(false)
        })
}

impl Catalog {
    pub fn load(root: &Root) -> Self {
        let Some(name) = root.path.file_name().and_then(|n| n.to_str()) else {
            return Self::default();
        };
        let mut file = root.path.join(format!("{name}.lrcat"));
        if absent(&file).unwrap_or(false) {
            let nested = root.path.join(name);
            if !nested.symlink_metadata().is_ok_and(|m| {
                m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
            }) {
                return Self::default();
            }
            file = nested.join(format!("{name}.lrcat"));
        }
        if absent(&file).unwrap_or(false) {
            return Self::default();
        }
        let read = || {
            if busy(&file) {
                return None;
            }
            let catalog = Asset::read(&file).ok()??;
            let _guard = catalog.open().ok()?;
            let dir = root.display();
            let relative = file.strip_prefix(&root.path).ok()?;
            let uri = sqlite_uri(&dir.join(relative))?;
            let marks = query(&uri, &dir.to_str()?.replace('\\', "/"))?;
            (!busy(&file)).then_some(marks)
        };
        if let Some(marks) = read() {
            Self {
                marks,
                warning: String::new(),
            }
        } else {
            Self {
                marks: HashMap::new(),
                warning: "Каталог Lightroom недоступен. Закрой Lightroom и открой папку заново"
                    .into(),
            }
        }
    }
}

fn sqlite_uri(path: &Path) -> Option<CString> {
    let path = path.to_str()?.replace('\\', "/");
    let mut uri = String::from(if path.starts_with("//") {
        "file://"
    } else {
        "file:///"
    });
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"/:._-".contains(&b) {
            uri.push(b as char);
        } else {
            write!(uri, "%{b:02X}").unwrap();
        }
    }
    uri.push_str("?immutable=1&mode=ro");
    CString::new(uri).ok()
}

// Use the OS SQLite library. No bundled database engine or mutable catalog API.
#[link(name = "winsqlite3")]
unsafe extern "C" {
    fn sqlite3_open_v2(
        name: *const c_char,
        db: *mut *mut c_void,
        flags: i32,
        vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_db_readonly(db: *mut c_void, name: *const c_char) -> c_int;
    fn sqlite3_progress_handler(
        db: *mut c_void,
        n: c_int,
        callback: unsafe extern "C" fn(*mut c_void) -> c_int,
        user: *mut c_void,
    );
    fn sqlite3_prepare_v2(
        db: *mut c_void,
        sql: *const c_char,
        n: c_int,
        stmt: *mut *mut c_void,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_bind_text(
        stmt: *mut c_void,
        col: c_int,
        data: *const c_char,
        n: c_int,
        release: Option<unsafe extern "C" fn(*mut c_void)>,
    ) -> c_int;
    fn sqlite3_step(stmt: *mut c_void) -> c_int;
    fn sqlite3_column_text(stmt: *mut c_void, col: c_int) -> *const u8;
    fn sqlite3_column_bytes(stmt: *mut c_void, col: c_int) -> c_int;
    fn sqlite3_column_int(stmt: *mut c_void, col: c_int) -> c_int;
    fn sqlite3_finalize(stmt: *mut c_void) -> c_int;
    fn sqlite3_close(db: *mut c_void) -> c_int;
}

unsafe extern "C" fn progress(data: *mut c_void) -> c_int {
    // SAFETY: the owning query keeps its budget alive until this connection closes.
    let budget = unsafe { &mut *data.cast::<i32>() };
    *budget -= 1;
    i32::from(*budget <= 0)
}

#[derive(Default)]
struct Read {
    db: *mut c_void,
    stmt: *mut c_void,
}

impl Drop for Read {
    fn drop(&mut self) {
        // SAFETY: SQLite accepts null handles, including after failed open/prepare.
        unsafe {
            sqlite3_finalize(self.stmt);
            sqlite3_close(self.db);
        }
    }
}

fn query(uri: &CString, folder: &str) -> Option<HashMap<String, Rating>> {
    let sql = c"SELECT f.baseName, i.rating, i.pick FROM Adobe_images i \
        JOIN AgLibraryFile f ON f.id_local=i.rootFile \
        JOIN AgLibraryFolder d ON d.id_local=f.folder \
        JOIN AgLibraryRootFolder r ON r.id_local=d.rootFolder \
        WHERE i.masterImage IS NULL AND f.extension='ARW' COLLATE NOCASE \
        AND rtrim(replace(r.absolutePath||coalesce(d.pathFromRoot,''),'\\','/'),'/')=? COLLATE NOCASE";
    let mut budget = 10_000i32;
    let mut read = Read::default();
    let mut marks = HashMap::new();
    const READONLY_URI: i32 = 0x01 | 0x40;
    // SAFETY: SQL and URI are NUL-terminated. Bound bytes, callback context and statement
    // outlive every step. Borrowed column text is copied before advancing the cursor.
    unsafe {
        if sqlite3_open_v2(uri.as_ptr(), &mut read.db, READONLY_URI, std::ptr::null()) != 0
            || sqlite3_db_readonly(read.db, c"main".as_ptr()) != 1
        {
            return None;
        }
        sqlite3_progress_handler(read.db, 1000, progress, (&raw mut budget).cast());
        if sqlite3_prepare_v2(
            read.db,
            sql.as_ptr(),
            -1,
            &mut read.stmt,
            std::ptr::null_mut(),
        ) != 0
            || sqlite3_bind_text(
                read.stmt,
                1,
                folder.as_ptr().cast(),
                folder.len().try_into().ok()?,
                None,
            ) != 0
        {
            return None;
        }
        loop {
            match sqlite3_step(read.stmt) {
                100 => {
                    let ptr = sqlite3_column_text(read.stmt, 0);
                    let n = sqlite3_column_bytes(read.stmt, 0);
                    if ptr.is_null() || !(1..=1024).contains(&n) {
                        return None;
                    }
                    let name =
                        std::str::from_utf8(std::slice::from_raw_parts(ptr, n as usize)).ok()?;
                    let stars = sqlite3_column_int(read.stmt, 1);
                    let pick = sqlite3_column_int(read.stmt, 2);
                    if (0..=5).contains(&stars) && (-1..=1).contains(&pick) {
                        marks.insert(
                            key(name),
                            Rating {
                                stars: stars as i8,
                                pick: pick as i8,
                            },
                        );
                    }
                }
                101 => return Some(marks),
                _ => return None,
            }
        }
    }
}
