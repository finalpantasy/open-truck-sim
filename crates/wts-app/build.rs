//! Puts the project's icon (`assets/ots.ico`, written by `ots logo`) into the
//! Windows executable. A build without a resource compiler still succeeds, with
//! a warning and no icon.

fn main() {
    println!("cargo:rerun-if-changed=assets/ots.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") && std::path::Path::new("assets/ots.ico").exists() {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/ots.ico");
        resource.set_manifest(MANIFEST);
        if let Err(e) = resource.compile() {
            println!("cargo:warning=no icon in ots.exe: {e}");
        }
    }
}

/// The segment heap (Windows 10 2004 and later) for the process heap the Rust allocator uses: the old
/// heap freed the start-up payloads one lock at a time behind every other thread's allocations.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <heapType xmlns="http://schemas.microsoft.com/SMI/2020/WindowsSettings">SegmentHeap</heapType>
    </windowsSettings>
  </application>
</assembly>
"#;
