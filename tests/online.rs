//! `cargo test --test online -- --ignored`: is every image of the catalog
//! still there, with its checksum? Asks the servers of the makers.

use splash_virtuals::{catalog, download};

#[test]
#[ignore]
fn all_are_there() {
    let threads: Vec<_> = catalog::all().into_iter().flat_map(|e| e.media.into_iter().map(move |m| (e.name.clone(), m))).map(|(name, m)| std::thread::spawn(move || {
        let r = catalog::find(&m, &download::page).and_then(|f| {
            let o = std::process::Command::new("curl").args(["-sfIL", "-m", "40", "-o", "/dev/null", "-w", "%{http_code} %header{content-length}", &f.url]).output().map_err(|e| e.to_string())?;
            let s = String::from_utf8_lossy(&o.stdout).to_string();
            if s.starts_with("200") && f.sha256.is_some() { Ok(format!("{} {s}", f.url)) } else { Err(format!("{} {s} {:?}", f.url, f.sha256)) }
        });
        println!("{} {name}, {}: {r:?}", if r.is_ok() { "ok " } else { "BAD" }, m.name);
        r.is_ok()
    })).collect();
    let bad = threads.into_iter().map(|t| t.join().unwrap()).filter(|ok| !ok).count();
    assert_eq!(bad, 0);
}
