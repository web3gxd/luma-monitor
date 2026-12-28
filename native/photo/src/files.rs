//! Windows file identities survive a rename, but not a drive letter being reused.
use super::invalid;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::mem::{offset_of, size_of};
use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::{
    Foundation::{
        CloseHandle, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES,
        ERROR_NOT_SUPPORTED, FILETIME, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0,
    },
    Storage::FileSystem::*,
    System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
};

pub fn handle(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

fn info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut data = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file is live, Windows writes exactly one BY_HANDLE_FILE_INFORMATION.
    unsafe { GetFileInformationByHandle(handle(file), &mut data)? };
    if data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(invalid("Ссылка вместо файла или папки"));
    }
    Ok(data)
}

fn pair(hi: u32, lo: u32) -> u64 {
    u64::from(hi) << 32 | u64::from(lo)
}

fn ticks(time: FILETIME) -> u64 {
    pair(time.dwHighDateTime, time.dwLowDateTime)
}

pub fn absent(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Root {
    pub path: PathBuf,
    id: (u32, u64, u64),
}

fn root_id(file: &File) -> io::Result<(u32, u64, u64)> {
    let data = info(file)?;
    if data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
        return Err(invalid("Выбери папку съёмки"));
    }
    Ok((
        data.dwVolumeSerialNumber,
        pair(data.nFileIndexHigh, data.nFileIndexLow),
        ticks(data.ftCreationTime),
    ))
}

fn open_dir(path: &Path, access: u32, flags: u32, locked: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    if locked {
        options.share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0);
    }
    options
        .access_mode(access)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0 | flags)
        .open(path)
}

pub struct Writer(HANDLE);

impl Drop for Writer {
    fn drop(&mut self) {
        // SAFETY: exactly one wait acquired the mutex on this thread.
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

impl Root {
    pub fn new(path: &Path) -> io::Result<Self> {
        let path = path.canonicalize()?;
        let file = open_dir(&path, FILE_READ_ATTRIBUTES.0, 0, false)?;
        Ok(Self {
            path,
            id: root_id(&file)?,
        })
    }

    pub fn display(&self) -> PathBuf {
        let path = self.path.to_string_lossy();
        if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
            PathBuf::from(format!(r"\\{unc}"))
        } else {
            PathBuf::from(path.strip_prefix(r"\\?\").unwrap_or(&path))
        }
    }

    fn opened(&self, access: u32, flags: u32, lock: bool) -> io::Result<File> {
        let file = open_dir(&self.path, access, flags, lock)
            .map_err(|_| invalid("Нет доступа к папке съёмки. Проверь диск"))?;
        if root_id(&file)? != self.id {
            return Err(invalid("Папка съёмки сменилась. Подключи исходный диск"));
        }
        Ok(file)
    }

    pub fn check(&self) -> io::Result<()> {
        self.opened(FILE_READ_ATTRIBUTES.0, 0, false).map(drop)
    }

    pub fn lock(&self) -> io::Result<File> {
        self.opened(FILE_READ_ATTRIBUTES.0, 0, true)
    }

    // Cover the check-and-publish sequence across LUMA windows in this Windows
    // session. The identity survives path aliases. No lock file or stale PID.
    pub fn writer(&self) -> io::Result<Writer> {
        let (volume, id, created) = self.id;
        let name =
            windows_core::HSTRING::from(format!(r"Local\LUMA.Photo.{volume}.{id}.{created}"));
        // SAFETY: the name remains live until creation returns. On abandonment
        // the next owner repeats all disk checks, without sharing process state.
        unsafe {
            let handle = CreateMutexW(None, false, &name)?;
            match WaitForSingleObject(handle, 150) {
                WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Writer(handle)),
                _ => {
                    let _ = CloseHandle(handle);
                    Err(invalid("Папка занята другим окном. Повтори сохранение"))
                }
            }
        }
    }

    pub fn watch_file(&self) -> io::Result<File> {
        self.opened(
            (FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY).0,
            FILE_FLAG_OVERLAPPED.0,
            false,
        )
    }

    // One directory read supplies sizes, file IDs and timestamps for many assets, including RAWs.
    pub fn entries(&self, include: impl Fn(&str) -> bool) -> io::Result<Vec<Asset>> {
        let dir = self.opened((FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY).0, 0, false)?;
        let mut buf = vec![0u64; 8192];
        let mut result = Vec::new();
        loop {
            let bytes = size_of_val(buf.as_slice());
            // SAFETY: 64 KiB aligned output, FILE_ID_BOTH_DIR_INFO records are checked below.
            let read = unsafe {
                GetFileInformationByHandleEx(
                    handle(&dir),
                    FileIdBothDirectoryInfo,
                    buf.as_mut_ptr().cast(),
                    bytes as u32,
                )
            };
            if let Err(e) = read {
                if e.code() == ERROR_NO_MORE_FILES.to_hresult() {
                    return Ok(result);
                }
                // Filesystems without file IDs in directory enumeration still support handle queries.
                result.clear();
                for entry in fs::read_dir(&self.path)? {
                    let entry = entry?;
                    if let Some(name) = entry.file_name().to_str().filter(|s| include(s))
                        && let Ok(Some(asset)) = Asset::read(&self.path.join(name))
                    {
                        result.push(asset);
                    }
                }
                return Ok(result);
            }
            let mut at = 0;
            loop {
                if at + size_of::<FILE_ID_BOTH_DIR_INFO>() > bytes {
                    return Err(invalid("Ошибка индекса папки"));
                }
                // SAFETY: full fixed header is inside initialized storage. All fields are integers.
                let data = unsafe {
                    std::ptr::read_unaligned(
                        buf.as_ptr().byte_add(at).cast::<FILE_ID_BOTH_DIR_INFO>(),
                    )
                };
                let start = at + offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
                let len = data.FileNameLength as usize;
                if !at.is_multiple_of(2) || !len.is_multiple_of(2) || start + len > bytes {
                    return Err(invalid("Ошибка имени файла"));
                }
                let skip = (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT).0;
                if data.FileAttributes & skip == 0 && data.EndOfFile >= 0 {
                    // SAFETY: even start offset and a validated UTF-16 byte length.
                    let name = unsafe {
                        std::slice::from_raw_parts(
                            buf.as_ptr().byte_add(start).cast::<u16>(),
                            len / 2,
                        )
                    };
                    if let Ok(name) = String::from_utf16(name)
                        && include(&name)
                    {
                        result.push(Asset {
                            path: self.path.join(name),
                            volume: self.id.0,
                            id: data.FileId as u64,
                            size: data.EndOfFile as u64,
                            modified: data.LastWriteTime as u64,
                            created: data.CreationTime as u64,
                        });
                    }
                }
                if data.NextEntryOffset == 0 {
                    break;
                }
                at += data.NextEntryOffset as usize;
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Asset {
    pub path: PathBuf,
    volume: u32,
    id: u64,
    pub size: u64,
    pub modified: u64,
    created: u64,
}

impl Asset {
    pub fn from(file: &File, path: &Path) -> io::Result<Self> {
        let data = info(file)?;
        if data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
            return Err(invalid("Выбрана папка вместо файла"));
        }
        Ok(Self {
            path: path.to_owned(),
            volume: data.dwVolumeSerialNumber,
            id: pair(data.nFileIndexHigh, data.nFileIndexLow),
            size: pair(data.nFileSizeHigh, data.nFileSizeLow),
            modified: ticks(data.ftLastWriteTime),
            created: ticks(data.ftCreationTime),
        })
    }

    pub fn read(path: &Path) -> io::Result<Option<Self>> {
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path);
        match file {
            Ok(f) => Self::from(&f, path).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn name(&self) -> &str {
        self.path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
    }

    // Our grouping key is only a hint. For spelling differences, ask the
    // filesystem whether the expected name really resolves to this file.
    pub fn matches_path(&self, path: PathBuf) -> io::Result<bool> {
        if self.path == path {
            return Ok(true);
        }
        let mut expected = self.clone();
        expected.path = path;
        Ok(Self::read(&expected.path)?.as_ref() == Some(&expected))
    }

    pub fn open(&self) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(&self.path)?;
        if Self::from(&file, &self.path)? != *self {
            return Err(invalid("Снимок изменился. Обнови папку"));
        }
        Ok(file)
    }
}

// Replacing a sidecar by rename would sever hard links, discard named NTFS
// streams or remove protection and visibility attributes.
fn check_replaceable(file: &File) -> io::Result<()> {
    let data = info(file)?;
    let protected = FILE_ATTRIBUTE_READONLY
        | FILE_ATTRIBUTE_HIDDEN
        | FILE_ATTRIBUTE_SYSTEM
        | FILE_ATTRIBUTE_ENCRYPTED;
    if data.nNumberOfLinks != 1 || data.dwFileAttributes & protected.0 != 0 {
        return Err(invalid("XMP со ссылками или особыми атрибутами защищён"));
    }
    let mut buffer = [0u64; 64];
    // SAFETY: aligned, initialized storage is larger than one FILE_STREAM_INFO.
    let streams = unsafe {
        GetFileInformationByHandleEx(
            handle(file),
            FileStreamInfo,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
        )
    };
    match streams {
        // FAT volumes do not implement named streams.
        Err(e)
            if [
                ERROR_INVALID_FUNCTION,
                ERROR_NOT_SUPPORTED,
                ERROR_INVALID_PARAMETER,
            ]
            .iter()
            .any(|code| e.code() == code.to_hresult()) =>
        {
            Ok(())
        }
        Err(e) => Err(e.into()),
        // SAFETY: a successful query on a nonempty sidecar returns the default stream.
        Ok(()) if unsafe { (*buffer.as_ptr().cast::<FILE_STREAM_INFO>()).NextEntryOffset } == 0 => {
            Ok(())
        }
        Ok(()) => Err(invalid("Дополнительные данные XMP защищены")),
    }
}

/// A temporary file held exclusively by handle from creation to publish or cancellation.
pub struct Staged(Option<File>);

impl Staged {
    pub fn write(root: &Root, bytes: &[u8]) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..64 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!(".luma-{}-{id}.part", std::process::id());
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .access_mode((FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | DELETE).0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
                .open(root.path.join(name));
            match file {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                result => {
                    let mut staged = Self(Some(result?));
                    let output = staged.0.as_mut().unwrap();
                    for chunk in bytes.chunks(1024 * 1024) {
                        output.write_all(chunk)?;
                    }
                    output.sync_all()?;
                    return Ok(staged);
                }
            }
        }
        Err(invalid("Не удалось создать временный файл"))
    }

    // Capture the new identity through the exclusive handle. Reopening the
    // destination by name could pick up an unrelated replacement.
    pub fn publish(mut self, dest: &Path, previous: Option<File>) -> io::Result<File> {
        if let Some(file) = &previous {
            check_replaceable(file)?;
        }
        let name: Vec<_> = dest.as_os_str().encode_wide().collect();
        let size = size_of::<FILE_RENAME_INFO>() + name.len() * 2;
        let mut bytes = vec![0u64; size.div_ceil(8)];
        let ptr = bytes.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        // SAFETY: aligned, zeroed variable-sized structure with room for all UTF-16 units.
        // Rename the open file by its handle, never by reopening the temporary path.
        unsafe {
            (*ptr).Anonymous.ReplaceIfExists = previous.is_some();
            (*ptr).FileNameLength = (name.len() * 2) as u32;
            std::ptr::copy_nonoverlapping(
                name.as_ptr(),
                (&raw mut (*ptr).FileName).cast(),
                name.len(),
            );
            // A read handle denies replacement on Windows. The separate
            // directory writer lock covers LUMA publishers through the swap.
            drop(previous);
            SetFileInformationByHandle(
                handle(self.0.as_ref().unwrap()),
                FileRenameInfo,
                ptr.cast(),
                size as u32,
            )?;
        }
        Ok(self.0.take().unwrap())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if let Some(file) = &self.0 {
            let delete = FILE_DISPOSITION_INFO { DeleteFile: true };
            // SAFETY: discard only our own, still-exclusive staging handle, even if its parent moved.
            let _ = unsafe {
                SetFileInformationByHandle(
                    handle(file),
                    FileDispositionInfo,
                    (&raw const delete).cast(),
                    size_of_val(&delete) as u32,
                )
            };
        }
    }
}
