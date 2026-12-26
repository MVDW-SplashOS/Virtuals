//! Systems to install, and where their newest images are. An address with a
//! version in it is old soon, so the catalog has patterns: the newest one is
//! looked up in the list of the maker's own server.

use crate::model::System;
use regex_lite::Regex;
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub about: String,
    #[serde(default)]
    pub system: System,
    /// of its tile
    pub color: String,
    pub media: Vec<Medium>,
    /// where people get it themselves, when no program may
    #[serde(default)]
    pub page: Option<String>,
    /// MB and GB, when it needs more than usual
    #[serde(default)]
    pub memory: u32,
    #[serde(default)]
    pub disk: u32,
    #[serde(default)]
    pub bios: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Medium {
    pub name: String,
    /// pieces of the address; one that starts with ~ is a pattern for the
    /// newest entry in the list at the address so far
    pub at: Vec<String>,
    /// a file with checksums next to the image; {} is the name of the image
    #[serde(default)]
    pub sums: Option<String>,
}

pub fn all() -> Vec<Entry> {
    serde_json::from_str(include_str!("../data/systems.json")).expect("data/systems.json")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub url: String,
    pub file: String,
    pub sha256: Option<String>,
}

/// Numbers in a name count as numbers: 9 is before 10.
fn order(s: &str) -> Vec<(u64, String)> {
    let mut v = vec![];
    let mut rest = s;
    while !rest.is_empty() {
        let text = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        let digits = rest[text..].find(|c: char| !c.is_ascii_digit()).map_or(rest.len(), |n| text + n);
        v.push((rest[text..digits].parse().unwrap_or(0), rest[..text].to_string()));
        rest = &rest[digits..];
    }
    v
}

/// The newest link of a page that is all of `pattern`.
pub fn newest(page: &str, pattern: &str) -> Option<String> {
    let links = Regex::new(r#"href\s*=\s*["']?([^"' >]+)"#).unwrap();
    let want = Regex::new(&format!("^(?:{pattern})$")).ok()?;
    links.captures_iter(page).map(|c| c[1].trim_start_matches("./").to_string()).filter(|l| want.is_match(l)).max_by_key(|l| order(l))
}

/// The checksum of `file` in a list as sha256sum writes it, or that of BSD.
pub fn checksum(list: &str, file: &str) -> Option<String> {
    let sum = |s: &str| (s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.to_lowercase());
    list.lines().find_map(|l| {
        if let Some(r) = l.strip_prefix("SHA256 (") {
            let (name, s) = r.split_once(") = ")?;
            return sum(s.trim()).filter(|_| name == file);
        }
        let mut w = l.split_whitespace();
        let s = sum(w.next()?)?;
        // a file with only the sum is about its neighbour
        match w.next() {
            Some(n) => (n.trim_start_matches(['*', '.', '/']).rsplit('/').next() == Some(file)).then_some(s),
            None => Some(s),
        }
    })
}

/// Asks the server; slow, not on the main thread.
pub fn find(m: &Medium, get: &dyn Fn(&str) -> Result<String, String>) -> Result<Found, String> {
    let gone = || "The newest version was not found: the website of the maker may have changed. Download it yourself and choose the file".to_string();
    // Fedora has a list for programs, with the sums in it
    if let Some(what) = m.at[0].strip_prefix("fedora:") {
        #[derive(Deserialize)]
        struct Release {
            version: String,
            arch: String,
            link: String,
            subvariant: String,
            sha256: Option<String>,
        }
        let all: Vec<Release> = serde_json::from_str(&get("https://fedoraproject.org/releases.json")?).map_err(|_| gone())?;
        // (a Beta is not a number)
        let r = all.into_iter().filter(|r| r.arch == "x86_64" && r.subvariant == what && r.link.ends_with(".iso") && (r.link.contains("Live") || r.link.contains("dvd")) && r.version.parse::<u32>().is_ok())
            .max_by_key(|r| r.version.parse::<u32>().unwrap_or(0)).ok_or_else(gone)?;
        return Ok(Found { file: name_of(&r.link)?, url: r.link, sha256: r.sha256.map(|s| s.to_lowercase()) });
    }
    let mut url = String::new();
    for p in &m.at {
        match p.strip_prefix('~') {
            Some(pattern) => {
                let link = newest(&get(&url)?, pattern).ok_or_else(gone)?;
                if link.starts_with("https://") {
                    url = link;
                } else if link.starts_with('/') {
                    let host = url.splitn(4, '/').take(3).collect::<Vec<_>>().join("/");
                    url = host + &link;
                } else {
                    url += &link;
                }
            }
            None => url += p,
        }
    }
    let file = name_of(&url)?;
    let sha256 = match &m.sums {
        Some(s) => {
            let folder = &url[..url.rfind('/').unwrap_or(0) + 1];
            let s = s.replace("{}", &file);
            let s = match s.strip_prefix('~') {
                Some(p) => newest(&get(folder)?, p).ok_or_else(gone)?,
                None => s,
            };
            // no sum is no reason to install something unchecked
            let list = get(&format!("{folder}{s}"))?;
            // "latest" is a name for a file that is called otherwise in there
            let only = (s == format!("{file}.sha256") && list.lines().filter(|l| !l.trim().is_empty()).count() == 1).then(|| checksum(list.split_whitespace().next()?, "")).flatten();
            Some(checksum(&list, &file).or(only).ok_or("The checksum of the image was not found, so it cannot be checked")?)
        }
        None => None,
    };
    Ok(Found { url, file, sha256 })
}

fn name_of(url: &str) -> Result<String, String> {
    let n = url.rsplit('/').next().unwrap_or("").split('?').next().unwrap_or("");
    let ok = !n.is_empty() && !n.starts_with(['.', '-']) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b));
    if ok { Ok(n.to_string()) } else { Err("The address has no file name".into()) }
}

/// Which system an image is, by its name.
pub fn guess(file: &str) -> Option<Entry> {
    let f = file.to_lowercase();
    let words: [(&str, &[&str]); 25] = [
        ("splashos", &["splashos"]), ("windows-11", &["win11", "windows11", "windows_11", "windows 11"]), ("windows-10", &["win10", "windows10", "windows_10"]),
        ("windows-server", &["server_eval", "windows_server"]), ("ubuntu-server", &["live-server"]), ("ubuntu", &["ubuntu"]), ("fedora", &["fedora"]), ("debian", &["debian"]),
        ("mint", &["linuxmint", "lmde"]), ("arch", &["archlinux"]), ("opensuse", &["opensuse", "leap"]), ("nixos", &["nixos"]), ("alpine", &["alpine"]), ("void", &["void-"]),
        ("alma", &["almalinux"]), ("rocky", &["rocky"]), ("kali", &["kali"]), ("freebsd", &["freebsd"]), ("openbsd", &["openbsd"]), ("netbsd", &["netbsd"]), ("haiku", &["haiku"]),
        ("centos", &["centos"]), ("windows-11", &["windows"]), ("openbsd", &["install7", "install8"]), ("endeavouros", &["endeavouros"]),
    ];
    let id = words.iter().find(|(_, w)| w.iter().any(|w| f.contains(w)))?.0;
    all().into_iter().find(|e| e.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list() {
        let a = all();
        let mut ids: Vec<_> = a.iter().map(|e| e.id.clone()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), a.len());
        for e in &a {
            assert!(!e.media.is_empty() || e.page.is_some(), "{}", e.id);
            for m in &e.media {
                assert!(m.at[0].starts_with("https://") || m.at[0].starts_with("fedora:"), "{}", e.id);
                assert!(m.sums.is_some() || m.at[0].starts_with("fedora:"), "{} is not checked", e.id);
            }
        }
    }

    #[test]
    fn versions() {
        let page = r#"<a href="9.8/">x</a><a href='10.2/'>x</a><a href=./10.10/>x</a><a href="latest/">x</a><a href="../">"#;
        assert_eq!(newest(page, r"[0-9.]+/").as_deref(), Some("10.10/"));
        assert_eq!(newest(page, "x"), None);
    }

    #[test]
    fn sums() {
        let s = "a".repeat(64);
        let t = "B".repeat(64);
        let l = format!("{s}  other.iso\n{t} *./x.iso\n");
        assert_eq!(checksum(&l, "x.iso").unwrap(), t.to_lowercase());
        assert_eq!(checksum(&l, "y.iso"), None);
        assert_eq!(checksum(&format!("SHA256 (x.iso) = {s}"), "x.iso").unwrap(), s);
        assert_eq!(checksum(&s, "x.iso").unwrap(), s);
        assert_eq!(checksum("<html>404", "x.iso"), None);
    }

    #[test]
    fn finding() {
        let m = Medium { name: "x".into(), at: vec!["https://a.org/pub/".into(), "~[0-9]+/".into(), "iso/".into(), r"~sys-.*\.iso".into()], sums: Some("{}.sha256".into()) };
        let get = |u: &str| Ok(match u {
            "https://a.org/pub/" => "href='9/' href='10/'".into(),
            "https://a.org/pub/10/iso/" => "href='sys-10.iso' href='sys-10.iso.sha256'".to_string(),
            "https://a.org/pub/10/iso/sys-10.iso.sha256" => "c".repeat(64),
            _ => return Err(format!("404 {u}")),
        });
        let f = find(&m, &get).unwrap();
        assert_eq!((f.url.as_str(), f.file.as_str(), f.sha256.unwrap()), ("https://a.org/pub/10/iso/sys-10.iso", "sys-10.iso", "c".repeat(64)));
        assert!(name_of("https://a.org/..").is_err() && name_of("https://a.org/").is_err());
    }

    #[test]
    fn guesses() {
        for (f, id) in [("Win11_25H2_English_x64.iso", "windows-11"), ("ubuntu-26.04-live-server-amd64.iso", "ubuntu-server"), ("splashos-x86_64.iso", "splashos"), ("debian-13.iso", "debian")] {
            assert_eq!(guess(f).unwrap().id, id);
        }
        assert!(guess("photos.iso").is_none());
    }
}
