use std::{env, fs, io, path::PathBuf, process::Command};

fn main() -> io::Result<()> {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let icon = root.join("assets/app.ico");
    let manifest = root.join("native.manifest");
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-changed={}", manifest.display());
    println!("cargo:rerun-if-env-changed=BA_DESKTOP_PETS_SOURCE");
    let version = env!("CARGO_PKG_VERSION");
    let source_id = env::var("BA_DESKTOP_PETS_SOURCE").unwrap_or_default();
    let commit = source_id.strip_suffix("-dirty").unwrap_or(&source_id);
    let source_id = if commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        source_id.as_str()
    } else {
        ""
    };
    println!("cargo:rustc-env=BA_DESKTOP_PETS_BUILD_SOURCE={source_id}");
    let parts = [
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
        "0",
    ]
    .join(",");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let source = output.join("application.rc");
    let icon = fs::canonicalize(icon)?
        .display()
        .to_string()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/");
    let manifest = fs::canonicalize(manifest)?
        .display()
        .to_string()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/");
    fs::write(
        &source,
        format!(
            r#"101 ICON "{icon}"
1 24 "{manifest}"
1 VERSIONINFO
 FILEVERSION {parts}
 PRODUCTVERSION {parts}
 FILEOS 0x40004L
 FILETYPE 0x1L
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904B0"
  BEGIN
   VALUE "FileDescription", "BA Desktop Pets\0"
   VALUE "FileVersion", "{version}\0"
   VALUE "ProductName", "BA Desktop Pets\0"
   VALUE "ProductVersion", "{version}\0"
   VALUE "CompanyName", "FrancisRi\0"
   VALUE "LegalCopyright", "Copyright (C) 2026 FrancisRi\0"
   VALUE "Comments", "{source_id}\0"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x0409, 1200
 END
END
"#
        ),
    )?;
    let microsoft = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let resource = output.join(if microsoft {
        "application.res"
    } else {
        "application.o"
    });
    let status = if microsoft {
        let compiler = env::var_os("RC").unwrap_or_else(|| "rc.exe".into());
        Command::new(compiler)
            .arg("/nologo")
            .arg("/fo")
            .arg(&resource)
            .arg(&source)
            .status()?
    } else {
        let compiler = env::var_os("WINDRES").unwrap_or_else(|| "windres.exe".into());
        Command::new(compiler)
            .arg("--input")
            .arg(&source)
            .args(["--output-format", "coff"])
            .arg("--output")
            .arg(&resource)
            .status()?
    };
    if !status.success() {
        return Err(io::Error::other(
            "Cannot compile the Windows application resources",
        ));
    }
    println!("cargo:rustc-link-arg-bins={}", resource.display());
    if microsoft {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
    }
    Ok(())
}
