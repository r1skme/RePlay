//! The icon, the version and the manifest of the program.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=../../assets/replay.ico");
    println!("cargo:rerun-if-changed=../../assets/replay.manifest");
    let assets = Path::new("../../assets").canonicalize().unwrap().to_string_lossy().replace(r"\\?\", "").replace('\\', "/");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = format!("{},0", version.split('-').next().unwrap().replace('.', ","));
    let product = version.strip_suffix(".0").unwrap_or(&version);
    let out = std::env::var("OUT_DIR").unwrap();
    let source = Path::new(&out).join("replay.rc");
    let object = Path::new(&out).join("replay-resources.o");
    let text = format!(
        r#"#pragma code_page(65001)
1 ICON "{assets}/replay.ico"
1 24 "{assets}/replay.manifest"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEOS 0x40004
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "RePlay"
      VALUE "FileDescription", "RePlay"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "replay"
      VALUE "OriginalFilename", "replay.exe"
      VALUE "ProductName", "RePlay"
      VALUE "ProductVersion", "{product}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#
    );
    std::fs::write(&source, text).unwrap();
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let object = Path::new(&out).join("replay.res");
        let status =
            Command::new("rc.exe").args(["/nologo", "/fo"]).arg(&object).arg(&source).status().expect("Add the x64 Windows SDK bin directory to PATH (rc.exe)");
        assert!(status.success(), "Could not compile the Windows manifest and icon");
        println!("cargo:rustc-link-arg-bins={}", object.display());
        return;
    }
    match Command::new("windres").arg("-i").arg(&source).arg("-o").arg(&object).args(["-O", "coff"]).status() {
        Ok(s) if s.success() => println!("cargo:rustc-link-arg-bins={}", object.display()),
        other => println!("cargo:warning=The program gets no icon and no manifest, because windres did not work: {other:?}"),
    }
}
