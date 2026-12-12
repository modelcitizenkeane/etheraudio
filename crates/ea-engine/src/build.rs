// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Build script: embeds the web UI files of SPEC 7.8 from `ui/`. A file
//! that does not exist yet (the UI is built in parallel) is replaced by a
//! small placeholder so the engine always builds; the served names,
//! content types and headers are the same either way.

use std::fmt::Write as _;
use std::path::PathBuf;

/// (served path, file under ui/, content type)
const FILES: &[(&str, &str, &str)] = &[
    ("/index.html", "index.html", "text/html; charset=utf-8"),
    ("/app.js", "app.js", "text/javascript; charset=utf-8"),
    ("/matrix.js", "matrix.js", "text/javascript; charset=utf-8"),
    ("/style.css", "style.css", "text/css; charset=utf-8"),
    (
        "/brand/brand.css",
        "brand/brand.css",
        "text/css; charset=utf-8",
    ),
    (
        "/brand/wordmark.svg",
        "brand/wordmark.svg",
        "image/svg+xml; charset=utf-8",
    ),
    ("/brand/symbol-32.png", "brand/symbol-32.png", "image/png"),
    ("/brand/symbol-64.png", "brand/symbol-64.png", "image/png"),
    ("/brand/symbol-128.png", "brand/symbol-128.png", "image/png"),
];

/// A 1 x 1 transparent PNG.
const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0B, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x60, 0x00, 0x02, 0x00,
    0x00, 0x05, 0x00, 0x01, 0x7A, 0x5E, 0xAB, 0x3F, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44,
    0xAE, 0x42, 0x60, 0x82,
];

fn placeholder(name: &str) -> Vec<u8> {
    if name.ends_with(".png") {
        return PNG_1X1.to_vec();
    }
    if name.ends_with(".svg") {
        return b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"185\" height=\"40\"></svg>\n"
            .to_vec();
    }
    if name.ends_with(".css") {
        return b"/* placeholder until the 0.0.2 UI file exists */\n".to_vec();
    }
    if name.ends_with(".js") {
        return b"// placeholder until the 0.0.2 UI file exists\n".to_vec();
    }
    b"<!doctype html><title>EtherAudio</title><p>EtherAudio</p>\n".to_vec()
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let ui = manifest.join("ui");
    println!("cargo:rerun-if-changed={}", ui.display());
    println!("cargo:rerun-if-changed=src/build.rs");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("out dir"));
    let mut code =
        String::from("/// The embedded UI files: (path, content type, bytes, placeholder).\n");
    code.push_str("pub const UI_FILES: &[(&str, &str, &[u8], bool)] = &[\n");
    for (path, file, ct) in FILES {
        let src = ui.join(file);
        println!("cargo:rerun-if-changed={}", src.display());
        if src.is_file() {
            let _ = writeln!(
                code,
                "    ({path:?}, {ct:?}, include_bytes!({:?}), false),",
                src.display().to_string()
            );
        } else {
            let ph = out.join(format!("placeholder-{}", file.replace('/', "-")));
            std::fs::write(&ph, placeholder(file)).expect("write placeholder");
            let _ = writeln!(
                code,
                "    ({path:?}, {ct:?}, include_bytes!({:?}), true),",
                ph.display().to_string()
            );
        }
    }
    code.push_str("];\n");
    std::fs::write(out.join("ui_files.rs"), code).expect("write ui_files.rs");
}
