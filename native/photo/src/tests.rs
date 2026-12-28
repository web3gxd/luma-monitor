use super::files::{Asset, Root, Staged, absent};
use super::*;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "navigation_benchmark.rs"]
mod navigation;

struct TestDir(PathBuf);
impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let safe = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/fixtures");
        fs::create_dir_all(&safe).unwrap();
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = safe
            .canonicalize()
            .unwrap()
            .join(format!("photo-native-{}-{id}-тест", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn identity_and_atomic_publish_without_overwrite() {
    let temp = TestDir::new();
    let root = Root::new(&temp.0).unwrap();
    let path = temp.join("Кадр.JPG");
    let _locked = root.lock().unwrap();
    Staged::write(&root, b"one")
        .unwrap()
        .publish(&path, None)
        .unwrap();
    let first = Asset::read(&path).unwrap().unwrap();
    first.open().unwrap();
    assert!(
        Staged::write(&root, b"two")
            .unwrap()
            .publish(&path, None)
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), b"one");
    assert_eq!(root.entries(|_| true).unwrap(), vec![first.clone()]);
    Staged::write(&root, b"two")
        .unwrap()
        .publish(&path, Some(first.open().unwrap()))
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"two");
    assert!(first.open().is_err());
    assert!(!absent(&path).unwrap());
    assert_eq!(root.entries(|_| true).unwrap().len(), 1);
}

#[test]
fn guarded_published_identity_is_the_original_handle_even_if_the_path_is_replaced() {
    let dir = TestDir::new();
    let root = Root::new(&dir.0).unwrap();
    let path = dir.join("Published.xmp");
    for pass in 0..4 {
        let prior = Asset::read(&path).unwrap().map(|a| a.open().unwrap());
        let file = Staged::write(&root, &[pass; 8192])
            .unwrap()
            .publish(&path, prior)
            .unwrap();
        let saved = Asset::from(&file, &path).unwrap();
        assert!(fs::rename(&path, dir.join("busy.xmp")).is_err());
        drop(file);
        assert_eq!(Asset::read(&path).unwrap().as_ref(), Some(&saved));
        fs::rename(&path, dir.join(&format!("moved{pass}.xmp"))).unwrap();
        fs::write(&path, [pass; 8192]).unwrap();
        assert!(saved.open().is_err());
    }
}
const ADOBE: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
<rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/"
  xmlns:xmpDM="http://ns.adobe.com/xmp/1.0/DynamicMedia/"
  xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
  crs:Exposure2012="+0.55" crs:WhiteBalance="As Shot" xmp:Rating="4" xmpDM:pick="1" xmpDM:good="True">
  <crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 0</rdf:li><rdf:li>255, 255</rdf:li></rdf:Seq></crs:ToneCurvePV2012>
</rdf:Description></rdf:RDF></x:xmpmeta>
"#;
const CLEAR: Rating = Rating { stars: 0, pick: 0 };
#[test]
fn watch_reports_external_file_changes() {
    let temp = TestDir::new();
    let root = Root::new(&temp.0).unwrap();
    let mut watch = watch::Watch::new(&root).unwrap();
    assert!(matches!(watch.changes().unwrap(), watch::Changes::Idle));
    for name in ["Кадр.JPG", "Кадр.xmp"] {
        fs::write(temp.join(name), b"external").unwrap();
        let start = std::time::Instant::now();
        loop {
            if let watch::Changes::Names(names) = watch.changes().unwrap()
                && names.iter().any(|s| s == name)
            {
                break;
            }
            assert!(start.elapsed().as_secs() < 2);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
const PICK: Rating = Rating { stars: 4, pick: 1 };

#[test]
fn guarded_sidecar_does_not_follow_foreign_unicode_stems() {
    // Rust uppercases supplementary letters, while NTFS can compare individual
    // UTF-16 code units. Distinct filenames must never borrow a neighbour's XMP.
    for (name, foreign) in [("𐐨", "𐐀"), ("ı", "I"), ("ſ", "S")] {
        let dir = TestDir::new();
        write_pair(&dir, name);
        let side = dir.join(&format!("{foreign}.xmp"));
        let target = dir.join(&format!("{name}.xmp"));
        fs::write(&side, ADOBE).unwrap();
        if target.exists() {
            continue;
        }
        let mut s = selected(&dir);
        let item = s.snapshot().items[0].clone();
        let result = s.rate(item.id, item.rating, Rating { stars: 3, pick: -1 });
        assert!(
            fs::read_to_string(&side).unwrap() == ADOBE,
            "{name} {foreign} {result:?}"
        );
        assert_ne!(item.rating, PICK, "foreign mark for {name}");
    }
}

#[test]
fn guarded_sidecar_preserves_extra_ntfs_streams_and_links() {
    let dir = TestDir::new();
    write_pair(&dir, "Packet");
    let side = dir.join("Packet.xmp");
    let stream = dir.join("Packet.xmp:notes");
    let alias = dir.join("Shared.xmp");
    fs::write(&side, ADOBE).unwrap();
    if fs::write(&stream, b"private notes").is_ok() {
        let mut s = selected(&dir);
        let result = s.rate(1, PICK, CLEAR);
        assert_eq!(
            fs::read(&stream).ok().as_deref(),
            Some(&b"private notes"[..]),
            "{result:?}"
        );
        assert_eq!(fs::read_to_string(&side).unwrap(), ADOBE);
        fs::remove_file(&stream).unwrap();
    }
    if fs::hard_link(&side, &alias).is_ok() {
        let mut s = selected(&dir);
        assert!(s.rate(1, PICK, CLEAR).is_err());
        assert_eq!(fs::read_to_string(&alias).unwrap(), ADOBE);
        assert_eq!(fs::read_to_string(&side).unwrap(), ADOBE);
    }
}

#[test]
fn guarded_directory_publication_can_be_exclusive_without_locking_readers() {
    let dir = TestDir::new();
    let root = Root::new(&dir.0).unwrap();
    let _reader = root.lock().unwrap();
    let _watcher = watch::Watch::new(&root).unwrap();
    let writer = root.writer().unwrap();
    let another = root.clone();
    assert!(
        std::thread::spawn(move || another.writer().is_err())
            .join()
            .unwrap()
    );
    fs::write(dir.join("elsewhere.JPG"), JPEG).unwrap();
    Staged::write(&root, JPEG)
        .unwrap()
        .publish(&dir.join("mine.JPG"), None)
        .unwrap();
    assert_eq!(root.entries(|_| true).unwrap().len(), 2);
    drop(writer);
    root.writer().unwrap();
}

#[test]
fn guarded_two_windows_cannot_overwrite_the_same_selection() {
    let dir = TestDir::new();
    write_pair(&dir, "DSC01");
    let side = dir.join("DSC01.xmp");
    fs::write(&side, ADOBE).unwrap();
    let barrier = std::sync::Barrier::new(2);
    let edit = |mark| {
        let mut session = selected(&dir);
        barrier.wait();
        session.rate(1, PICK, mark).is_ok().then_some(mark)
    };
    let result = std::thread::scope(|scope| {
        let left = scope.spawn(|| edit(CLEAR));
        let right = scope.spawn(|| edit(Rating { stars: 2, pick: -1 }));
        [left.join().unwrap(), right.join().unwrap()]
    });
    let winners: Vec<_> = result.into_iter().flatten().collect();
    assert_eq!(winners.len(), 1);
    assert_eq!(selected(&dir).snapshot().items[0].rating, winners[0]);
    assert!(
        fs::read_to_string(side)
            .unwrap()
            .contains("crs:ToneCurvePV2012")
    );
    assert_eq!(fs::read(dir.join("DSC01.JPG")).unwrap(), JPEG);
    assert_eq!(fs::read(dir.join("DSC01.ARW")).unwrap(), RAW);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 3);
}

#[test]
fn guarded_two_windows_never_mix_opposite_halves_of_different_shots() {
    let dir = TestDir::new();
    let barrier = std::sync::Barrier::new(2);
    let save_pair = |reversed: bool| {
        let mut session = selected(&dir);
        let jpg = jpeg(if reversed { 80 } else { 120 }, 64, false);
        let arw = raw(&jpg, 1);
        let mut files = [("N.ARW", arw.clone()), ("N.JPG", jpg.clone())];
        if reversed {
            files.reverse();
        }
        barrier.wait();
        let mut saved = Vec::new();
        for (name, data) in files {
            let result = session.receive(1, name, data).or_else(|e| {
                if session.has_pending_write() {
                    session.retry()
                } else {
                    Err(e)
                }
            });
            saved.push(result.unwrap().unwrap());
        }
        assert_eq!(saved[0].file_stem(), saved[1].file_stem());
        assert_eq!(fs::read(saved[0].with_extension("JPG")).unwrap(), jpg);
        assert_eq!(fs::read(saved[0].with_extension("ARW")).unwrap(), arw);
        saved.remove(0).with_extension("ARW")
    };
    std::thread::scope(|scope| {
        let a = scope.spawn(|| save_pair(false));
        let b = scope.spawn(|| save_pair(true));
        assert_ne!(a.join().unwrap(), b.join().unwrap());
    });
    assert_eq!(selected(&dir).snapshot().items.len(), 2);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 4);
}

#[test]
fn guarded_long_unicode_paths_keep_exact_names_and_ignore_foreign_part_files() {
    let dir = TestDir::new();
    let component = "Съёмка 🎞️ 名古屋-".repeat(9);
    let album = dir.0.join(&component).join(&component);
    fs::create_dir_all(&album).unwrap();
    let name = format!("{}я", "🦉".repeat(125));
    let raw_path = album.join(format!("{name}.arw"));
    let photo = album.join(format!("{name}.JpG"));
    let side = album.join(format!("{name}.XMP"));
    let untouched = album.join(".luma-77-154.part");
    let jpeg = jpeg(360, 240, true);
    let raw = raw(&jpeg, 1);
    fs::write(&raw_path, &raw).unwrap();
    fs::write(&photo, &jpeg).unwrap();
    fs::write(&side, ADOBE).unwrap();
    fs::write(&untouched, "unfinished").unwrap();
    let mut session = Session::default();
    session.select(&[raw_path.clone(), photo.clone()]).unwrap();
    let item = session.snapshot().items[0].clone();
    assert_eq!(item.name, format!("{name}.JpG"));
    assert_eq!(item.rating, PICK);
    assert_eq!(session.frame(item.id, false).unwrap().original, [360, 240]);
    session.rate(item.id, PICK, CLEAR).unwrap();
    session.select(std::slice::from_ref(&album)).unwrap();
    assert_eq!(session.snapshot().items[0].rating, CLEAR);
    let names = fs::read_dir(&album)
        .unwrap()
        .map(|f| f.unwrap().file_name())
        .collect::<Vec<_>>();
    assert!(names.iter().any(|name| name == side.file_name().unwrap()));
    assert_eq!(names.len(), 4);
    assert_eq!(fs::read(raw_path).unwrap(), raw);
    assert_eq!(fs::read(photo).unwrap(), jpeg);
    assert_eq!(fs::read_to_string(untouched).unwrap(), "unfinished");
}

#[test]
fn guarded_readonly_hidden_and_system_xmp_are_not_replaced() {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
        FILE_ATTRIBUTE_SYSTEM, SetFileAttributesW,
    };
    let dir = TestDir::new();
    write_pair(&dir, "Locked");
    let side = dir.join("Locked.xmp");
    let path = windows_core::HSTRING::from(side.as_os_str());
    for attribute in [
        FILE_ATTRIBUTE_READONLY,
        FILE_ATTRIBUTE_HIDDEN,
        FILE_ATTRIBUTE_SYSTEM,
    ] {
        fs::write(&side, ADOBE).unwrap();
        let mut session = selected(&dir);
        // SAFETY: path refers to the same synthetic packet throughout this iteration.
        unsafe { SetFileAttributesW(&path, attribute) }.unwrap();
        let result = session.rate(1, PICK, CLEAR);
        // SAFETY: restore ordinary permissions before testing or dropping the fixture.
        unsafe { SetFileAttributesW(&path, FILE_ATTRIBUTE_NORMAL) }.unwrap();
        assert!(result.is_err(), "attribute {attribute:?}");
        assert_eq!(fs::read_to_string(&side).unwrap(), ADOBE);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 3);
        session.rate(1, PICK, CLEAR).unwrap();
        assert_eq!(selected(&dir).snapshot().items[0].rating, CLEAR);
    }
}

#[test]
fn guarded_temporary_xmp_sharing_violation_recovers_without_changing_the_packet() {
    let dir = TestDir::new();
    write_pair(&dir, "Active");
    let side = dir.join("Active.xmp");
    fs::write(&side, ADOBE).unwrap();
    let editor = fs::OpenOptions::new().write(true).open(&side).unwrap();
    let mut session = selected(&dir);
    assert_eq!(session.snapshot().items[0].rating, Rating::PROTECTED);
    drop(editor);
    wait_for(&mut session, |s| s.items[0].rating == PICK);
    assert_eq!(fs::read_to_string(&side).unwrap(), ADOBE);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 3);
}

#[test]
fn guarded_timed_out_capture_retries_after_staging_without_deleting_old_parts() {
    let dir = TestDir::new();
    let part = dir.join(".luma-123-45.part");
    fs::write(&part, b"before").unwrap();
    let mut session = selected(&dir);
    let root = Root::new(&dir.0).unwrap();
    let (ready, wait) = std::sync::mpsc::channel();
    let (unlock, hold) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        let _lock = root.writer().unwrap();
        ready.send(()).unwrap();
        hold.recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
    });
    wait.recv().unwrap();
    let result = session.receive(8, "Q.JPG", JPEG);
    unlock.send(()).unwrap();
    writer.join().unwrap();
    assert!(result.is_err() && session.has_pending_write());
    assert!(!session.last_capture_starts_shot());
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    assert_eq!(fs::read(&part).unwrap(), b"before");
    fs::write(dir.join("Q.ARW"), b"foreign").unwrap();
    assert!(session.retry().unwrap().is_some());
    assert!(!session.has_pending_write() && session.last_capture_starts_shot());
    assert_eq!(fs::read(dir.join("Q_1.JPG")).unwrap(), JPEG);
    assert_eq!(fs::read(dir.join("Q.ARW")).unwrap(), b"foreign");
    assert_eq!(fs::read(&part).unwrap(), b"before");
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 3);
}

fn marks() -> impl Iterator<Item = Rating> {
    (0..=5).flat_map(|stars| (-1..=1).map(move |pick| Rating { stars, pick }))
}

#[test]
fn roundtrip_marks_keep_other_fields_and_one_packet() {
    for mut text in [
        ADOBE.to_owned(),
        ADOBE
            .replace("rdf:", "R:")
            .replace("xmlns:rdf=", "xmlns:R=")
            .replace("xmp:", "s:")
            .replace("xmlns:xmp=", "xmlns:s="),
        ADOBE
            .replace("xmp:Rating=\"4\"", "")
            .replace("<crs:Tone", "<xmp:Rating>4</xmp:Rating><crs:Tone"),
        format!("\u{feff}<?xml version=\"1.0\"?>{ADOBE}<?xpacket end=\"w\"?>"),
    ] {
        let mut previous = PICK;
        assert_eq!(metadata::rating(&text, || Ok(CLEAR)).unwrap(), previous);
        for mark in marks() {
            let new = metadata::update(Some(&text), || Ok(CLEAR), previous, mark).unwrap();
            assert_eq!(
                metadata::rating(&new, || Err(invalid("unexpected fallback"))).unwrap(),
                mark
            );
            assert!(new.contains("crs:Exposure2012=\"+0.55\" crs:WhiteBalance=\"As Shot\""));
            assert!(
                new.contains("<rdf:li>255, 255</rdf:li>") || new.contains("<R:li>255, 255</R:li>")
            );
            assert!(new.contains(&format!("xmp:Rating=\"{}\"", mark.stars)));
            assert_eq!(new.matches("<?luma-selection").count(), 1);
            assert_eq!(new.matches("<?luma-sha256").count(), 1);
            assert!(new.len() < ADOBE.len() + 230);
            assert!(metadata::rating(&new.replace("0.55", "0.66"), || Ok(CLEAR)).is_err());
            text = new;
            previous = mark;
        }
    }
}

#[test]
fn handoff_and_preview7_legacy() {
    for mark in marks() {
        let text = metadata::update(None, || Ok(CLEAR), CLEAR, mark).unwrap();
        let mut lines = text.splitn(3, '\n');
        let header = lines.next().unwrap();
        let digest = lines.next().unwrap();
        let body = lines.next().unwrap();
        assert_eq!(
            header,
            format!("<?luma-selection {} {}?>", mark.stars, mark.pick)
        );
        assert_eq!(digest.len(), "<?luma-sha256 ?>".len() + 64);
        assert!(body.contains("xmp:CreatorTool=\"LUMA Monitor\""));
        for valid in [&text, &body.to_owned(), &format!("{header}\n{body}")] {
            assert_eq!(metadata::rating(valid, || Ok(CLEAR)).unwrap(), mark);
        }
        assert!(metadata::rating(&format!("{text}\n"), || Ok(CLEAR)).is_err());
    }
}

#[test]
fn protected_xmp_and_adobe_reject() {
    let empty = ADOBE.replace("xmp:Rating=\"4\" xmpDM:pick=\"1\" xmpDM:good=\"True\"", "");
    let content = |x: &str| empty.replace("<crs:Tone", &format!("{x}<crs:Tone"));
    let rejected = content("<xmp:Rating>-1</xmp:Rating>");
    assert_eq!(
        metadata::rating(&rejected, || Ok(PICK)).unwrap(),
        Rating { stars: 0, pick: -1 }
    );
    assert_eq!(
        metadata::rating(&content("<xmpDM:pick>0</xmpDM:pick>"), || Ok(PICK)).unwrap(),
        Rating { stars: 4, pick: 0 }
    );
    for xml in [
        content("<xmp:Rating><rdf:li>3</rdf:li></xmp:Rating>"),
        content("<xmpDM:good><rdf:li>True</rdf:li></xmpDM:good>"),
        content("<xmpDM:good>unsure</xmpDM:good>"),
        ADOBE.replace("<crs:Tone", "<xmp:Rating>3</xmp:Rating><crs:Tone"),
        ADOBE.replace("\"True\"", "\"False\""),
        ADOBE.replace("pick=\"1\"", "pick=\"8\""),
        ADOBE.replace("http://ns.adobe.com/xap/1.0/", "urn:studio"),
        ADOBE.replace("http://ns.adobe.com/xmp/1.0/DynamicMedia/", "urn:studio"),
        format!("<!DOCTYPE x [<!ENTITY x '5'>]>{ADOBE}"),
        format!("{ADOBE}<?xpacket end = 'r'?>"),
        format!("<wrap>{ADOBE}{ADOBE}</wrap>"),
        ADOBE.replace("</rdf:RDF>", "<rdf:Description/></rdf:RDF>"),
        format!("<?luma-selection 4 1?>\n{ADOBE}"),
        format!("<?luma-sha256 abc?>\n{ADOBE}"),
    ] {
        assert!(metadata::rating(&xml, || Ok(CLEAR)).is_err(), "{xml}");
    }
}

fn mock_catalog(folder: &Root, nested: bool) -> PathBuf {
    // Only the synthetic fixture links SQLite's creation helpers.
    #[link(name = "winsqlite3")]
    unsafe extern "C" {
        fn sqlite3_open(name: *const i8, db: *mut *mut std::ffi::c_void) -> i32;
        fn sqlite3_exec(
            db: *mut std::ffi::c_void,
            sql: *const i8,
            cb: *const (),
            arg: *mut (),
            err: *mut *mut i8,
        ) -> i32;
        fn sqlite3_close(db: *mut std::ffi::c_void) -> i32;
    }
    let dir = folder.display();
    let name = dir.file_name().unwrap().to_str().unwrap();
    let sub = if nested { dir.join(name) } else { dir.clone() };
    if nested {
        fs::create_dir(&sub).unwrap();
    }
    let file = sub.join(format!("{name}.lrcat"));
    let sql = std::ffi::CString::new(format!(
        r"
        CREATE TABLE Adobe_images(rootFile INT, masterImage INT, rating REAL, pick INT);
        CREATE TABLE AgLibraryFile(id_local INT, folder INT, baseName TEXT, extension TEXT);
        CREATE TABLE AgLibraryFolder(id_local INT, rootFolder INT, pathFromRoot TEXT);
        CREATE TABLE AgLibraryRootFolder(id_local INT, absolutePath TEXT);
        INSERT INTO AgLibraryFolder VALUES (1,1,''),(2,1,'different/');
        INSERT INTO AgLibraryFile VALUES (1,1,'Own','ARW'), (2,1,'External','arw'),
            (3,1,'Cleared','ARW'), (4,2,'Own','ARW'), (5,1,'Own','JPG');
        INSERT INTO Adobe_images VALUES (1,NULL,5,1),(2,NULL,2,-1),(3,NULL,NULL,0),
            (1,42,1,-1),(4,NULL,4,-1),(5,NULL,3,1);
        INSERT INTO AgLibraryRootFolder VALUES (1,'{}\');
    ",
        dir.display().to_string().replace('\'', "''")
    ))
    .unwrap();
    let mut db = std::ptr::null_mut();
    let uri = std::ffi::CString::new(file.to_str().unwrap()).unwrap();
    // SAFETY: this test creates a brand-new database under its own disposable directory.
    unsafe {
        assert_eq!(sqlite3_open(uri.as_ptr(), &mut db), 0);
        let rc = sqlite3_exec(
            db,
            sql.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(sqlite3_close(db), 0);
        assert_eq!(rc, 0);
    }
    file
}

#[test]
fn catalog_is_read_only_scoped_and_skips_active_databases() {
    for nested in [true, false] {
        let temp = TestDir::new();
        let root = Root::new(&temp.0).unwrap();
        let file = mock_catalog(&root, nested);
        let original = fs::read(&file).unwrap();
        let loaded = catalog::Catalog::load(&root);
        assert!(loaded.warning.is_empty());
        assert_eq!(loaded.marks.len(), 3);
        assert_eq!(loaded.marks["OWN"], Rating { stars: 5, pick: 1 });
        assert_eq!(loaded.marks["EXTERNAL"], Rating { stars: 2, pick: -1 });
        assert_eq!(loaded.marks["CLEARED"], CLEAR);
        for suffix in [".lock", "-wal", "-shm", "-journal"] {
            let lock = PathBuf::from(format!("{}{suffix}", file.display()));
            fs::write(&lock, b"").unwrap();
            let busy = catalog::Catalog::load(&root);
            assert!(!busy.warning.is_empty());
            assert!(busy.marks.is_empty());
            fs::remove_file(lock).unwrap();
        }
        assert_eq!(fs::read(&file).unwrap(), original);
    }
}

fn jpeg(w: u16, h: u16, checker: bool) -> Vec<u8> {
    let mut image = Vec::new();
    for y in 0..h {
        for x in 0..w {
            if checker {
                image.extend([(((x / 4 + y / 4) % 2) * 255) as u8; 3]);
            } else {
                image.extend(match (x >= w / 2, y >= h / 2) {
                    (false, false) => [255u8, 0, 0],
                    (true, false) => [0, 255, 0],
                    (false, true) => [0, 0, 255],
                    (true, true) => [255, 255, 255],
                });
            }
        }
    }
    let mut bytes = Vec::new();
    jpeg_encoder::Encoder::new(&mut bytes, 90)
        .encode(&image, w, h, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    bytes
}

fn raw(jpg: &[u8], orientation: u16) -> Vec<u8> {
    let xmp = ADOBE.replace("xmp:Rating=\"4\"", "xmp:Rating=\"3\"");
    let mut data = b"II*\0\x08\0\0\0\x04\0".to_vec();
    for (tag, kind, count, value) in [
        (0x112u16, 3u16, 1u32, u32::from(orientation)),
        (0x201, 4, 1, 62 + xmp.len() as u32),
        (0x202, 4, 1, jpg.len() as u32),
        (700, 1, xmp.len() as u32, 62),
    ] {
        data.extend(tag.to_le_bytes());
        data.extend(kind.to_le_bytes());
        data.extend(count.to_le_bytes());
        data.extend(value.to_le_bytes());
    }
    data.extend([0; 4]);
    data.extend(xmp.as_bytes());
    data.extend(jpg);
    data.extend([0; 1024]);
    data
}

fn exif(jpeg: &[u8], orientation: u16) -> Vec<u8> {
    let mut image = jpeg[..2].to_owned();
    image.extend(b"\xff\xe1\0\x22Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0");
    image.extend(orientation.to_le_bytes());
    image.extend([0; 6]);
    image.extend(&jpeg[2..]);
    image
}

fn with_thumbnail(primary: &[u8], thumb: &[u8], orientation: u16) -> Vec<u8> {
    let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    exif.extend(orientation.to_le_bytes());
    exif.extend([0, 0, 26, 0, 0, 0, 2, 0]);
    for (tag, number) in [(0x201u16, 56u32), (0x202, thumb.len() as u32)] {
        exif.extend(tag.to_le_bytes());
        exif.extend([4, 0, 1, 0, 0, 0]);
        exif.extend(number.to_le_bytes());
    }
    exif.extend([0; 4]);
    assert_eq!(exif.len(), 62);
    exif.extend(thumb);
    let mut data = b"\xff\xd8\xff\xe1".to_vec();
    data.extend(((exif.len() + 2) as u16).to_be_bytes());
    data.extend(exif);
    data.extend(&primary[2..]);
    data
}

#[test]
fn exif_thumbnail_used_only_for_matching_strip_and_oriented() {
    let temp = TestDir::new();
    let file = temp.join("Thumb.JPG");
    let primary = jpeg(360, 240, false);
    let thumb = jpeg(162, 108, false);
    fs::write(&file, with_thumbnail(&primary, &thumb, 6)).unwrap();
    let mut session = selected(&temp);
    let small = session.frame(1, true).unwrap();
    check_pixels(&small, 6, 162, 108);
    check_pixels(&session.frame(1, false).unwrap(), 6, 360, 240);
    let different = jpeg(160, 120, true);
    fs::write(&file, with_thumbnail(&primary, &different, 6)).unwrap();
    session.select(std::slice::from_ref(&file)).unwrap();
    check_pixels(&session.frame(2, true).unwrap(), 6, 180, 120);
    // A corrupt IFD1 image must not make the main image unreadable during prefetch.
    fs::write(&file, with_thumbnail(&primary, &thumb[..16], 6)).unwrap();
    session.select(std::slice::from_ref(&file)).unwrap();
    check_pixels(&session.frame_fit(3, 288).unwrap(), 6, 288, 192);
    check_pixels(&session.frame(3, true).unwrap(), 6, 180, 120);
}

fn check_pixels(frame: &Frame, orientation: u16, w: u32, h: u32) {
    let (w, h) = if orientation >= 5 { (h, w) } else { (w, h) };
    assert_eq!((frame.width, frame.height), (w, h));
    assert_eq!(
        frame.original,
        if orientation >= 5 {
            [240, 360]
        } else {
            [360, 240]
        }
    );
    assert_eq!(frame.rgba.len(), (w * h * 4) as usize);
    let order = [
        "0123", "1032", "3210", "2301", "0213", "2031", "3120", "1302",
    ][orientation as usize - 1];
    let colors = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];
    for (i, color) in order.bytes().enumerate() {
        let x = w as usize * (2 * (i % 2) + 1) / 4;
        let y = h as usize * (2 * (i / 2) + 1) / 4;
        let pos = 4 * (w as usize * y + x);
        let pixel = &frame.rgba[pos..pos + 4];
        assert_eq!(pixel[3], 255);
        for (byte, expected) in pixel[..3].iter().zip(colors[(color - b'0') as usize]) {
            assert!(
                byte.abs_diff(expected) < 12,
                "orientation {orientation} quadrant {i}: {pixel:?}"
            );
        }
    }
}

fn selected(temp: &TestDir) -> Session {
    let mut session = Session::default();
    session.select(std::slice::from_ref(&temp.0)).unwrap();
    session
}

#[test]
fn fit_reuses_oriented_pixels_for_the_strip_without_retaining_a_full_frame() {
    let temp = TestDir::new();
    let jpg = jpeg(360, 240, false);
    let tiny = jpeg(162, 108, false);
    for i in 0..32 {
        let orientation = i % 8 + 1;
        let (ext, file) = match i / 8 {
            0 => ("JPG", exif(&jpg, orientation)),
            1 => ("ARW", raw(&jpg, orientation)),
            2 => ("JPG", with_thumbnail(&jpg, &tiny, orientation)),
            _ => ("ARW", raw(&exif(&jpg, orientation), 9 - orientation)),
        };
        fs::write(temp.join(&format!("{i:02}.{ext}")), file).unwrap();
    }

    let mut session = selected(&temp);
    let mut handles = Vec::new();
    let items = session.snapshot().items;
    assert_eq!(items.len(), 32);
    for shot in items {
        let index = shot.name[..2].parse::<u16>().unwrap();
        let orientation = index % 8 + 1;
        let fit = session.frame_fit_while(shot.id, 285, || true).unwrap();
        check_pixels(&fit, orientation, 285, 190);
        let fit_handle = Arc::downgrade(&fit.rgba);
        drop(fit);
        assert!(fit_handle.upgrade().is_none());
        let mut ticks = 0;
        let thumb = session
            .frame_fit_while(shot.id, 180, || {
                ticks += 1;
                ticks <= 2 // A direct decode would require a third cancellation check.
            })
            .unwrap();
        let (w, h) = if index / 8 == 2 {
            (162, 108)
        } else {
            (180, 120)
        };
        check_pixels(&thumb, orientation, w, h);
        handles.push(Arc::downgrade(&thumb.rgba));
    }
    assert_eq!(handles.iter().filter(|h| h.strong_count() > 0).count(), 24);
    session.close().unwrap();
    assert!(handles.iter().all(|h| h.strong_count() == 0));
}

#[test]
fn cancellation_while_reducing_to_the_strip_publishes_neither_frame() {
    let temp = TestDir::new();
    fs::write(temp.join("Check.JPG"), jpeg(1440, 960, true)).unwrap();
    let mut ticks = 0;
    let fit = selected(&temp)
        .frame_fit_while(1, 960, || {
            ticks += 1;
            true
        })
        .unwrap();
    assert!(ticks > 120);
    let mut session = selected(&temp);
    let mut polls = 0;
    let aborted = session
        .frame_fit_while(1, 960, || {
            polls += 1;
            polls < ticks - 2
        })
        .unwrap_err();
    assert_eq!(aborted.kind(), io::ErrorKind::Interrupted);
    let mut polls = 0;
    let uncached = session
        .frame_fit_while(1, 180, || {
            polls += 1;
            polls <= 2
        })
        .unwrap_err();
    assert_eq!(uncached.kind(), io::ErrorKind::Interrupted);
    assert_eq!(session.frame_fit(1, 960).unwrap().rgba, fit.rgba);
    for pixel in session.frame(1, true).unwrap().rgba.as_chunks::<4>().0 {
        assert!(pixel[0].abs_diff(128) < 12, "{pixel:?}");
        assert_eq!(pixel[3], 255);
    }
}

#[test]
fn strip_area_handles_extreme_aspects_and_small_sources_without_upscaling() {
    let temp = TestDir::new();
    for (w, h, tw, th) in [
        (4096, 1, 180, 1),
        (1, 4096, 1, 180),
        (4096, 34, 180, 1),
        (37, 55, 37, 55),
    ] {
        let file = temp.join(&format!("{w}x{h}.JPG"));
        fs::write(&file, jpeg(w, h, false)).unwrap();
        let mut session = Session::default();
        session.select(&[file]).unwrap();
        let main = session.frame_fit(1, 4096).unwrap();
        let thumb = session.frame(1, true).unwrap();
        assert_eq!(thumb.original, main.original);
        assert_eq!((thumb.width, thumb.height), (tw, th));
        assert!(thumb.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    }
}

#[test]
fn exif_transforms_match_all_original_pixels_including_partial_strips() {
    let temp = TestDir::new();
    let jpg = jpeg(321, 199, false);
    for (edge, extension) in [(180, "JPG"), (273, "ARW"), (u32::MAX, "JPG")] {
        let mut reference = None;
        for orientation in 1..=8 {
            let file = temp.join(&format!("frame{edge}_{orientation}.{extension}"));
            let data = if extension == "ARW" {
                raw(&jpg, orientation)
            } else {
                exif(&jpg, orientation)
            };
            fs::write(&file, data).unwrap();
            let mut session = Session::default();
            session.select(&[file]).unwrap();
            let actual = session.frame_fit_while(1, edge, || true).unwrap();
            let source = reference.get_or_insert_with(|| actual.clone());
            let (w, h) = (source.width, source.height);
            for y in 0..h {
                for x in 0..w {
                    let (dx, dy) = match orientation {
                        1 => (x, y),
                        2 => (w - 1 - x, y),
                        3 => (w - 1 - x, h - 1 - y),
                        4 => (x, h - 1 - y),
                        5 => (y, x),
                        6 => (h - 1 - y, x),
                        7 => (h - 1 - y, w - 1 - x),
                        8 => (y, w - 1 - x),
                        _ => unreachable!(),
                    };
                    let pos = ((y * w + x) * 4) as usize;
                    let dst = ((dy * actual.width + dx) * 4) as usize;
                    assert_eq!(
                        &actual.rgba[dst..dst + 4],
                        &source.rgba[pos..pos + 4],
                        "EXIF {orientation} edge {edge} pixel ({x},{y})"
                    );
                }
            }
        }
    }
}

#[test]
fn jpeg_stream_is_locked_and_bounded_across_refills_seeks_and_short_reads() {
    use windows::Win32::{
        Foundation::{S_FALSE, S_OK, STG_E_ACCESSDENIED, STG_E_READFAULT},
        System::Com::{
            STATFLAG_NONAME, STATSTG, STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET,
        },
    };
    let temp = TestDir::new();
    let path = temp.join("Container.ARW");
    let data: Vec<_> = (0..300_000u32)
        .map(|i| (i.wrapping_mul(123_451) >> 17) as u8)
        .collect();
    fs::write(&path, &data).unwrap();
    let source = Asset::read(&path).unwrap().unwrap().open().unwrap();
    let payload = &data[37..299_951];
    let reader = stream::open(&source, &(37..299_951)).unwrap();
    let truncated = stream::open(&source, &(299_997..300_003)).unwrap();
    assert!(stream::open(&source, &(0..0)).is_err());
    drop(source);
    assert!(fs::write(&path, b"replaced").is_err());
    let mut dst = vec![0xee; payload.len() + 4];
    let mut got = 0;
    let mut position = 0;
    let mut stat = STATSTG::default();
    // SAFETY: all buffers cover the complete COM input or output length.
    unsafe {
        reader.Stat(&mut stat, STATFLAG_NONAME).unwrap();
        assert_eq!(stat.cbSize, payload.len() as u64);
        assert!(reader.Seek(-1, STREAM_SEEK_SET, None).is_err());
        assert_eq!(
            reader.Read(dst.as_mut_ptr().cast(), dst.len() as u32, Some(&mut got)),
            S_FALSE
        );
        assert_eq!(got as usize, payload.len());
        assert_eq!(&dst[..payload.len()], payload);
        assert_eq!(&dst[payload.len()..], &[0xee; 4]);
        reader.Seek(-7, STREAM_SEEK_END, None).unwrap();
        assert_eq!(
            reader.Read(dst.as_mut_ptr().cast(), 5, Some(&mut got)),
            S_OK
        );
        assert_eq!(&dst[..5], &payload[payload.len() - 7..payload.len() - 2]);
        reader
            .Seek(0, STREAM_SEEK_CUR, Some(&mut position))
            .unwrap();
        assert_eq!(position as usize, payload.len() - 2);
        reader.Seek(5, STREAM_SEEK_END, None).unwrap();
        assert_eq!(
            reader.Read(dst.as_mut_ptr().cast(), 5, Some(&mut got)),
            S_FALSE
        );
        assert_eq!(got, 0);
        reader.Seek(41, STREAM_SEEK_SET, None).unwrap();
        assert_eq!(reader.Read(dst.as_mut_ptr().cast(), 8, None), S_OK);
        assert_eq!(&dst[..8], &payload[41..49]);
        assert_eq!(
            reader.Write(dst.as_ptr().cast(), 1, None),
            STG_E_ACCESSDENIED
        );
        assert_eq!(
            truncated.Read(dst.as_mut_ptr().cast(), 8, Some(&mut got)),
            STG_E_READFAULT
        );
        assert_eq!(got, 3);
    }
    drop(reader);
    drop(truncated);
    assert_eq!(fs::read(&path).unwrap(), data);
    fs::write(path, b"unlocked").unwrap();
}

#[test]
fn windowed_decoder_matches_the_previous_full_buffer_on_baseline_and_progressive_jpeg() {
    let temp = TestDir::new();
    let decoder = decode::Decoder::new().unwrap();
    let data: Vec<_> = (0..641 * 413 * 3u32)
        .map(|n| (n.wrapping_mul(0x7812_5431).rotate_left(n % 23) >> 16) as u8)
        .collect();
    for progressive in [false, true] {
        let mut jpg = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut jpg, 92);
        encoder.set_progressive(progressive);
        encoder
            .encode(&data, 641, 413, jpeg_encoder::ColorType::Rgb)
            .unwrap();
        assert!(jpg.len() > 128 * 1024);
        for (name, bytes) in [
            ("Plain.JPG", jpg.clone()),
            ("Oriented.JPG", exif(&jpg, 6)),
            ("Container.ARW", raw(&jpg, 7)),
        ] {
            let path = temp.join(name);
            fs::write(&path, &bytes).unwrap();
            let file = Asset::read(&path).unwrap().unwrap().open().unwrap();
            let view = decode::View::find(&file, name.ends_with(".ARW"))
                .unwrap()
                .unwrap();
            for edge in [180, 347, u32::MAX] {
                let expected = decoder.reference(&file, &view, edge, &mut None).unwrap();
                let actual = decoder
                    .decode(&file, &view, edge, false, &mut Some(&mut || true))
                    .unwrap()
                    .0;
                assert_eq!(expected.original, actual.original);
                assert!(
                    expected.rgba == actual.rgba,
                    "{name} edge={edge} progressive={progressive}"
                );
            }
        }
    }
}

#[test]
fn jpeg_raw_thumbnail_fit_full_and_all_exif_orientations() {
    let temp = TestDir::new();
    let jpg = jpeg(360, 240, false);
    let mut session = Session::default();
    for orientation in 1..=8 {
        for (ext, file) in [
            ("JPG", exif(&jpg, orientation)),
            ("ARW", raw(&jpg, orientation)),
            ("ARW", raw(&exif(&jpg, orientation), 9 - orientation)),
        ] {
            let path = temp.join(&format!("test{orientation}.{ext}"));
            fs::write(&path, &file).unwrap();
            session.select(std::slice::from_ref(&path)).unwrap();
            let shot = session.snapshot().items[0].clone();
            assert_eq!(shot.embedded, ext == "ARW");
            let thumb = session.frame(shot.id, true).unwrap();
            check_pixels(&thumb, orientation, 180, 120);
            assert!(Arc::ptr_eq(
                &thumb.rgba,
                &session.frame(shot.id, true).unwrap().rgba
            ));
            check_pixels(
                &session.frame_fit(shot.id, 90).unwrap(),
                orientation,
                90,
                60,
            );
            check_pixels(
                &session.frame(shot.id, false).unwrap(),
                orientation,
                360,
                240,
            );
            let final_item = session.snapshot().items[0].clone();
            assert_eq!(final_item.rating.stars, if ext == "ARW" { 3 } else { 0 });
            assert_eq!(fs::read(&path).unwrap(), file);
            fs::remove_file(&path).unwrap();
            assert!(session.frame(shot.id, true).is_err());
        }
    }
}

#[test]
fn wic_no_aliasing_or_upscale() {
    let temp = TestDir::new();
    let jpg = jpeg(1440, 960, true);
    fs::write(temp.join("Checker.JPG"), &jpg).unwrap();
    let mut session = selected(&temp);
    let thumb = session.frame(1, true).unwrap();
    assert_eq!((thumb.width, thumb.height), (180, 120));
    for pixel in thumb.rgba.as_chunks::<4>().0 {
        assert!(pixel[0].abs_diff(128) < 12, "{pixel:?}");
    }
    let full = session.frame_fit(1, 1920).unwrap();
    assert_eq!((full.width, full.height), (1440, 960));
    assert!(session.frame_fit(1, 0).is_err());
    assert_eq!(fs::read(temp.join("Checker.JPG")).unwrap(), jpg);
}

const JPEG: &[u8] = &[255, 216, 255, 42, 255, 217];
const RAW: &[u8] = b"II*\0\x08\0\0\0\0";

fn write_pair(temp: &TestDir, stem: &str) {
    fs::write(temp.join(&format!("{stem}.JPG")), JPEG).unwrap();
    fs::write(temp.join(&format!("{stem}.ARW")), RAW).unwrap();
}

#[test]
fn tether_pairs_are_unique_across_reconnect_and_rotation() {
    let temp = TestDir::new();
    let mut s = selected(&temp);
    s.receive(1, "A.ARW", RAW).unwrap();
    assert_eq!(s.snapshot().raw_only, 1);
    s.receive(2, "A.JPG", JPEG).unwrap();
    assert!(!s.snapshot().items[0].raw);
    assert_eq!(s.snapshot().items[0].name, "A_1.JPG");
    assert!(s.rate(1, CLEAR, PICK).is_err());
    s.select(std::slice::from_ref(&temp.0)).unwrap();
    s.receive(2, "A.ARW", RAW).unwrap();
    let shot = s.snapshot().items[0].clone();
    assert_eq!(shot.id, 1);
    assert!(shot.raw);
    s.rate(shot.id, CLEAR, PICK).unwrap();
    assert_eq!(s.snapshot().raw_only, 1);
    assert_eq!(fs::read(temp.join("A.ARW")).unwrap(), RAW);
    assert_eq!(fs::read(temp.join("A_1.ARW")).unwrap(), RAW);
    assert_eq!(fs::read(temp.join("A_1.JPG")).unwrap(), JPEG);
    s.close().unwrap();
    s.select(std::slice::from_ref(&temp.0)).unwrap();
    assert_eq!(s.snapshot().items[0].rating, PICK);
    s.receive(2, "A.JPG", JPEG).unwrap();
    s.receive(2, "A.ARW", RAW).unwrap();
    assert_eq!(fs::read(temp.join("A_2.ARW")).unwrap(), RAW);
    assert_eq!(fs::read(temp.join("A_2.JPG")).unwrap(), JPEG);
    assert_eq!(s.snapshot().items.len(), 2);
}

#[test]
fn tether_crosses_folder_only_for_the_next_matching_object() {
    for case in [
        "reopen",
        "firstRaw",
        "subset",
        "subsetRaw",
        "single",
        "suffix",
        "acr",
        "developRaw",
        "removed",
        "replaced",
        "reconnect",
    ] {
        let old = TestDir::new();
        let other = TestDir::new();
        let mut s = selected(&old);
        if case == "suffix" {
            fs::write(old.join("A.xmp"), "keep").unwrap();
        }
        if case == "acr" {
            fs::write(old.join("A.acr"), "keep").unwrap();
        }
        let raw_first = case.ends_with("Raw");
        if raw_first {
            s.receive(1, "A.ARW", RAW).unwrap();
        } else {
            s.receive(1, "A.JPG", JPEG).unwrap();
        }
        if case == "developRaw" {
            fs::write(old.join("A.xmp"), "develop").unwrap();
        }
        if case == "reopen" {
            s.close().unwrap();
        }
        if case.starts_with("subset") {
            fs::write(old.join("B.JPG"), JPEG).unwrap();
            s.select(&[old.join("B.JPG")]).unwrap();
        } else {
            s.select(std::slice::from_ref(&other.0)).unwrap();
        }
        if case == "single" {
            s.receive(1, "C.JPG", JPEG).unwrap();
        }
        if case == "replaced" {
            fs::write(old.join("A.JPG"), b"new").unwrap();
        }
        let connection = if case == "reconnect" { 2 } else { 1 };
        let result = if case == "removed" {
            let detached = other.join("detached");
            fs::rename(&old.0, &detached).unwrap();
            assert!(s.receive(connection, "A.ARW", RAW).is_err());
            assert!(s.has_pending_write());
            fs::rename(&detached, &old.0).unwrap();
            s.retry().unwrap()
        } else if raw_first {
            s.receive(connection, "A.JPG", JPEG).unwrap()
        } else {
            s.receive(connection, "A.ARW", RAW).unwrap()
        };
        if matches!(case, "single" | "replaced" | "reconnect") {
            assert!(result.is_some(), "{case}");
            assert!(old.join("A.JPG").exists() && !old.join("A.ARW").exists());
            assert_eq!(fs::read(other.join("A.ARW")).unwrap(), RAW);
            continue;
        }
        assert!(result.is_none(), "{case}");
        let stem = if matches!(case, "suffix" | "acr") {
            "A_1"
        } else {
            "A"
        };
        assert_eq!(fs::read(old.join(&format!("{stem}.JPG"))).unwrap(), JPEG);
        assert_eq!(fs::read(old.join(&format!("{stem}.ARW"))).unwrap(), RAW);
        assert!(!s.has_pending_write());
        assert_eq!(s.snapshot().raw_only, 0, "{case}");
        assert!(s.snapshot().items.iter().all(|i| !i.name.starts_with('A')));
        if case == "suffix" {
            assert_eq!(fs::read(old.join("A.xmp")).unwrap(), b"keep");
        }
        if case == "acr" {
            assert_eq!(fs::read(old.join("A.acr")).unwrap(), b"keep");
        }
        if case == "developRaw" {
            assert_eq!(fs::read(old.join("A.xmp")).unwrap(), b"develop");
        }
        s.receive(connection, "C.JPG", JPEG).unwrap();
        assert!(s.snapshot().items.iter().any(|i| i.name == "C.JPG"));
    }
}

#[test]
fn tether_interleaved_shots_accept_either_transfer_order() {
    let temp = TestDir::new();
    let mut s = selected(&temp);
    for (extension, bytes, starts) in [
        ("ARW", RAW, true),
        ("JPG", JPEG, false),
        ("JPG", JPEG, true),
        ("ARW", RAW, false),
    ] {
        for id in ["1", "2"] {
            s.receive(1, &format!("{id}.{extension}"), bytes).unwrap();
            assert_eq!(s.last_capture_starts_shot(), starts);
        }
    }
    assert_eq!(s.snapshot().items.len(), 4);
    for stem in ["1", "2", "1_1", "2_1"] {
        assert_eq!(fs::read(temp.join(&format!("{stem}.ARW"))).unwrap(), RAW);
        assert_eq!(fs::read(temp.join(&format!("{stem}.JPG"))).unwrap(), JPEG);
    }
}

#[test]
fn tether_burst_counts_each_start_and_matches_repeated_names_fifo() {
    let a = TestDir::new();
    let b = TestDir::new();
    let mut s = selected(&a);
    let jpeg2: &[u8] = &[255, 216, 255, 43, 255, 217];
    assert!(!s.last_capture_starts_shot());
    for (name, bytes) in [("A.ARW", RAW), ("B.ARW", RAW), ("a.arw", RAW)] {
        s.receive(3, name, bytes).unwrap();
        assert!(s.last_capture_starts_shot());
    }
    // The first companion arrives in the active album. The other two are delayed.
    s.receive(3, "A.JPG", JPEG).unwrap();
    assert!(!s.last_capture_starts_shot());
    assert_eq!(fs::read(a.join("A.JPG")).unwrap(), JPEG);
    assert!(!a.join("A_1.JPG").exists());
    s.close().unwrap();
    s.select(std::slice::from_ref(&b.0)).unwrap();
    for (name, bytes) in [("a.jpeg", jpeg2), ("B.JPG", JPEG)] {
        assert_eq!(s.receive(3, name, bytes).unwrap(), None);
        assert!(!s.last_capture_starts_shot());
    }
    assert_eq!(fs::read(a.join("A_1.JPG")).unwrap(), jpeg2);
    assert_eq!(fs::read(a.join("B.JPG")).unwrap(), JPEG);
    assert!(s.snapshot().items.is_empty());
    s.receive(3, "A.JPG", JPEG).unwrap();
    assert!(s.last_capture_starts_shot());
    assert_eq!(s.retry().unwrap(), None);
    assert!(!s.last_capture_starts_shot());
    s.receive(3, "A.ARW", RAW).unwrap();
    assert!(!s.last_capture_starts_shot());
    s.receive(3, "A.JPG", JPEG).unwrap();
    assert!(s.last_capture_starts_shot());
    s.receive(3, "A.ARW", RAW).unwrap();
    assert!(!s.last_capture_starts_shot());
    assert_eq!(s.snapshot().items.len(), 2);
    assert!(s.snapshot().items.iter().all(|i| i.raw));
}

#[test]
fn tether_burst_requires_the_original_volume_for_every_late_companion() {
    let temp = TestDir::new();
    let original = temp.join("original");
    let current = temp.join("current");
    fs::create_dir(&original).unwrap();
    fs::create_dir(&current).unwrap();
    let mut s = Session::default();
    s.select(std::slice::from_ref(&original)).unwrap();
    s.receive(1, "1.ARW", RAW).unwrap();
    s.receive(1, "2.ARW", RAW).unwrap();
    s.select(std::slice::from_ref(&current)).unwrap();
    let detached = temp.join("detached");
    fs::rename(&original, &detached).unwrap();
    assert!(s.receive(1, "1.JPG", JPEG).is_err());
    assert!(s.has_pending_write());
    assert!(!s.last_capture_starts_shot());
    fs::create_dir(&original).unwrap();
    fs::write(original.join("1.ARW"), RAW).unwrap();
    assert!(s.retry().is_err());
    assert!(s.has_pending_write());
    assert!(!original.join("1.JPG").exists() && !current.join("1.JPG").exists());
    fs::rename(&original, temp.join("replacement")).unwrap();
    fs::rename(&detached, &original).unwrap();
    assert_eq!(s.retry().unwrap(), None);
    assert!(!s.has_pending_write());
    assert!(!s.last_capture_starts_shot());
    fs::write(original.join("2.xmp"), b"keep").unwrap();
    assert_eq!(s.receive(1, "2.JPG", JPEG).unwrap(), None);
    assert!(!s.last_capture_starts_shot());
    assert_eq!(fs::read(original.join("1.JPG")).unwrap(), JPEG);
    assert_eq!(fs::read(original.join("2.JPG")).unwrap(), JPEG);
    assert_eq!(fs::read(original.join("2.xmp")).unwrap(), b"keep");
    assert!(s.snapshot().items.is_empty());
}

#[test]
fn a_conflict_breaks_the_old_burst_without_overwriting_either_folder() {
    for occupied in ["A.JPG", "A.JPEG", "A.xmp", "A.acr"] {
        let old = TestDir::new();
        let new = TestDir::new();
        let mut s = selected(&old);
        let jpeg_first = occupied.ends_with("xmp") || occupied.ends_with("acr");
        if jpeg_first {
            s.receive(1, "A.JPG", JPEG).unwrap();
        } else {
            s.receive(1, "A.ARW", RAW).unwrap();
        }
        s.receive(1, "B.ARW", RAW).unwrap();
        s.select(std::slice::from_ref(&new.0)).unwrap();
        fs::write(old.join(occupied), b"previous").unwrap();
        fs::write(new.join("A.xmp"), b"current").unwrap();
        if jpeg_first {
            s.receive(1, "A.ARW", RAW).unwrap();
            assert_eq!(fs::read(new.join("A_1.ARW")).unwrap(), RAW);
            assert!(!old.join("A.ARW").exists());
        } else {
            s.receive(1, "A.JPG", JPEG).unwrap();
            assert_eq!(fs::read(new.join("A_1.JPG")).unwrap(), JPEG);
        }
        assert!(s.last_capture_starts_shot());
        assert_eq!(fs::read(old.join(occupied)).unwrap(), b"previous");
        assert_eq!(fs::read(new.join("A.xmp")).unwrap(), b"current");
        s.receive(1, "B.JPG", JPEG).unwrap();
        assert!(s.last_capture_starts_shot());
        assert_eq!(fs::read(new.join("B.JPG")).unwrap(), JPEG);
        assert!(!old.join("B.JPG").exists());
    }
}

#[test]
fn failed_write_stays_in_original_session_until_retry() {
    struct Owned {
        bytes: Vec<u8>,
        released: Arc<std::sync::atomic::AtomicBool>,
    }
    impl AsRef<[u8]> for Owned {
        fn as_ref(&self) -> &[u8] {
            &self.bytes[30..]
        }
    }
    impl Drop for Owned {
        fn drop(&mut self) {
            self.released.store(true, Ordering::SeqCst);
        }
    }

    let root = TestDir::new();
    let other = TestDir::new();
    let mut session = selected(&root);
    let detached = other.join("detached");
    fs::rename(&root.0, &detached).unwrap();
    let mut buffer = vec![0x71; 30 + 24 * 1024 * 1024 + 777];
    buffer[30..30 + RAW.len()].copy_from_slice(RAW);
    let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let bytes = Owned {
        bytes: buffer,
        released: released.clone(),
    };
    assert!(session.receive(1, "P.ARW", bytes).is_err());
    assert!(session.has_pending_write());
    assert!(!session.last_capture_starts_shot());
    assert!(session.close().is_err());
    assert!(session.select(std::slice::from_ref(&other.0)).is_err());
    fs::create_dir(&root.0).unwrap();
    assert!(session.retry().is_err());
    assert!(session.has_pending_write());
    assert!(!released.load(Ordering::SeqCst));
    assert!(!root.join("P.ARW").exists() && !other.join("P.ARW").exists());
    fs::rename(&root.0, other.join("replacement")).unwrap();
    fs::rename(&detached, &root.0).unwrap();
    let start = std::time::Instant::now();
    assert!(session.retry().unwrap().is_some());
    assert!(session.last_capture_starts_shot());
    session.receive(1, "P.JPG", JPEG).unwrap();
    assert!(!session.last_capture_starts_shot());
    println!("24 MiB pair to disk {:?}", start.elapsed());
    assert!(released.load(Ordering::SeqCst));
    assert!(!session.has_pending_write());
    assert!(session.snapshot().items[0].raw);
    let saved = fs::read(root.join("P.ARW")).unwrap();
    assert_eq!(saved.len(), 24 * 1024 * 1024 + 777);
    assert!(saved.starts_with(RAW));
    assert!(saved[RAW.len()..].iter().all(|&b| b == 0x71));
}

#[test]
fn unnamed_unknown_and_windows_reserved_objects_cannot_escape_or_collide() {
    let root = TestDir::new();
    let mut s = selected(&root);
    assert!(s.receive(1, "BAD.JPG", [1, 2, 3, 4, 5]).is_err());
    assert!(!s.has_pending_write());
    assert!(s.receive(1, "BAD.JPG", [255, 216, 255, 42, 0]).is_err());
    assert!(!root.join("BAD.JPG").exists());
    s.receive(1, "", RAW).unwrap();
    s.receive(1, "../escape.JPG", JPEG).unwrap();
    s.receive(1, "Com2.JPG", JPEG).unwrap();
    s.receive(1, "NUL.ARW", RAW).unwrap();
    s.receive(1, "mismatch.ARW", JPEG).unwrap();
    for name in [
        "SONY.ARW",
        "SONY_1.JPG",
        "SONY_COM2.JPG",
        "SONY_NUL.ARW",
        "MISMATCH.JPG",
    ] {
        assert!(root.join(name).is_file(), "{name}");
    }
    s.receive(1, "B.ARW", RAW).unwrap();
    fs::write(root.join("B.ARW"), b"changed").unwrap();
    s.receive(1, "B.JPG", JPEG).unwrap();
    assert!(root.join("B_1.JPG").is_file());
    assert!(s.snapshot().items.iter().all(|i| !i.raw));
}

fn wait_for(session: &mut Session, ready: impl Fn(&Snapshot) -> bool) {
    let start = std::time::Instant::now();
    loop {
        session.poll(false).unwrap();
        let snapshot = session.snapshot();
        if ready(&snapshot) {
            return;
        }
        assert!(start.elapsed().as_secs() < 3, "timeout: {snapshot:?}");
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

#[test]
fn subsets_duplicates_sibling_case_and_unicode_do_not_reassociate_marks() {
    let temp = TestDir::new();
    let other = TestDir::new();
    write_pair(&temp, "A");
    write_pair(&temp, "B");
    write_pair(&other, "A");
    fs::write(temp.join("A.jpeg"), JPEG).unwrap();
    fs::write(temp.join("Straße.JPG"), JPEG).unwrap();
    fs::write(temp.join("STRASSE.ARW"), RAW).unwrap();
    let mut s = selected(&temp);
    assert_eq!(s.snapshot().raw_only, 2);
    let b = s
        .snapshot()
        .items
        .into_iter()
        .find(|i| i.name == "B.JPG")
        .unwrap();
    s.select(&[temp.join("A.jpeg")]).unwrap();
    assert!(s.snapshot().subset);
    assert_eq!(s.snapshot().items.len(), 1);
    let chosen = s.snapshot().items[0].clone();
    assert_eq!(chosen.name, "A.jpeg");
    assert!(!chosen.raw);
    assert!(s.rate(b.id, CLEAR, PICK).is_err());
    assert!(
        s.select(&[temp.join("A.JPG"), temp.join("A.jpeg")])
            .is_err()
    );
    assert!(
        s.select(&[temp.join("A.JPG"), other.join("A.ARW")])
            .is_err()
    );
    assert!(s.select(&[temp.join("missing.JPG")]).is_err());
    assert_eq!(s.snapshot().items[0], chosen);
    fs::remove_file(temp.join("A.jpeg")).unwrap();
    wait_for(&mut s, |a| a.items.is_empty());
    s.select(&[temp.join("A.ARW"), temp.join("A.JPG")]).unwrap();
    assert!(s.snapshot().items[0].raw);
    fs::write(temp.join("A.jpeg"), JPEG).unwrap();
    assert!(s.rate(s.snapshot().items[0].id, CLEAR, PICK).is_err());
    s.select(&[temp.join("Straße.JPG")]).unwrap();
    assert!(!s.snapshot().items[0].raw);
    assert!(s.rate(s.snapshot().items[0].id, CLEAR, PICK).is_err());
    assert!(
        !temp.join("A.xmp").exists()
            && !temp.join("B.xmp").exists()
            && !temp.join("STRASSE.xmp").exists()
    );
}

#[test]
fn raw_preview_survives_partial_late_jpeg_and_preserves_focus() {
    let temp = TestDir::new();
    let mut s = selected(&temp);
    let portrait = raw(&jpeg(360, 240, false), 6);
    let external = jpeg(360, 180, false);
    s.receive(1, "A.ARW", portrait.clone()).unwrap();
    let shot = s.snapshot().items[0].clone();
    assert!(shot.embedded && shot.raw && s.snapshot().unread_stars);
    check_pixels(&s.frame(shot.id, false).unwrap(), 6, 360, 240);
    let camera = Rating { stars: 3, pick: 0 };
    assert_eq!(s.snapshot().items[0].rating, camera);
    s.rate(shot.id, camera, PICK).unwrap();
    let side = fs::read(temp.join("A.xmp")).unwrap();
    let jpg = temp.join("A.JPG");
    fs::write(&jpg, &external[..4]).unwrap();
    s.select(std::slice::from_ref(&temp.0)).unwrap();
    assert_eq!(s.snapshot().items[0].id, shot.id);
    assert!(s.snapshot().items[0].embedded);
    assert!(s.rate(shot.id, PICK, CLEAR).is_err());
    fs::write(&jpg, &external).unwrap();
    assert!(s.rate(shot.id, PICK, CLEAR).is_err());
    assert_eq!(fs::read(temp.join("A.xmp")).unwrap(), side);
    wait_for(&mut s, |a| !a.items[0].embedded);
    let pair = s.snapshot().items[0].clone();
    assert_eq!(pair.id, shot.id);
    assert!(pair.image_rev > shot.image_rev);
    assert_eq!(pair.rating, PICK);
    assert_eq!(s.frame(shot.id, true).unwrap().original, [360, 180]);
    fs::write(temp.join("B.JPG"), &external).unwrap();
    wait_for(&mut s, |a| a.items.len() == 2);
    fs::write(&jpg, jpeg(240, 480, false)).unwrap();
    assert!(s.rate(shot.id, PICK, CLEAR).is_err());
    wait_for(&mut s, |a| a.items[0].image_rev > pair.image_rev);
    assert_eq!(s.snapshot().items[0].id, shot.id);
    assert_eq!(s.frame(shot.id, true).unwrap().width, 90);
    fs::remove_file(&jpg).unwrap();
    wait_for(&mut s, |a| a.items[0].embedded);
    assert_eq!(s.frame(shot.id, true).unwrap().width, 120);
    assert_eq!(s.snapshot().items[0].rating, PICK);
    assert_eq!(fs::read(temp.join("A.ARW")).unwrap(), portrait);
    fs::write(temp.join("A.ARW"), raw(&external, 1)).unwrap();
    assert!(s.frame(shot.id, true).is_err());
    assert!(s.rate(shot.id, PICK, CLEAR).is_err());
    wait_for(&mut s, |a| a.items.iter().all(|i| i.id != shot.id));
    fs::write(temp.join("C.ARW"), [0u8; 128]).unwrap();
    s.select(&[temp.join("C.ARW")]).unwrap();
    let unsupported = s.snapshot().items[0].id;
    assert!(s.frame(unsupported, false).is_err());
    assert!(s.snapshot().items.is_empty());
    assert_eq!(s.snapshot().raw_only, 1);
    assert!(s.rate(unsupported, CLEAR, PICK).is_err());
    assert!(!temp.join("C.xmp").exists());
}

#[test]
fn quick_flags_roundtrip_and_external_changes_never_overwrite_another_editor() {
    let temp = TestDir::new();
    for i in 0..18 {
        write_pair(&temp, &format!("Кадр {i}"));
    }
    let mut s = selected(&temp);
    let mut other = selected(&temp);
    let mut expected = std::collections::BTreeMap::new();
    for (item, mark) in s.snapshot().items.into_iter().zip(marks()) {
        s.rate(item.id, CLEAR, mark).unwrap();
        expected.insert(item.name, mark);
    }
    assert_eq!(expected.len(), 18);
    let stale = other
        .snapshot()
        .items
        .into_iter()
        .find(|i| expected[&i.name] == PICK)
        .unwrap();
    assert!(
        other
            .rate(stale.id, CLEAR, Rating { stars: 1, pick: -1 })
            .is_err()
    );
    wait_for(&mut other, |a| {
        a.items.iter().all(|i| i.rating == expected[&i.name])
    });
    assert!(
        other
            .rate(stale.id, CLEAR, Rating { stars: 1, pick: -1 })
            .is_err()
    );
    s.close().unwrap();
    s.select(std::slice::from_ref(&temp.0)).unwrap();
    for item in s.snapshot().items {
        assert_eq!(item.rating, expected[&item.name]);
    }
    let path = temp.join(&stale.name).with_extension("xmp");
    let edit = fs::read_to_string(&path)
        .unwrap()
        .replace("Rating=\"4\"", "Rating=\"2\"");
    fs::write(&path, &edit).unwrap();
    assert!(other.rate(stale.id, PICK, CLEAR).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), edit);
    wait_for(&mut other, |a| {
        a.items
            .iter()
            .any(|i| i.id == stale.id && i.rating == Rating::PROTECTED)
    });
    fs::write(&path, ADOBE).unwrap();
    wait_for(&mut other, |a| {
        a.items.iter().any(|i| i.id == stale.id && i.rating == PICK)
    });
    other.rate(stale.id, PICK, CLEAR).unwrap();
    let edited = fs::read_to_string(&path).unwrap();
    assert!(edited.contains("crs:Exposure2012=\"+0.55\"") && edited.contains("xmpDM:pick=\"0\""));
    for bytes in [vec![255u8; 2], vec![0; 1200], vec![0; 4 * 1024 * 1024 + 1]] {
        fs::write(&path, &bytes).unwrap();
        other.select(&[temp.join(&stale.name)]).unwrap();
        assert_eq!(other.snapshot().items[0].rating, Rating::PROTECTED);
        assert!(other.rate(stale.id, CLEAR, PICK).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn camera_catalog_sidecar_priority_and_no_changes_to_develop_or_originals() {
    let temp = TestDir::new();
    let root = Root::new(&temp.0).unwrap();
    let original = raw(JPEG, 1);
    for stem in ["Own", "External", "Cleared", "Camera"] {
        fs::write(temp.join(&format!("{stem}.ARW")), &original).unwrap();
        fs::write(temp.join(&format!("{stem}.JPG")), JPEG).unwrap();
    }
    let file = mock_catalog(&root, false);
    let pristine = fs::read(&file).unwrap();
    let external = ADOBE.replace(" xmpDM:pick=\"1\" xmpDM:good=\"True\"", "");
    fs::write(temp.join("External.XMP"), &external).unwrap();
    fs::write(temp.join("External.acr"), b"keep develop").unwrap();
    let mut s = selected(&temp);
    let snap = s.snapshot();
    assert!(snap.catalog_warning.is_empty());
    for i in snap.items {
        let expected = match i.name.as_str() {
            "Own.JPG" => Rating { stars: 5, pick: 1 },
            "External.JPG" => Rating { stars: 4, pick: -1 },
            "Cleared.JPG" => CLEAR,
            "Camera.JPG" => Rating { stars: 3, pick: 0 },
            _ => panic!(),
        };
        assert_eq!(i.rating, expected);
        s.rate(i.id, expected, PICK).unwrap();
        assert_eq!(fs::read(temp.join(&i.name)).unwrap(), JPEG);
        assert_eq!(
            fs::read(temp.join(&i.name).with_extension("ARW")).unwrap(),
            original
        );
    }
    assert_eq!(fs::read(&file).unwrap(), pristine);
    assert_eq!(
        fs::read(temp.join("External.acr")).unwrap(),
        b"keep develop"
    );
    assert!(
        fs::read_to_string(temp.join("External.XMP"))
            .unwrap()
            .contains("crs:Exposure2012=\"+0.55\"")
    );
}

#[test]
fn star_filter_yields_and_indexes_only_on_demand() {
    let temp = TestDir::new();
    let data = raw(&jpeg(36, 24, false), 1);
    for i in 0..140 {
        fs::write(temp.join(&format!("{i:03}.ARW")), &data).unwrap();
    }
    let mut s = selected(&temp);
    let first = s.snapshot();
    assert_eq!(first.items.len(), 140);
    assert!(first.unread_stars);
    assert!(first.items.iter().all(|i| i.rating == CLEAR));
    assert!(!s.poll(false).unwrap());
    let mut passes = 0;
    while s.snapshot().unread_stars {
        s.poll(true).unwrap();
        passes += 1;
        assert!(passes <= 140);
    }
    assert!(passes >= 3);
    assert!(s.snapshot().items.iter().all(|i| i.rating.stars == 3));
}

fn cpu_ms() -> f64 {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
    let (mut created, mut exit, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: current thread pseudo-handle and live output slots.
    unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut created,
            &mut exit,
            &mut kernel,
            &mut user,
        )
        .unwrap();
    }
    let ticks = |v: FILETIME| ((v.dwHighDateTime as u64) << 32) + v.dwLowDateTime as u64;
    (ticks(kernel) + ticks(user)) as f64 / 10000.
}

#[test]
#[ignore = "Run with --release --ignored --nocapture, equivalent to windows/tests/FolderBenchmark.java"]
fn folder_benchmark() {
    let temp = TestDir::new();
    let raw = [0; 8192];
    let count = 1000;
    for i in 0..count {
        let name = temp.join(&format!("Test{i}"));
        fs::write(name.with_extension("ARW"), raw).unwrap();
        fs::write(name.with_extension("JPG"), b"jpeg").unwrap();
        fs::write(name.with_extension("xmp"), ADOBE).unwrap();
    }
    for i in 0..5 {
        let select = i % 2 == 1;
        let start = std::time::Instant::now();
        let cpu = cpu_ms();
        let mut s = Session::default();
        if select {
            s.select(&[temp.join("Test0.ARW"), temp.join("Test5.JPG")])
                .unwrap();
        } else {
            s.select(std::slice::from_ref(&temp.0)).unwrap();
        }
        let result = s.snapshot();
        let ms = start.elapsed().as_secs_f64() * 1000.;
        let used = cpu_ms() - cpu;
        assert_eq!(result.items.len(), if select { 2 } else { count });
        assert!(result.items.iter().all(|i| i.rating == PICK && i.raw));
        println!(
            "run={i} selected={} ms={ms:.3} cpu_ms={used:.3}",
            result.items.len()
        );
    }
}

#[test]
#[ignore = "Run native/photo/tests/compare.py on synthetic files shared with ThumbnailBenchmark.java"]
fn wic_benchmark() {
    let input =
        PathBuf::from(std::env::var_os("LUMA_PHOTO_FIXTURE").expect("Use tests/compare.py"));
    let decoder = decode::Decoder::new().unwrap();
    for (name, edge, repeat) in [
        ("Test.JPG", 180, 40usize),
        ("Exif.JPG", 180, 40usize),
        ("Test.ARW", 180, 40usize),
        ("Test.JPG", 2880, 12usize),
        ("Test.JPG", u32::MAX, 8usize),
        ("Rotated.JPG", 2880, 12usize),
        ("Rotated.JPG", u32::MAX, 8usize),
    ] {
        let path = input.join(name);
        let asset = Asset::read(&path).unwrap().unwrap();
        let once = || {
            let file = asset.open().unwrap();
            let view = decode::View::find(&file, name.ends_with(".ARW"))
                .unwrap()
                .unwrap();
            let (frame, _) = decoder
                .decode(&file, &view, edge, false, &mut None)
                .unwrap();
            assert_eq!(
                frame.original,
                if name == "Rotated.JPG" {
                    [4000, 6000]
                } else {
                    [6000, 4000]
                }
            );
            assert_eq!(
                frame.width.max(frame.height),
                if name == "Exif.JPG" {
                    162
                } else {
                    edge.min(6000)
                }
            );
            std::hint::black_box(frame);
        };
        for _ in 0..if edge == 180 { 8 } else { 2 } {
            once();
        }
        let mut samples = Vec::new();
        let cpu = cpu_ms();
        for _ in 0..repeat {
            let started = std::time::Instant::now();
            once();
            samples.push(started.elapsed().as_secs_f64() * 1000.);
        }
        let used = (cpu_ms() - cpu) / repeat as f64;
        samples.sort_by(f64::total_cmp);
        println!(
            "WIC {name} edge={edge} n={repeat} cpu_ms={used:.3} p50={:.3} p95={:.3}",
            samples[repeat / 2],
            samples[repeat * 95 / 100]
        );
    }
}

#[test]
fn deferred_camera_marks_are_not_replaced_by_a_stale_preload() {
    let dir = TestDir::new();
    let mut s = selected(&dir);
    let primary = jpeg(360, 240, false);
    s.receive(42, "A.ARW", raw(&primary, 1)).unwrap();
    let rev = s.revision();
    assert!(s.rate(1, CLEAR, PICK).is_err());
    assert!(s.revision() > rev);
    assert!(!dir.join("A.xmp").exists());
    let camera = Rating { stars: 3, pick: 0 };
    assert_eq!(s.snapshot().items[0].rating, camera);
    s.rate(1, camera, PICK).unwrap();
    s.receive(42, "A.JPG", primary).unwrap();
    let item = s.snapshot().items[0].clone();
    assert_eq!(item.id, 1);
    assert_eq!(item.name, "A.JPG");
    assert_eq!(item.rating, PICK);
    assert!(item.raw && !item.embedded && item.image_rev > 0);
}

#[test]
#[ignore = "Equivalent payload to WiaPhotoBenchmark.java 24, including durable sync on Rust"]
fn wia_benchmark() {
    struct Payload(Vec<u8>);
    impl AsRef<[u8]> for Payload {
        fn as_ref(&self) -> &[u8] {
            &self.0[30..]
        }
    }
    let size = 24usize * 1024 * 1024 - 13;
    let pattern = |i: usize| (i * 13 + (i >> 8) + (i >> 17)) as u8;
    for run in 0..5 {
        let temp = TestDir::new();
        let mut s = selected(&temp);
        let mut bytes = vec![0; 30 + size];
        bytes[30..34].copy_from_slice(b"II*\0");
        for (i, b) in bytes[30..].iter_mut().enumerate().skip(4) {
            *b = pattern(i);
        }
        let start = std::time::Instant::now();
        let cpu = cpu_ms();
        let file = s.receive(1, "TEST.ARW", Payload(bytes)).unwrap().unwrap();
        s.poll(false).unwrap();
        let ms = start.elapsed().as_secs_f64() * 1000.;
        let used = cpu_ms() - cpu;
        let saved = fs::read(file).unwrap();
        assert_eq!(saved.len(), size);
        assert!(saved.starts_with(b"II*\0"));
        assert!(
            saved
                .iter()
                .enumerate()
                .skip(4)
                .all(|(i, &b)| b == pattern(i))
        );
        println!("WIA run={run} bytes={size} elapsed_ms={ms:.3} cpu_ms={used:.3}");
    }
}

#[test]
fn rapid_navigation_interrupts_in_flight_decodes_and_never_caches_partial_images() {
    let dir = TestDir::new();
    let mut s = Session::default();
    let pixels = jpeg(1440, 960, true);
    for (name, data) in [
        ("plain.JPG", pixels.clone()),
        ("rotated.JPG", exif(&pixels, 6)),
        ("preview.ARW", raw(&pixels, 7)),
    ] {
        let path = dir.join(name);
        fs::write(&path, data).unwrap();
        s.select(&[path]).unwrap();
        let id = s.snapshot().items[0].id;
        assert_eq!(
            s.frame_fit_while(id, 1440, || false).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        for edge in [180, 725, u32::MAX] {
            let mut polls = 0;
            let error = s
                .frame_fit_while(id, edge, || {
                    polls += 1;
                    polls < 8
                })
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
            assert_eq!(polls, 8);
            let mut progress = 0;
            let latest = s
                .frame_fit_while(id, edge, || {
                    progress += 1;
                    true
                })
                .unwrap();
            assert!(progress > 8);
            let expected = s.frame_fit(id, edge).unwrap();
            assert_eq!(latest.original, expected.original);
            assert!(
                latest.rgba == expected.rgba,
                "{name} edge={edge}: a strip boundary changed the image"
            );
        }
    }
}

#[test]
fn first_open_handles_incomplete_jpeg_without_escaping_an_explicit_selection() {
    let dir = TestDir::new();
    let primary = jpeg(360, 240, false);
    let incoming = dir.join("A.JPG");
    fs::write(&incoming, &primary[..4]).unwrap();
    fs::write(dir.join("A.ARW"), raw(&primary, 6)).unwrap();
    let mut s = selected(&dir);
    let first = s.snapshot().items[0].clone();
    check_pixels(&s.frame(first.id, true).unwrap(), 6, 180, 120);
    assert!(s.snapshot().items[0].embedded);
    assert!(
        s.rate(first.id, Rating { stars: 3, pick: 0 }, PICK)
            .is_err()
    );
    let mut explicit = Session::default();
    explicit.select(std::slice::from_ref(&incoming)).unwrap();
    assert!(explicit.frame(1, false).is_err());
    assert!(!explicit.snapshot().items[0].embedded);
    fs::write(&incoming, &primary).unwrap();
    wait_for(&mut s, |a| !a.items[0].embedded);
    assert_eq!(s.snapshot().items[0].id, first.id);
    check_pixels(&s.frame(first.id, true).unwrap(), 1, 180, 120);
}

#[test]
fn denied_external_editor_lock_leaves_its_sidecar_and_originals_unchanged() {
    let dir = TestDir::new();
    write_pair(&dir, "Locked");
    let side = dir.join("Locked.xmp");
    fs::write(&side, ADOBE).unwrap();
    let mut s = selected(&dir);
    let editor = Asset::read(&side).unwrap().unwrap().open().unwrap();
    assert!(s.rate(1, PICK, CLEAR).is_err());
    assert_eq!(fs::read_to_string(&side).unwrap(), ADOBE);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 3);
    drop(editor);
    s.rate(1, PICK, CLEAR).unwrap();
    assert_eq!(
        metadata::rating(&fs::read_to_string(&side).unwrap(), || Ok(PICK)).unwrap(),
        CLEAR
    );
    assert_eq!(fs::read(dir.join("Locked.ARW")).unwrap(), RAW);
    assert_eq!(fs::read(dir.join("Locked.JPG")).unwrap(), JPEG);
}

#[test]
fn camera_packet_and_ifd_have_independent_bounded_offsets_in_both_endiannesses() {
    for little in [true, false] {
        let short = |x: u16| {
            if little {
                x.to_le_bytes()
            } else {
                x.to_be_bytes()
            }
        };
        let long = |x: u32| {
            if little {
                x.to_le_bytes()
            } else {
                x.to_be_bytes()
            }
        };
        for (dir, data) in [
            (8, 26),
            (8, 65536),
            (10000, 256),
            (9000, 10000),
            (8000, 62000),
        ] {
            let mut raw = if little {
                b"II".to_vec()
            } else {
                b"MM".to_vec()
            };
            raw.extend(short(42));
            raw.extend(long(dir));
            raw.resize(dir as usize, 0);
            raw.extend(short(1));
            raw.extend(short(700));
            raw.extend(short(1));
            raw.extend(long(ADOBE.len() as u32));
            raw.extend(long(data));
            raw.extend(long(0));
            let end = data as usize + ADOBE.len();
            raw.resize(raw.len().max(end), 0);
            raw[data as usize..end].copy_from_slice(ADOBE.as_bytes());
            assert_eq!(
                metadata::camera_stars(std::io::Cursor::new(&raw)).unwrap(),
                Rating { stars: 4, pick: 0 }
            );
            raw[dir as usize + 10..dir as usize + 14].copy_from_slice(&long(u32::MAX));
            assert_eq!(
                metadata::camera_stars(std::io::Cursor::new(&raw)).unwrap(),
                CLEAR
            );
        }
    }
}

#[test]
fn xml_declaration_does_not_follow_selection_processing_instructions() {
    let source = format!("<?xml\nversion='1.0'?>{ADOBE}");
    let out = metadata::update(Some(&source), || Ok(CLEAR), PICK, CLEAR).unwrap();
    assert!(roxmltree::Document::parse(&out).is_ok());
    assert_eq!(metadata::rating(&out, || Ok(PICK)).unwrap(), CLEAR);
}

#[test]
fn indexing_unrated_raws_yields_without_rebuilding_the_filmstrip_each_page() {
    let dir = TestDir::new();
    for index in 0..130 {
        fs::write(dir.join(&format!("{index}.ARW")), [0u8; 64]).unwrap();
    }
    let mut s = selected(&dir);
    let initial = s.revision();
    assert!(s.poll(true).unwrap());
    assert_eq!(s.revision(), initial);
    assert!(s.poll(true).unwrap());
    assert_eq!(s.revision(), initial);
    while s.snapshot().unread_stars {
        assert!(s.poll(true).unwrap());
    }
    assert_eq!(s.revision(), initial + 1);
    assert!(!s.poll(true).unwrap());
}

#[test]
fn padded_usb_jpeg_preserves_the_original_transfer_and_displays_only_the_image() {
    let dir = TestDir::new();
    let mut s = selected(&dir);
    let primary = jpeg(360, 240, false);
    s.receive(9, "A.ARW", raw(&primary, 1)).unwrap();
    let mut padded = exif(&primary, 6);
    padded.extend([0u8; 512]);
    s.receive(9, "A.JPG", padded.clone()).unwrap();
    assert_eq!(fs::read(dir.join("A.JPG")).unwrap(), padded);
    let shot = &s.snapshot().items[0];
    assert!(shot.raw && !shot.embedded);
    check_pixels(&s.frame(shot.id, false).unwrap(), 6, 360, 240);
    let mut truncated = primary[..primary.len() - 2].to_vec();
    truncated.extend([0u8; 512]);
    assert!(s.receive(9, "B.JPG", truncated).is_err());
    assert!(!dir.join("B.JPG").exists());
}
