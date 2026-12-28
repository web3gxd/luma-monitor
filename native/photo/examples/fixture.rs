//! Adapter for tests/lightroom_smoke.py. Only accepts explicitly disposable test directories.
use luma_photo::{Rating, Session};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(args.next().ok_or("missing fixture")?).canonicalize()?;
    let build = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../build")
        .canonicalize()?;
    let test = path
        .strip_prefix(build)?
        .components()
        .next()
        .ok_or("not a fixture")?;
    if !test
        .as_os_str()
        .to_string_lossy()
        .starts_with("photo-native-lr-")
    {
        return Err("not a disposable Lightroom fixture".into());
    }
    let mut session = Session::default();
    session.select(&[path])?;
    for cmd in args {
        let parts: Vec<_> = cmd.split(':').collect();
        let ["rate", id, stars, pick] = parts.as_slice() else {
            return Err("expected rate command".into());
        };
        let id = id.parse()?;
        let expected = session
            .snapshot()
            .items
            .iter()
            .find(|i| i.id == id)
            .ok_or("unknown photo")?
            .rating;
        session.rate(
            id,
            expected,
            Rating {
                stars: stars.parse()?,
                pick: pick.parse()?,
            },
        )?;
    }
    let snapshot = session.snapshot();
    println!("{}", snapshot.catalog_warning);
    for shot in snapshot.items {
        println!(
            "{}\t{}\t{}\t{}",
            shot.id, shot.name, shot.rating.stars, shot.rating.pick
        );
    }
    Ok(())
}
