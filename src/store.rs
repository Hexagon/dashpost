//! Versionslagret (standard /var/www/dashpost/dashboard) (se ../docs/DESIGN.md).
//!
//! ```text
//! <root>/<namn>              symlänk -> <namn>@<version>   (aktuell version, det nginx visar på /dashboard/<namn>/)
//! <root>/<namn>@<version>/   en publicerad version, oföränderlig (samma djup, så ../_shared/ och ../ fungerar)
//! <root>/_versions/<namn>.json  versionslistan (läses av dropdownen i _shared/dash.js)
//! <root>/_versions/.lock     lås mellan tjänsten och lokala publiceringar
//! <root>/_versions/.staging-*  uppladdning under arbete (samma filsystem, så rename är atomiskt)
//! <root>/dashboards.json     listan på startsidan
//! ```
//!
//! Allt som skrivs hamnar på sökvägar som byggs av ett validerat dashboard-namn, ett versions-id som lagret själv
//! skapat och validerade filnamn ur uppladdningen. Inga symlänkar eller specialfiler följs eller skapas, utom
//! pekaren `<namn>` som lagret själv skriver.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

/// Filändelser som får publiceras.
pub const ALLOWED_EXT: &[&str] = &[
    "html", "htm", "css", "js", "mjs", "json", "svg", "png", "webp", "jpg", "jpeg", "gif", "ico", "avif", "csv", "tsv",
    "txt", "md", "woff2",
];
/// Filändelser som en datanyckel (Mode::Data) får ladda upp under data/.
pub const DATA_EXT: &[&str] = &["json", "csv", "tsv", "txt"];
/// Fält som får finnas i dashboard.json (utöver sådana som börjar med `x-`).
const MANIFEST_KEYS: &[&str] = &["id", "title", "description", "updated", "source", "tags"];

#[derive(Clone, Debug)]
pub struct Limits {
    /// Största uppladdning (komprimerad), kontrolleras av HTTP-lagret.
    pub max_upload: u64,
    /// Största uppackade storlek per version.
    pub max_unpacked: u64,
    pub max_file: u64,
    pub max_files: usize,
    pub max_depth: usize,
    /// Antal versioner som sparas per dashboard, aktuell inräknad (fästa sparas utöver).
    pub keep: usize,
    /// Största diskanvändning per dashboard (alla versioner, hårda länkar räknas en gång).
    pub max_dashboard_bytes: u64,
    /// Största diskanvändning för hela <root>.
    pub max_total_bytes: u64,
    /// Minsta lediga utrymme på filsystemet efter publiceringen.
    pub min_free_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        const MB: u64 = 1024 * 1024;
        Limits {
            max_upload: 20 * MB,
            max_unpacked: 50 * MB,
            max_file: 20 * MB,
            max_files: 1000,
            max_depth: 6,
            keep: 20,
            max_dashboard_bytes: 200 * MB,
            max_total_bytes: 1024 * MB,
            min_free_bytes: 2048 * MB,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Fel i uppladdningen (400).
    Invalid(String),
    NotFound(String),
    /// Kvoten eller disken räcker inte (507).
    Quota(String),
    /// Något gick fel på servern (500). Texten loggas men skickas inte ut.
    Io(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Invalid(s) | Error::NotFound(s) | Error::Quota(s) | Error::Io(s) => f.write_str(s),
        }
    }
}

fn io_err(ctx: impl std::fmt::Display) -> impl FnOnce(io::Error) -> Error {
    move |e| Error::Io(format!("{ctx}: {e}"))
}

fn invalid<T>(msg: impl Into<String>) -> Result<T, Error> {
    Err(Error::Invalid(msg.into()))
}

/// Dashboard-namn: a–z, 0–9 och `-`, högst 63 tecken, inte först.
pub fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 63
        && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !n.starts_with('-')
}

/// `ÅÅÅÅ-MM-DD-HHMMSS`.
pub fn valid_version(v: &str) -> bool {
    let b = v.as_bytes();
    b.len() == 17
        && b.iter().enumerate().all(|(i, c)| if [4, 7, 10].contains(&i) { *c == b'-' } else { c.is_ascii_digit() })
}

pub fn valid_date(d: &str) -> bool {
    let b = d.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let num = |r: std::ops::Range<usize>| d.get(r).filter(|s| s.bytes().all(|c| c.is_ascii_digit()))?.parse::<u32>().ok();
    matches!((num(0..4), num(5..7), num(8..10)), (Some(_), Some(1..=12), Some(1..=31)))
}

/// Validerar en sökväg ur en uppladdning och gör den kanonisk (`a/b.json`). `None` för roten (`.` / `./`).
/// Varje led: börjar med bokstav eller siffra, sedan bokstäver, siffror, `.`, `_`, `-`. Inga dolda filer, inga
/// `..`, inga absoluta sökvägar, inga bakstreck.
pub fn clean_path(raw: &str, max_depth: usize) -> Result<Option<String>, Error> {
    let mut s = raw;
    while let Some(r) = s.strip_prefix("./") {
        s = r;
    }
    let s = s.trim_end_matches('/');
    if s.is_empty() || s == "." {
        return Ok(None);
    }
    let bad = || Error::Invalid(format!("path not allowed: {:?}", raw.chars().take(120).collect::<String>()));
    if s.len() > 200 || s.starts_with('/') {
        return Err(bad());
    }
    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() > max_depth {
        return Err(bad());
    }
    for p in &parts {
        let ok = !p.is_empty()
            && p.len() <= 100
            && p.as_bytes()[0].is_ascii_alphanumeric()
            && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && !p.contains("..");
        if !ok {
            return Err(bad());
        }
    }
    Ok(Some(parts.join("/")))
}

fn ext(path: &str) -> Option<String> {
    let file = path.rsplit('/').next()?;
    let (_, e) = file.rsplit_once('.')?;
    Some(e.to_ascii_lowercase())
}

/// Hur en uppladdning ska tolkas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Hela dashboarden ersätts.
    Full,
    /// Uppladdade filer läggs ovanpå aktuell version (inga borttag).
    Overlay,
    /// Som Overlay, men bara `data/*` (json, csv, tsv, txt) och `updated` i dashboard.json.
    Data,
}

/// Packar upp tar (eventuellt gzip) till `dir` med alla kontroller. `dir` ska finnas och vara tom.
pub fn unpack(body: &[u8], dir: &Path, kind: Kind, lim: &Limits) -> Result<(), Error> {
    let gz = body.starts_with(&[0x1f, 0x8b]);
    let raw: Box<dyn Read> =
        if gz { Box::new(flate2::read::GzDecoder::new(body)) } else { Box::new(body) };
    // Taket skyddar mot gzip-bomber även i tar-huvudena (pax/GNU-långa namn läses in i minnet).
    let mut ar = tar::Archive::new(raw.take(lim.max_unpacked + 4 * 1024 * 1024));
    let mut w = Writer::new(dir, kind, lim);
    let entries = ar.entries().map_err(|e| Error::Invalid(format!("not a tar archive: {e}")))?;
    for e in entries {
        let mut e = e.map_err(|e| Error::Invalid(format!("broken tar archive: {e}")))?;
        let ty = e.header().entry_type();
        let path = String::from_utf8(e.path_bytes().into_owned())
            .map_err(|_| Error::Invalid("path is not UTF-8".into()))?;
        w.count()?;
        match ty {
            tar::EntryType::XGlobalHeader => continue,
            tar::EntryType::Directory => w.dir(&path)?,
            tar::EntryType::Regular | tar::EntryType::Continuous => {
                let size = e.header().size().map_err(|_| Error::Invalid("broken tar header".into()))?;
                w.file(&path, size, &mut e)?;
            }
            other => return invalid(format!("{path}: only regular files and directories are allowed (type {other:?})")),
        }
    }
    Ok(())
}

/// Skriver filer (sökväg, innehåll) till `dir` med samma kontroller som en uppladdning (för MCP-verktygen).
pub fn write_files(files: &[(String, Vec<u8>)], dir: &Path, kind: Kind, lim: &Limits) -> Result<(), Error> {
    let mut w = Writer::new(dir, kind, lim);
    for (path, data) in files {
        w.count()?;
        w.file(path, data.len() as u64, &mut &data[..])?;
    }
    Ok(())
}

/// Kopierar en lokal katalog till `dir` med samma kontroller som en uppladdning. Dolda filer (`.git` …) hoppas
/// över; symlänkar och specialfiler stoppar publiceringen.
pub fn import_dir(src: &Path, dir: &Path, lim: &Limits) -> Result<Vec<String>, Error> {
    let mut w = Writer::new(dir, Kind::Full, lim);
    let mut skipped = Vec::new();
    fn walk(base: &Path, rel: &str, w: &mut Writer, skipped: &mut Vec<String>) -> Result<(), Error> {
        let here = if rel.is_empty() { base.to_path_buf() } else { base.join(rel) };
        let mut names: Vec<_> = fs::read_dir(&here)
            .map_err(io_err(here.display()))?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<Result<_, _>>()
            .map_err(io_err(here.display()))?;
        names.sort();
        for n in names {
            let n = n.into_string().map_err(|_| Error::Invalid(format!("{rel}: file name is not UTF-8")))?;
            let r = if rel.is_empty() { n.clone() } else { format!("{rel}/{n}") };
            if n.starts_with('.') {
                skipped.push(r);
                continue;
            }
            let p = base.join(&r);
            let m = fs::symlink_metadata(&p).map_err(io_err(p.display()))?;
            w.count()?;
            if m.file_type().is_symlink() {
                return invalid(format!("{r}: symlinks are not allowed"));
            } else if m.is_dir() {
                w.dir(&r)?;
                walk(base, &r, w, skipped)?;
            } else if m.is_file() {
                let mut f = File::open(&p).map_err(io_err(p.display()))?;
                w.file(&r, m.len(), &mut f)?;
            } else {
                return invalid(format!("{r}: only regular files and directories are allowed"));
            }
        }
        Ok(())
    }
    walk(src, "", &mut w, &mut skipped)?;
    Ok(skipped)
}

/// Skriver validerade filer till en ny katalog och håller räkningen.
struct Writer<'a> {
    dir: &'a Path,
    kind: Kind,
    lim: &'a Limits,
    total: u64,
    files: usize,
    entries: usize,
    seen: HashSet<String>,
}

impl<'a> Writer<'a> {
    fn new(dir: &'a Path, kind: Kind, lim: &'a Limits) -> Self {
        Writer { dir, kind, lim, total: 0, files: 0, entries: 0, seen: HashSet::new() }
    }

    fn count(&mut self) -> Result<(), Error> {
        self.entries += 1;
        if self.entries > self.lim.max_files * 2 {
            return invalid("too many entries in the archive");
        }
        Ok(())
    }

    fn mkdirs(&self, rel: &str) -> Result<(), Error> {
        let mut p = self.dir.to_path_buf();
        for c in rel.split('/') {
            p.push(c);
            match fs::symlink_metadata(&p) {
                Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
                Ok(_) => return invalid(format!("{rel}: clashes with a file of the same name")),
                Err(_) => {
                    fs::create_dir(&p).map_err(io_err(p.display()))?;
                    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).map_err(io_err(p.display()))?;
                }
            }
        }
        Ok(())
    }

    fn dir(&mut self, raw: &str) -> Result<(), Error> {
        let Some(rel) = clean_path(raw, self.lim.max_depth)? else { return Ok(()) };
        if self.kind == Kind::Data && rel != "data" && !rel.starts_with("data/") {
            return invalid(format!("{rel}: a data key may only upload files under data/"));
        }
        self.mkdirs(&rel)
    }

    fn file(&mut self, raw: &str, size: u64, r: &mut dyn Read) -> Result<(), Error> {
        let rel = clean_path(raw, self.lim.max_depth)?.ok_or_else(|| Error::Invalid("file without a name".into()))?;
        let e = ext(&rel).unwrap_or_default();
        if !ALLOWED_EXT.contains(&e.as_str()) {
            return invalid(format!("{rel}: file type not allowed (allowed: {})", ALLOWED_EXT.join(", ")));
        }
        if self.kind == Kind::Data
            && rel != "dashboard.json"
            && !(rel.starts_with("data/") && DATA_EXT.contains(&e.as_str()))
        {
            return invalid(format!("{rel}: a data key may only upload data/*.{{{}}} and dashboard.json", DATA_EXT.join(",")));
        }
        if !self.seen.insert(rel.to_ascii_lowercase()) {
            return invalid(format!("{rel}: appears twice"));
        }
        self.files += 1;
        if self.files > self.lim.max_files {
            return invalid(format!("more than {} files", self.lim.max_files));
        }
        if size > self.lim.max_file {
            return invalid(format!("{rel}: larger than {} bytes", self.lim.max_file));
        }
        self.total += size;
        if self.total > self.lim.max_unpacked {
            return invalid(format!("larger than {} bytes unpacked", self.lim.max_unpacked));
        }
        if let Some((parent, _)) = rel.rsplit_once('/') {
            self.mkdirs(parent)?;
        }
        let p = self.dir.join(&rel);
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&p)
            .map_err(|e| Error::Invalid(format!("{rel}: {e}")))?;
        let n = io::copy(&mut r.take(size), &mut f).map_err(|e| Error::Invalid(format!("{rel}: {e}")))?;
        if n != size {
            return invalid(format!("{rel}: truncated"));
        }
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).map_err(io_err(p.display()))?;
        Ok(())
    }
}

/// Alla vanliga filer under `dir`, sorterade, som (relativ sökväg, absolut sökväg). Symlänkar och specialfiler
/// är fel (de ska aldrig finnas i en version).
pub fn walk_files(dir: &Path) -> Result<Vec<(String, PathBuf)>, Error> {
    let mut out = Vec::new();
    let mut stack = vec![String::new()];
    while let Some(rel) = stack.pop() {
        let here = if rel.is_empty() { dir.to_path_buf() } else { dir.join(&rel) };
        for e in fs::read_dir(&here).map_err(io_err(here.display()))? {
            let e = e.map_err(io_err(here.display()))?;
            let n = e.file_name().into_string().map_err(|_| Error::Io("file name is not UTF-8".into()))?;
            let r = if rel.is_empty() { n } else { format!("{rel}/{n}") };
            let m = fs::symlink_metadata(e.path()).map_err(io_err(r.clone()))?;
            if m.file_type().is_symlink() {
                return Err(Error::Io(format!("{r}: unexpected symlink")));
            } else if m.is_dir() {
                stack.push(r);
            } else if m.is_file() {
                out.push((r, e.path()));
            } else {
                return Err(Error::Io(format!("{r}: unexpected special file")));
            }
        }
    }
    out.sort();
    Ok(out)
}

fn sha256_file(p: &Path) -> Result<String, Error> {
    let mut f = File::open(p).map_err(io_err(p.display()))?;
    let mut h = Sha256::new();
    io::copy(&mut f, &mut h).map_err(io_err(p.display()))?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Kontrollerar dashboard.json och returnerar objektet.
pub fn check_manifest(bytes: &[u8], name: &str) -> Result<Map<String, Value>, Error> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| Error::Invalid(format!("dashboard.json: {e}")))?;
    let Value::Object(m) = v else { return invalid("dashboard.json must be a JSON object") };
    for k in m.keys() {
        if !MANIFEST_KEYS.contains(&k.as_str()) && !k.starts_with("x-") {
            return invalid(format!("dashboard.json: unknown field {k:?} (allowed: {}, x-…)", MANIFEST_KEYS.join(", ")));
        }
    }
    let s = |k: &str| m.get(k).and_then(Value::as_str);
    if s("id") != Some(name) {
        return invalid(format!("dashboard.json: id must be {name:?} (the dashboard's name)"));
    }
    match s("title") {
        Some(t) if !t.trim().is_empty() && t.chars().count() <= 120 => {}
        _ => return invalid("dashboard.json: title must be text, 1–120 characters"),
    }
    match s("description") {
        Some(t) if t.chars().count() <= 500 => {}
        _ => return invalid("dashboard.json: description must be text, at most 500 characters"),
    }
    if !s("updated").is_some_and(valid_date) {
        return invalid("dashboard.json: updated must be YYYY-MM-DD");
    }
    if let Some(v) = m.get("source")
        && !v.as_str().is_some_and(|t| t.chars().count() <= 300) {
            return invalid("dashboard.json: source must be text, at most 300 characters");
        }
    if let Some(v) = m.get("tags") {
        let ok = v.as_array().is_some_and(|a| {
            a.len() <= 10 && a.iter().all(|t| t.as_str().is_some_and(|t| valid_name(t) && t.len() <= 30))
        });
        if !ok {
            return invalid("dashboard.json: tags must be at most 10 names (a-z, 0-9, -)");
        }
    }
    Ok(m)
}

/// Kontrollerar en uppackad version: index.html och dashboard.json finns, manifestet är giltigt och all JSON går
/// att tolka. Returnerar manifestet, antal filer, storlek och trädets hash.
pub fn validate(dir: &Path, name: &str) -> Result<(Map<String, Value>, usize, u64, String), Error> {
    let files = walk_files(dir)?;
    if !dir.join("index.html").is_file() {
        return invalid("index.html is missing");
    }
    let manifest = fs::read(dir.join("dashboard.json")).map_err(|_| Error::Invalid("dashboard.json is missing".into()))?;
    let m = check_manifest(&manifest, name)?;
    let mut tree = Sha256::new();
    let mut bytes = 0;
    for (rel, p) in &files {
        bytes += fs::symlink_metadata(p).map_err(io_err(rel))?.len();
        if ext(rel).as_deref() == Some("json") {
            let b = fs::read(p).map_err(io_err(rel))?;
            serde_json::from_slice::<serde::de::IgnoredAny>(&b)
                .map_err(|e| Error::Invalid(format!("{rel}: invalid JSON: {e}")))?;
        }
        tree.update(rel.as_bytes());
        tree.update(b"\0");
        tree.update(sha256_file(p)?.as_bytes());
        tree.update(b"\n");
    }
    let tree = tree.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok((m, files.len(), bytes, tree))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Version {
    pub id: String,
    /// När versionen publicerades (UTC).
    pub published: String,
    /// `updated` ur versionens dashboard.json.
    pub updated: String,
    pub title: String,
    /// Nyckelns namn, `local` eller `migrering`.
    pub by: String,
    /// Nyckelns id (inte hemligt).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub files: usize,
    pub bytes: u64,
    /// SHA-256 över filnamn och innehåll.
    pub tree: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Index {
    pub id: String,
    pub current: Option<String>,
    /// Nyast först.
    pub versions: Vec<Version>,
}

/// Vem som publicerar och hur.
#[derive(Clone, Debug)]
pub struct Publish {
    pub kind: Kind,
    pub dry_run: bool,
    pub by: String,
    pub key: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Outcome {
    pub version: String,
    pub unchanged: bool,
    pub dry_run: bool,
    pub files: usize,
    pub bytes: u64,
    pub pruned: Vec<String>,
}

pub fn valid_note(n: &str) -> bool {
    n.chars().count() <= 200 && !n.chars().any(char::is_control)
}

/// Versionslagret i en katalog.
pub struct Store {
    pub root: PathBuf,
    pub lim: Limits,
}

/// Lås som hålls under hela publiceringen (även mellan processer).
pub struct Lock(#[allow(dead_code)] File);

impl Store {
    pub fn new(root: impl Into<PathBuf>, lim: Limits) -> Self {
        Store { root: root.into(), lim }
    }

    fn meta(&self) -> PathBuf {
        self.root.join("_versions")
    }
    fn index_path(&self, name: &str) -> PathBuf {
        self.meta().join(format!("{name}.json"))
    }
    fn link(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
    pub fn version_dir(&self, name: &str, id: &str) -> PathBuf {
        debug_assert!(valid_name(name) && valid_version(id));
        self.root.join(format!("{name}@{id}"))
    }

    pub fn lock(&self) -> Result<Lock, Error> {
        fs::create_dir_all(self.meta()).map_err(io_err(self.meta().display()))?;
        let _ = fs::set_permissions(self.meta(), fs::Permissions::from_mode(0o755));
        let p = self.meta().join(".lock");
        let f = fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(&p).map_err(io_err(p.display()))?;
        f.lock().map_err(io_err(p.display()))?;
        Ok(Lock(f))
    }

    pub fn index(&self, name: &str) -> Result<Index, Error> {
        if !valid_name(name) {
            return Err(Error::NotFound(format!("{name}: no such dashboard")));
        }
        match fs::read(self.index_path(name)) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| Error::Io(format!("{name}.json: {e}"))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Index { id: name.into(), ..Index::default() }),
            Err(e) => Err(Error::Io(format!("{name}.json: {e}"))),
        }
    }

    fn write_atomic(&self, path: &Path, data: &[u8]) -> Result<(), Error> {
        let tmp = path.with_extension("tmp");
        let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o644).open(&tmp).map_err(io_err(tmp.display()))?;
        f.write_all(data).map_err(io_err(tmp.display()))?;
        f.sync_all().map_err(io_err(tmp.display()))?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644)).map_err(io_err(tmp.display()))?;
        fs::rename(&tmp, path).map_err(io_err(path.display()))
    }

    fn save_index(&self, ix: &Index) -> Result<(), Error> {
        let mut b = serde_json::to_vec_pretty(ix).map_err(|e| Error::Io(e.to_string()))?;
        b.push(b'\n');
        self.write_atomic(&self.index_path(&ix.id), &b)
    }

    /// Byter pekaren `<namn>` atomiskt till en version.
    fn point(&self, name: &str, id: &str) -> Result<(), Error> {
        let tmp = self.meta().join(format!(".link-{name}"));
        let _ = fs::remove_file(&tmp);
        symlink(format!("{name}@{id}"), &tmp).map_err(io_err(tmp.display()))?;
        fs::rename(&tmp, self.link(name)).map_err(io_err(self.link(name).display()))
    }

    /// Den version pekaren visar på, om den är en version i lagret.
    pub fn current(&self, name: &str) -> Option<String> {
        let t = fs::read_link(self.link(name)).ok()?;
        let t = t.to_str()?;
        let id = t.strip_prefix(name)?.strip_prefix('@')?;
        valid_version(id).then(|| id.to_string())
    }

    /// Gör om en äldre publicering (en vanlig katalog `<namn>/`) till första versionen. Anropas med låset.
    fn migrate_locked(&self, name: &str, now: i64) -> Result<Option<String>, Error> {
        let link = self.link(name);
        let Ok(m) = fs::symlink_metadata(&link) else { return Ok(None) };
        if m.file_type().is_symlink() || !m.is_dir() {
            return Ok(None);
        }
        let (manifest, files, bytes, tree) = validate(&link, name)?;
        let id = self.free_id(name, now);
        let dir = self.version_dir(name, &id);
        fs::rename(&link, &dir).map_err(io_err(dir.display()))?;
        self.point(name, &id)?;
        let mut ix = self.index(name)?;
        ix.versions.insert(0, Version {
            id: id.clone(),
            published: crate::iso(now),
            updated: manifest.get("updated").and_then(Value::as_str).unwrap_or("").into(),
            title: manifest.get("title").and_then(Value::as_str).unwrap_or("").into(),
            by: "migrering".into(),
            key: None,
            files,
            bytes,
            tree,
            note: Some("Content from before versioning".into()),
            pinned: false,
        });
        ix.current = Some(id.clone());
        self.save_index(&ix)?;
        Ok(Some(id))
    }

    /// Migrerar alla äldre publiceringar. Returnerar (namn, version).
    pub fn migrate_all(&self, now: i64) -> Result<Vec<(String, String)>, Error> {
        let _l = self.lock()?;
        let mut out = Vec::new();
        for name in self.names()? {
            if let Some(id) = self.migrate_locked(&name, now)? {
                out.push((name, id));
            }
        }
        self.regen_list()?;
        Ok(out)
    }

    fn free_id(&self, name: &str, now: i64) -> String {
        let mut t = now;
        loop {
            let id = crate::version_id(t);
            if !self.version_dir(name, &id).exists() {
                return id;
            }
            t += 1;
        }
    }

    /// Ny tom arbetskatalog i lagret (samma filsystem).
    pub fn staging(&self, name: &str) -> Result<PathBuf, Error> {
        fs::create_dir_all(self.meta()).map_err(io_err(self.meta().display()))?;
        let mut r = [0u8; 8];
        getrandom::getrandom(&mut r).map_err(|e| Error::Io(e.to_string()))?;
        let p = self.meta().join(format!(".staging-{name}-{}", r.iter().map(|b| format!("{b:02x}")).collect::<String>()));
        fs::create_dir(&p).map_err(io_err(p.display()))?;
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).map_err(io_err(p.display()))?;
        Ok(p)
    }

    /// Publicerar en uppladdning (tar/tar.gz).
    pub fn publish_upload(&self, name: &str, body: &[u8], how: &Publish, now: i64) -> Result<Outcome, Error> {
        self.publish_with(name, how, now, |dir| unpack(body, dir, how.kind, &self.lim))
    }

    /// Publicerar filer i minnet (sökväg, innehåll).
    pub fn publish_files(&self, name: &str, files: &[(String, Vec<u8>)], how: &Publish, now: i64) -> Result<Outcome, Error> {
        self.publish_with(name, how, now, |dir| write_files(files, dir, how.kind, &self.lim))
    }

    /// Publicerar en lokal katalog. Returnerar även överhoppade dolda filer.
    pub fn publish_dir(&self, name: &str, src: &Path, how: &Publish, now: i64) -> Result<(Outcome, Vec<String>), Error> {
        let mut skipped = Vec::new();
        let o = self.publish_with(name, how, now, |dir| {
            skipped = import_dir(src, dir, &self.lim)?;
            Ok(())
        })?;
        Ok((o, skipped))
    }

    fn publish_with(
        &self,
        name: &str,
        how: &Publish,
        now: i64,
        fill: impl FnOnce(&Path) -> Result<(), Error>,
    ) -> Result<Outcome, Error> {
        if !valid_name(name) {
            return invalid("the name may only contain a-z, 0-9 and -");
        }
        if how.note.as_deref().is_some_and(|n| !valid_note(n)) {
            return invalid("the note may be at most 200 characters, without control characters");
        }
        let _l = self.lock()?;
        self.migrate_locked(name, now)?;
        let stage = self.staging(name)?;
        let r = self.publish_staged(name, &stage, how, now, fill);
        if stage.exists() {
            let _ = fs::remove_dir_all(&stage);
        }
        r
    }

    fn publish_staged(
        &self,
        name: &str,
        stage: &Path,
        how: &Publish,
        now: i64,
        fill: impl FnOnce(&Path) -> Result<(), Error>,
    ) -> Result<Outcome, Error> {
        fill(stage)?;
        let cur = self.current(name);
        if how.kind != Kind::Full {
            let cur = cur.as_deref().ok_or_else(|| {
                Error::NotFound(format!("{name} does not exist yet; the first publish must be complete (full key)"))
            })?;
            self.overlay(name, cur, stage, how.kind == Kind::Data, now)?;
        }
        if let Some(c) = &cur {
            self.dedupe(&self.version_dir(name, c), stage)?;
        }
        let (manifest, files, bytes, tree) = validate(stage, name)?;
        let mut ix = self.index(name)?;
        if let Some(cv) = ix.versions.iter().find(|v| Some(&v.id) == cur.as_ref())
            && cv.tree == tree {
                return Ok(Outcome { version: cv.id.clone(), unchanged: true, dry_run: how.dry_run, files, bytes, pruned: vec![] });
            }
        let id = self.free_id(name, now);
        if how.dry_run {
            return Ok(Outcome { version: id, unchanged: false, dry_run: true, files, bytes, pruned: vec![] });
        }
        // Gallra först, så att kvoten räknas på det som blir kvar.
        let mut pruned = self.prune_locked(name, &mut ix, 1)?;
        self.check_quota(name, stage)?;
        let dir = self.version_dir(name, &id);
        fs::rename(stage, &dir).map_err(io_err(dir.display()))?;
        ix.id = name.into();
        ix.versions.insert(0, Version {
            id: id.clone(),
            published: crate::iso(now),
            updated: manifest.get("updated").and_then(Value::as_str).unwrap_or("").into(),
            title: manifest.get("title").and_then(Value::as_str).unwrap_or("").into(),
            by: how.by.clone(),
            key: how.key.clone(),
            files,
            bytes,
            tree,
            note: how.note.clone().filter(|n| !n.is_empty()),
            pinned: false,
        });
        ix.current = Some(id.clone());
        self.save_index(&ix)?;
        self.point(name, &id)?;
        pruned.extend(self.prune_locked(name, &mut ix, 0)?);
        self.regen_list()?;
        Ok(Outcome { version: id, unchanged: false, dry_run: false, files, bytes, pruned })
    }

    /// Lägger in aktuell versions filer som inte laddats upp. För Data ersätts dashboard.json av den aktuella med
    /// bara `updated` ändrat (från uppladdningen, annars dagens datum).
    fn overlay(&self, name: &str, cur: &str, stage: &Path, data_only: bool, now: i64) -> Result<(), Error> {
        let from = self.version_dir(name, cur);
        for (rel, p) in walk_files(&from)? {
            let dst = stage.join(&rel);
            if rel == "dashboard.json" && data_only {
                let mut m = check_manifest(&fs::read(&p).map_err(io_err(&rel))?, name)?;
                let updated = match fs::read(&dst) {
                    Ok(b) => {
                        let v: Value = serde_json::from_slice(&b).map_err(|e| Error::Invalid(format!("dashboard.json: {e}")))?;
                        let u = v.get("updated").and_then(Value::as_str).unwrap_or("").to_string();
                        if !valid_date(&u) {
                            return invalid("dashboard.json: updated must be YYYY-MM-DD");
                        }
                        fs::remove_file(&dst).map_err(io_err(&rel))?;
                        u
                    }
                    Err(_) => crate::date(now),
                };
                m.insert("updated".into(), Value::String(updated));
                let mut b = serde_json::to_vec_pretty(&Value::Object(m)).map_err(|e| Error::Io(e.to_string()))?;
                b.push(b'\n');
                let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o644).open(&dst).map_err(io_err(&rel))?;
                f.write_all(&b).map_err(io_err(&rel))?;
                continue;
            }
            if fs::symlink_metadata(&dst).is_ok() {
                continue;
            }
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(io_err(parent.display()))?;
            }
            fs::hard_link(&p, &dst).map_err(io_err(&rel))?;
        }
        Ok(())
    }

    /// Ersätter filer som är identiska med föregående version med hårda länkar (sparar disk). Versionerna ändras
    /// aldrig på plats, så delade inoder är ofarliga.
    fn dedupe(&self, prev: &Path, stage: &Path) -> Result<(), Error> {
        for (rel, p) in walk_files(stage)? {
            let old = prev.join(&rel);
            let (Ok(a), Ok(b)) = (fs::symlink_metadata(&p), fs::symlink_metadata(&old)) else { continue };
            if !b.is_file() || b.file_type().is_symlink() || a.ino() == b.ino() || a.len() != b.len() {
                continue;
            }
            if sha256_file(&p)? == sha256_file(&old)? {
                let tmp = p.with_file_name(".dedupe.tmp");
                let _ = fs::remove_file(&tmp);
                fs::hard_link(&old, &tmp).map_err(io_err(&rel))?;
                fs::rename(&tmp, &p).map_err(io_err(&rel))?;
            }
        }
        Ok(())
    }

    /// Diskanvändning för filerna under katalogerna; hårda länkar räknas en gång.
    fn usage(dirs: &[PathBuf]) -> Result<u64, Error> {
        let mut seen = HashSet::new();
        let mut total = 0;
        for d in dirs {
            for (_, p) in walk_files(d)? {
                let m = fs::symlink_metadata(&p).map_err(io_err(p.display()))?;
                if seen.insert((m.dev(), m.ino())) {
                    total += m.len();
                }
            }
        }
        Ok(total)
    }

    fn version_dirs(&self, name: Option<&str>) -> Result<Vec<PathBuf>, Error> {
        let mut out = Vec::new();
        for e in fs::read_dir(&self.root).map_err(io_err(self.root.display()))? {
            let e = e.map_err(io_err(self.root.display()))?;
            let n = e.file_name().to_string_lossy().into_owned();
            if let Some((a, b)) = n.split_once('@')
                && valid_name(a) && valid_version(b) && name.is_none_or(|x| x == a) {
                    out.push(e.path());
                }
        }
        Ok(out)
    }

    fn check_quota(&self, name: &str, stage: &Path) -> Result<(), Error> {
        let mut mine = self.version_dirs(Some(name))?;
        mine.push(stage.to_path_buf());
        let d = Self::usage(&mine)?;
        if d > self.lim.max_dashboard_bytes {
            return Err(Error::Quota(format!("{name}: over the quota of {} bytes (all versions)", self.lim.max_dashboard_bytes)));
        }
        let mut all = self.version_dirs(None)?;
        all.push(stage.to_path_buf());
        if Self::usage(&all)? > self.lim.max_total_bytes {
            return Err(Error::Quota(format!("over the total quota of {} bytes", self.lim.max_total_bytes)));
        }
        if free_bytes(&self.root)? < self.lim.min_free_bytes {
            return Err(Error::Quota("not enough free disk space on the server".into()));
        }
        Ok(())
    }

    /// Gallrar bort versioner utöver `keep` (aktuell och fästa sparas alltid), och därefter de äldsta tills
    /// dashboarden ryms i kvoten. `reserve` = antal platser som ska lämnas för en version som är på väg in.
    fn prune_locked(&self, name: &str, ix: &mut Index, reserve: usize) -> Result<Vec<String>, Error> {
        // Poster vars katalog saknas tas bort ur listan.
        ix.versions.retain(|v| self.version_dir(name, &v.id).is_dir());
        let keep = self.lim.keep.saturating_sub(reserve).max(1);
        let cur = ix.current.clone();
        let mut removed = Vec::new();
        let mut kept = 0;
        let mut drop_ids = Vec::new();
        for v in &ix.versions {
            if v.pinned {
                continue;
            }
            kept += 1;
            if kept > keep && Some(&v.id) != cur.as_ref() {
                drop_ids.push(v.id.clone());
            }
        }
        // Kvot per dashboard: ta bort äldsta (ej aktuell/fäst) tills det ryms.
        loop {
            let dirs: Vec<PathBuf> = ix
                .versions
                .iter()
                .filter(|v| !drop_ids.contains(&v.id))
                .map(|v| self.version_dir(name, &v.id))
                .collect();
            if Self::usage(&dirs)? <= self.lim.max_dashboard_bytes {
                break;
            }
            let victim = ix
                .versions
                .iter()
                .rev()
                .find(|v| Some(&v.id) != cur.as_ref() && !v.pinned && !drop_ids.contains(&v.id))
                .map(|v| v.id.clone());
            match victim {
                Some(id) => drop_ids.push(id),
                None => break,
            }
        }
        for id in drop_ids {
            let d = self.version_dir(name, &id);
            fs::remove_dir_all(&d).map_err(io_err(d.display()))?;
            removed.push(id);
        }
        if !removed.is_empty() {
            ix.versions.retain(|v| !removed.contains(&v.id));
            self.save_index(ix)?;
        }
        Ok(removed)
    }

    pub fn prune(&self, name: &str) -> Result<Vec<String>, Error> {
        let _l = self.lock()?;
        let mut ix = self.index(name)?;
        self.prune_locked(name, &mut ix, 0)
    }

    /// Byter aktuell version (rollback/framåt) till en befintlig version.
    pub fn set_current(&self, name: &str, id: &str) -> Result<(), Error> {
        if !valid_name(name) || !valid_version(id) {
            return Err(Error::NotFound("unknown version".into()));
        }
        let _l = self.lock()?;
        let mut ix = self.index(name)?;
        if !ix.versions.iter().any(|v| v.id == id) || !self.version_dir(name, id).is_dir() {
            return Err(Error::NotFound(format!("{name}@{id} does not exist")));
        }
        ix.current = Some(id.into());
        self.save_index(&ix)?;
        self.point(name, id)?;
        self.regen_list()
    }

    pub fn set_pinned(&self, name: &str, id: &str, pinned: bool) -> Result<(), Error> {
        let _l = self.lock()?;
        let mut ix = self.index(name)?;
        let v = ix.versions.iter_mut().find(|v| v.id == id).ok_or_else(|| Error::NotFound(format!("{name}@{id} does not exist")))?;
        v.pinned = pinned;
        self.save_index(&ix)
    }

    /// Katalogen för en version (`current` = aktuell).
    pub fn resolve(&self, name: &str, id: &str) -> Result<PathBuf, Error> {
        if !valid_name(name) {
            return Err(Error::NotFound("unknown dashboard".into()));
        }
        let id = if id == "current" { self.current(name).ok_or_else(|| Error::NotFound(format!("{name} does not exist")))? } else { id.to_string() };
        if !valid_version(&id) {
            return Err(Error::NotFound("unknown version".into()));
        }
        let d = self.version_dir(name, &id);
        if !d.is_dir() {
            return Err(Error::NotFound(format!("{name}@{id} does not exist")));
        }
        Ok(d)
    }

    /// En version som tar.gz.
    pub fn archive(&self, name: &str, id: &str) -> Result<Vec<u8>, Error> {
        let dir = self.resolve(name, id)?;
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut b = tar::Builder::new(gz);
        for (rel, p) in walk_files(&dir)? {
            let data = fs::read(&p).map_err(io_err(&rel))?;
            let mut h = tar::Header::new_ustar();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_mtime(0);
            h.set_entry_type(tar::EntryType::Regular);
            b.append_data(&mut h, &rel, &data[..]).map_err(io_err(&rel))?;
        }
        b.into_inner().and_then(|g| g.finish()).map_err(io_err("tar"))
    }

    /// Namnen på alla dashboards (pekare och äldre, ej migrerade kataloger).
    pub fn names(&self) -> Result<Vec<String>, Error> {
        let mut out = Vec::new();
        for e in fs::read_dir(&self.root).map_err(io_err(self.root.display()))? {
            let e = e.map_err(io_err(self.root.display()))?;
            let n = e.file_name().to_string_lossy().into_owned();
            if valid_name(&n) && self.root.join(&n).join("dashboard.json").is_file() {
                out.push(n);
            }
        }
        out.sort();
        Ok(out)
    }

    /// Bygger om dashboards.json (listan på startsidan) från aktuella versioner.
    pub fn regen_list(&self) -> Result<(), Error> {
        let mut items = Vec::new();
        for n in self.names()? {
            let p = self.root.join(&n).join("dashboard.json");
            let Ok(m) = fs::read(&p).map_err(|_| ()).and_then(|b| check_manifest(&b, &n).map_err(|_| ())) else {
                continue;
            };
            let mut o = BTreeMap::new();
            for k in ["id", "title", "description", "updated"] {
                if let Some(v) = m.get(k) {
                    o.insert(k.to_string(), v.clone());
                }
            }
            if let Ok(ix) = self.index(&n) {
                o.insert("versions".into(), Value::from(ix.versions.len()));
                if let Some(v) = ix.versions.iter().find(|v| Some(&v.id) == ix.current.as_ref()) {
                    o.insert("published".into(), Value::from(v.published.clone()));
                }
            }
            items.push(o);
        }
        let mut b = serde_json::to_vec_pretty(&items).map_err(|e| Error::Io(e.to_string()))?;
        b.push(b'\n');
        self.write_atomic(&self.root.join("dashboards.json"), &b)
    }
}

/// Ledigt utrymme (för vanliga användare) på filsystemet där `p` ligger.
pub fn free_bytes(p: &Path) -> Result<u64, Error> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(|_| Error::Io("path contains NUL".into()))?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c är en giltig C-sträng och s en giltig utdatabuffert.
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return Err(Error::Io(format!("statvfs: {}", io::Error::last_os_error())));
    }
    Ok(s.f_bavail as u64 * s.f_frsize as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn tmp() -> Tmp {
        let mut r = [0u8; 6];
        getrandom::getrandom(&mut r).unwrap();
        let p = std::env::temp_dir().join(format!("dashpost-store-test-{}", r.iter().map(|b| format!("{b:02x}")).collect::<String>()));
        fs::create_dir(&p).unwrap();
        Tmp(p)
    }
    fn lim() -> Limits {
        Limits { min_free_bytes: 0, keep: 3, ..Limits::default() }
    }
    fn manifest(name: &str, updated: &str) -> String {
        format!(r#"{{"id":"{name}","title":"T","description":"D","updated":"{updated}"}}"#)
    }

    enum E<'a> {
        F(&'a str, &'a [u8]),
        D(&'a str),
        Link(&'a str, &'a str),
        Hard(&'a str, &'a str),
        Fifo(&'a str),
        Raw(&'a str, &'a [u8]),
    }

    /// Bygger ett tar-arkiv med råa sökvägar (även sådana som tar-craten själv vägrar skriva).
    fn tar_of(entries: &[E]) -> Vec<u8> {
        let mut out = Vec::new();
        for e in entries {
            let (path, ty, data, link): (&str, u8, &[u8], &str) = match e {
                E::F(p, d) | E::Raw(p, d) => (p, b'0', d, ""),
                E::D(p) => (p, b'5', b"", ""),
                E::Link(p, t) => (p, b'2', b"", t),
                E::Hard(p, t) => (p, b'1', b"", t),
                E::Fifo(p) => (p, b'6', b"", ""),
            };
            let mut h = [0u8; 512];
            h[..path.len()].copy_from_slice(path.as_bytes());
            h[100..107].copy_from_slice(b"0000644");
            h[108..115].copy_from_slice(b"0000000");
            h[116..123].copy_from_slice(b"0000000");
            h[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
            h[136..147].copy_from_slice(b"00000000000");
            h[156] = ty;
            h[157..157 + link.len()].copy_from_slice(link.as_bytes());
            h[257..263].copy_from_slice(b"ustar\0");
            h[263..265].copy_from_slice(b"00");
            h[148..156].copy_from_slice(b"        ");
            let sum: u32 = h.iter().map(|&b| b as u32).sum();
            h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
            out.extend_from_slice(&h);
            out.extend_from_slice(data);
            out.resize(out.len().div_ceil(512) * 512, 0);
        }
        out.extend_from_slice(&[0u8; 1024]);
        out
    }

    fn site<'a>(name: &str, extra: Vec<E<'a>>) -> Vec<u8> {
        let m: &'static str = Box::leak(manifest(name, "2026-12-12").into_boxed_str());
        let mut v = vec![E::D("./"), E::F("./index.html", b"<h1>x</h1>"), E::F("./dashboard.json", m.as_bytes()), E::D("./data/")];
        v.extend(extra);
        tar_of(&v)
    }

    fn full(by: &str) -> Publish {
        Publish { kind: Kind::Full, dry_run: false, by: by.into(), key: None, note: None }
    }

    #[test]
    fn names_and_paths() {
        assert!(valid_name("sales") && valid_name("a-1") && !valid_name("-a") && !valid_name("A") && !valid_name("a@b"));
        assert!(!valid_name("_shared") && !valid_name("") && !valid_name(".."));
        assert!(valid_version("2026-12-12-134400") && !valid_version("2026-12-12") && !valid_version("../../etc/pas"));
        assert!(valid_date("2026-12-12") && !valid_date("2026-13-01") && !valid_date("2026-1-01"));
        assert_eq!(clean_path("./data/a.json", 6).unwrap().as_deref(), Some("data/a.json"));
        assert_eq!(clean_path("./", 6).unwrap(), None);
        for bad in ["../x", "a/../../x", "/etc/passwd", ".git/config", "a/.hidden", "a\\b", "a//b", "a/./b", "a b", "a/..", "x\0y", "ä.json"] {
            assert!(clean_path(bad, 6).is_err(), "{bad:?} ska nekas");
        }
        assert!(clean_path("a/b/c/d/e/f/g", 6).is_err(), "för djup");
    }

    #[test]
    fn manifest_rules() {
        assert!(check_manifest(manifest("x", "2026-12-12").as_bytes(), "x").is_ok());
        assert!(check_manifest(manifest("y", "2026-12-12").as_bytes(), "x").is_err(), "fel id");
        assert!(check_manifest(manifest("x", "12 dec").as_bytes(), "x").is_err());
        assert!(check_manifest(br#"{"id":"x","title":"","description":"","updated":"2026-12-12"}"#, "x").is_err());
        assert!(check_manifest(br#"{"id":"x","title":"T","description":"","updated":"2026-12-12","evil":1}"#, "x").is_err());
        assert!(check_manifest(br#"{"id":"x","title":"T","description":"","updated":"2026-12-12","x-egen":1,"tags":["a"]}"#, "x").is_ok());
        assert!(check_manifest(b"[1]", "x").is_err());
    }

    #[test]
    fn traversal_and_special_files_rejected() {
        let t = tmp();
        let root = t.0.join("dashboard");
        fs::create_dir(&root).unwrap();
        let s = Store::new(&root, lim());
        let bad: Vec<(&str, Vec<u8>)> = vec![
            ("traversal", site("a", vec![E::Raw("../utanfor.html", b"x")])),
            ("absolut", site("a", vec![E::Raw("/tmp/x.html", b"x")])),
            ("djup traversal", site("a", vec![E::Raw("data/../../../x.json", b"{}")])),
            ("symlänk", site("a", vec![E::Link("data/l.json", "/etc/passwd")])),
            ("hård länk", site("a", vec![E::Hard("data/h.json", "/etc/passwd")])),
            ("fifo", site("a", vec![E::Fifo("data/f.json")])),
            ("dold fil", site("a", vec![E::F(".htaccess", b"x")])),
            ("fel ändelse", site("a", vec![E::F("x.php", b"<?php")])),
            ("ingen ändelse", site("a", vec![E::F("data/x", b"x")])),
            ("trasig json", site("a", vec![E::F("data/x.json", b"{")])),
            ("dubblett", site("a", vec![E::F("data/x.json", b"1"), E::F("data/X.json", b"2")])),
        ];
        for (what, body) in bad {
            let r = s.publish_upload("a", &body, &full("t"), 1_000_000);
            assert!(matches!(r, Err(Error::Invalid(_))), "{what}: {r:?}");
        }
        assert!(!t.0.join("utanfor.html").exists());
        assert!(s.current("a").is_none());
        // Inget skräp kvar i arbetskatalogen.
        let left: Vec<_> = fs::read_dir(root.join("_versions")).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        assert!(left.iter().all(|n| n == ".lock"), "{left:?}");
        // Fel namn på dashboarden.
        assert!(s.publish_upload("../x", &site("a", vec![]), &full("t"), 1).is_err());
        assert!(s.publish_upload("_shared", &site("a", vec![]), &full("t"), 1).is_err());
        // Saknad index.html.
        let m = manifest("a", "2026-12-12");
        assert!(s.publish_upload("a", &tar_of(&[E::F("dashboard.json", m.as_bytes())]), &full("t"), 1).is_err());
    }

    #[test]
    fn limits() {
        let t = tmp();
        let s = Store::new(&t.0, Limits { max_file: 10, max_unpacked: 30, max_files: 4, ..lim() });
        assert!(s.publish_upload("a", &site("a", vec![E::F("data/big.json", b"[1,2,3,4,5,6,7,8,9]")]), &full("t"), 1).is_err());
        let many = site("a", vec![E::F("data/1.json", b"1"), E::F("data/2.json", b"2"), E::F("data/3.json", b"3")]);
        assert!(s.publish_upload("a", &many, &full("t"), 1).is_err());
        // gzip-bomb: ett pax-huvud som påstår 100 MB, packat till några kB.
        let mut h = [0u8; 512];
        h[..4].copy_from_slice(b"pax0");
        h[100..107].copy_from_slice(b"0000644");
        h[124..135].copy_from_slice(format!("{:011o}", 100u64 * 1024 * 1024).as_bytes());
        h[156] = b'x';
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|&b| b as u32).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        gz.write_all(&h).unwrap();
        let big = vec![b'a'; 1024 * 1024];
        for _ in 0..100 {
            gz.write_all(&big).unwrap();
        }
        let bomb = gz.finish().unwrap();
        assert!(bomb.len() < 1024 * 1024);
        assert!(s.publish_upload("a", &bomb, &full("t"), 1).is_err());
    }

    #[test]
    fn versions_rollback_prune_and_overlay() {
        let t = tmp();
        let s = Store::new(&t.0, lim());
        let t0 = 1_765_547_040;
        // Äldre publicering (vanlig katalog) migreras.
        fs::create_dir_all(t.0.join("a/data")).unwrap();
        fs::write(t.0.join("a/index.html"), "gammal").unwrap();
        fs::write(t.0.join("a/dashboard.json"), manifest("a", "2026-12-01")).unwrap();
        let m = s.migrate_all(t0).unwrap();
        assert_eq!(m, vec![("a".to_string(), "2025-12-12-134400".to_string())]);
        assert!(fs::symlink_metadata(t.0.join("a")).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(t.0.join("a/index.html")).unwrap(), "gammal");

        let o = s.publish_upload("a", &site("a", vec![E::F("data/x.json", b"[1]"), E::F("lib.js", b"//x")]), &full("t"), t0 + 10).unwrap();
        assert!(!o.unchanged);
        let v1 = o.version.clone();
        assert_eq!(s.current("a").as_deref(), Some(v1.as_str()));
        // Samma innehåll igen ger ingen ny version.
        let again = s.publish_upload("a", &site("a", vec![E::F("data/x.json", b"[1]"), E::F("lib.js", b"//x")]), &full("t"), t0 + 20).unwrap();
        assert!(again.unchanged);
        assert_eq!(again.version, v1);
        // Torrkörning ändrar inget.
        let dry = s.publish_upload("a", &site("a", vec![E::F("data/x.json", b"[2]")]), &Publish { dry_run: true, ..full("t") }, t0 + 25).unwrap();
        assert!(dry.dry_run);
        assert_eq!(s.current("a").as_deref(), Some(v1.as_str()));

        // Datanyckel: bara data/, resten (och lib.js) följer med, updated byts.
        let data = tar_of(&[E::F("data/x.json", b"[2]"), E::F("dashboard.json", manifest("a", "2026-12-24").as_bytes())]);
        let o2 = s.publish_upload("a", &data, &Publish { kind: Kind::Data, ..full("rutin") }, t0 + 30).unwrap();
        let cur = s.resolve("a", "current").unwrap();
        assert_eq!(fs::read_to_string(cur.join("data/x.json")).unwrap(), "[2]");
        assert_eq!(fs::read_to_string(cur.join("lib.js")).unwrap(), "//x");
        let mf: Value = serde_json::from_slice(&fs::read(cur.join("dashboard.json")).unwrap()).unwrap();
        assert_eq!(mf["updated"], "2026-12-24");
        assert_eq!(mf["title"], "T");
        // Oförändrade filer delar inod med förra versionen.
        let prev = s.version_dir("a", &v1);
        assert_eq!(fs::metadata(cur.join("lib.js")).unwrap().ino(), fs::metadata(prev.join("lib.js")).unwrap().ino());
        // Datanyckel får inte röra HTML/JS eller lägga filer utanför data/.
        for bad in [tar_of(&[E::F("index.html", b"<script>")]), tar_of(&[E::F("data/x.svg", b"<svg/>")]), tar_of(&[E::F("x.json", b"1")])] {
            assert!(matches!(s.publish_upload("a", &bad, &Publish { kind: Kind::Data, ..full("r") }, t0 + 40), Err(Error::Invalid(_))));
        }
        // Datanyckel kan inte skapa en ny dashboard.
        assert!(matches!(s.publish_upload("ny", &data, &Publish { kind: Kind::Data, ..full("r") }, t0 + 40), Err(Error::NotFound(_))));

        // Rollback och framåt igen.
        s.set_current("a", &v1).unwrap();
        assert_eq!(fs::read_to_string(t.0.join("a/data/x.json")).unwrap(), "[1]");
        s.set_current("a", &o2.version).unwrap();
        assert!(s.set_current("a", "2000-01-01-000000").is_err());
        assert!(s.set_current("a", "../../x").is_err());

        // Gallring: keep = 3, aktuell och fästa sparas.
        let ix = s.index("a").unwrap();
        let oldest = ix.versions.last().unwrap().id.clone();
        s.set_pinned("a", &oldest, true).unwrap();
        for i in 0..5 {
            let body = format!("[{i}]");
            let b: &'static [u8] = Box::leak(body.into_bytes().into_boxed_slice());
            s.publish_upload("a", &site("a", vec![E::F("data/x.json", b)]), &full("t"), t0 + 100 + i).unwrap();
        }
        let ix = s.index("a").unwrap();
        assert_eq!(ix.versions.len(), 4, "3 senaste + fäst: {:?}", ix.versions.iter().map(|v| &v.id).collect::<Vec<_>>());
        assert!(ix.versions.iter().any(|v| v.id == oldest));
        assert_eq!(s.version_dirs(Some("a")).unwrap().len(), 4);
        assert_eq!(ix.current.as_deref(), Some(ix.versions[0].id.as_str()));

        // Listan och arkivet.
        let list: Value = serde_json::from_slice(&fs::read(t.0.join("dashboards.json")).unwrap()).unwrap();
        assert_eq!(list[0]["id"], "a");
        assert_eq!(list[0]["versions"], 4);
        let arc = s.archive("a", "current").unwrap();
        let t2 = tmp();
        unpack(&arc, &t2.0, Kind::Full, &lim()).unwrap();
        assert_eq!(fs::read_to_string(t2.0.join("data/x.json")).unwrap(), "[4]");
        assert!(s.archive("a", "../b").is_err());
    }

    #[test]
    fn local_dir_import() {
        let t = tmp();
        let src = t.0.join("src");
        fs::create_dir_all(src.join("data")).unwrap();
        fs::create_dir_all(src.join(".git")).unwrap();
        fs::write(src.join("index.html"), "x").unwrap();
        fs::write(src.join("dashboard.json"), manifest("b", "2026-12-12")).unwrap();
        fs::write(src.join("data/a.json"), "{}").unwrap();
        let root = t.0.join("root");
        fs::create_dir(&root).unwrap();
        let s = Store::new(&root, lim());
        let (o, skipped) = s.publish_dir("b", &src, &full("local"), 1).unwrap();
        assert_eq!(o.files, 3);
        assert_eq!(skipped, vec![".git".to_string()]);
        symlink("/etc/passwd", src.join("data/l.json")).unwrap();
        assert!(matches!(s.publish_dir("b", &src, &full("local"), 2), Err(Error::Invalid(_))));
    }
}
