// The web UI is embedded into the server binary. If it has not been built yet
// (`npm run build` in web/), embed a placeholder so `cargo build` still works.
use std::{fs, path::Path};

fn main() {
    let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    if !dist.join("index.html").exists() {
        fs::create_dir_all(&dist).expect("create web/dist");
        fs::write(
            dist.join("index.html"),
            "<!doctype html><meta charset=utf-8><title>UsageTime</title>\
             <body style=\"font-family:sans-serif;padding:2rem\"><h1>UsageTime</h1>\
             <p>The web UI has not been built. Run <code>npm install &amp;&amp; npm run build</code> in <code>web/</code>, then rebuild the server.</p>\
             <p>The API is available under <a href=\"/api/v1/docs\">/api/v1/docs</a>.</p>",
        )
        .expect("write placeholder");
    }
}
