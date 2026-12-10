use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=FEATHERTEX_VERSION");
    println!("cargo:rerun-if-changed=assets/feathertex.rc");
    println!("cargo:rerun-if-changed=assets/feathertex.manifest");
    println!("cargo:rerun-if-changed=assets/feathertex.ico");
    println!("cargo:rerun-if-changed=assets/icon_64.rgba");
    println!("cargo:rerun-if-changed=assets/feathertex-256.png");

    let pkg_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_string());
    let app_version = std::env::var("FEATHERTEX_VERSION")
        .ok()
        .map(|v| v.trim().trim_start_matches(['v', 'V']).to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or(pkg_version);
    println!("cargo:rustc-env=FEATHERTEX_APP_VERSION={app_version}");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let manifest_dir = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"),
    );
    let assets_dir = manifest_dir.join("assets");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let gen_rc_path = out_dir.join("feathertex_gen.rc");
    let res_path = out_dir.join("feathertex.res");

    let ver_core = app_version.split(['-', '+']).next().unwrap_or("0.1.0");
    let mut ver_parts = ver_core
        .split('.')
        .filter_map(|p| p.parse::<u16>().ok());
    let v_maj = ver_parts.next().unwrap_or(0);
    let v_min = ver_parts.next().unwrap_or(1);
    let v_pat = ver_parts.next().unwrap_or(0);
    let ver_comma = format!("{v_maj},{v_min},{v_pat},0");
    let ver_escaped = app_version.replace('"', "");

    let rc_content = format!(
        "1 ICON \"feathertex.ico\"\n\
1 24 \"feathertex.manifest\"\n\
\n\
1 VERSIONINFO\n\
FILEVERSION {ver_comma}\n\
PRODUCTVERSION {ver_comma}\n\
FILEFLAGSMASK 0x3fL\n\
FILEFLAGS 0x0L\n\
FILEOS 0x40004L\n\
FILETYPE 0x1L\n\
FILESUBTYPE 0x0L\n\
BEGIN\n\
  BLOCK \"StringFileInfo\"\n\
  BEGIN\n\
    BLOCK \"040904b0\"\n\
    BEGIN\n\
      VALUE \"CompanyName\", \"framrt\"\n\
      VALUE \"FileDescription\", \"FeatherTex - Fast LaTeX Editor\"\n\
      VALUE \"FileVersion\", \"{ver_escaped}\"\n\
      VALUE \"InternalName\", \"feathertex\"\n\
      VALUE \"LegalCopyright\", \"GPL-3.0-or-later\"\n\
      VALUE \"OriginalFilename\", \"feathertex.exe\"\n\
      VALUE \"ProductName\", \"FeatherTex\"\n\
      VALUE \"ProductVersion\", \"{ver_escaped}\"\n\
    END\n\
  END\n\
  BLOCK \"VarFileInfo\"\n\
  BEGIN\n\
    VALUE \"Translation\", 0x409, 1200\n\
  END\n\
END\n"
    );
    std::fs::write(&gen_rc_path, rc_content).expect("write generated Windows .rc");

    let rc_ok = Command::new("rc.exe")
        .args(["/nologo", "/I"])
        .arg(&assets_dir)
        .arg("/fo")
        .arg(&res_path)
        .arg(&gen_rc_path)
        .status()
        .is_ok_and(|s| s.success());

    let windres_ok = if rc_ok {
        true
    } else {
        let obj_path = out_dir.join("feathertex_res.o");
        let ok = Command::new("windres")
            .arg("-I")
            .arg(&assets_dir)
            .arg(&gen_rc_path)
            .args(["-O", "coff", "-o"])
            .arg(&obj_path)
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            println!("cargo:rustc-link-arg-bins={}", obj_path.display());
        }
        ok
    };

    if rc_ok {
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    } else if !windres_ok {
        println!("cargo:warning=Could not embed Windows .ico/manifest/versioninfo (rc.exe/windres not found)");
    }
}
