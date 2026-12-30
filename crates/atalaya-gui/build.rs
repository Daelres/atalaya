use std::path::Path;

/// xterm.js comes from the npm lockfile; it is copied, never committed.
const VENDOR: [(&str, &str); 3] = [
    ("@xterm/xterm/lib/xterm.js", "xterm.js"),
    ("@xterm/xterm/css/xterm.css", "xterm.css"),
    ("@xterm/addon-fit/lib/addon-fit.js", "addon-fit.js"),
];

fn main() {
    let vendor = Path::new("ui/vendor");
    std::fs::create_dir_all(vendor).expect("create ui/vendor");
    for (from, to) in VENDOR {
        let source = Path::new("node_modules").join(from);
        println!("cargo:rerun-if-changed={}", source.display());
        std::fs::copy(&source, vendor.join(to)).unwrap_or_else(|e| {
            panic!(
                "{}: {e}. Run `npm ci --ignore-scripts` in crates/atalaya-gui",
                source.display()
            )
        });
    }
    println!("cargo:rerun-if-changed=ui");
    tauri_build::build();
}
