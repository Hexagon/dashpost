//! Bygger in web/, site/, deploy/, bin/ och examples/ i binärerna (för `dashpost setup`, så att `cargo install` räcker).
use std::fs;
use std::path::Path;

fn walk(dir: &Path, out: &mut Vec<String>) {
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            walk(&p, out);
        } else if p.is_file() {
            out.push(p.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn main() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let mut files = Vec::new();
    for d in ["web", "site", "deploy", "bin", "examples", "skills"] {
        println!("cargo:rerun-if-changed={d}");
        walk(&Path::new(&root).join(d), &mut files);
    }
    let mut src = String::from("/// (relativ sökväg, innehåll) för allt i web/, site/, deploy/, bin/ och examples/.\npub static ASSETS: &[(&str, &[u8])] = &[\n");
    for f in &files {
        let rel = f.strip_prefix(&format!("{root}/")).unwrap();
        src.push_str(&format!("    ({rel:?}, include_bytes!({f:?})),\n"));
    }
    src.push_str("];\n");
    fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("assets.rs"), src).unwrap();
}
