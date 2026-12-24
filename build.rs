use std::{env, fs, path::{Path, PathBuf}, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=resources");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    // Cargo can place the package hash either in the package directory name or
    // in its own subdirectory. In both layouts, `build` sits under the profile.
    let profile = out
        .ancestors()
        .find(|path| path.file_name().is_some_and(|name| name == "build"))
        .and_then(|path| path.parent())
        .expect("找不到 Cargo profile 目录");

    let res_src = Path::new("resources");
    if res_src.is_dir() {
        copy_dir_incremental(res_src, &profile.join("resources"));
    }

    println!("cargo:rerun-if-changed=assets/app.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let ico = env::current_dir().unwrap().join("assets").join("app.ico");
        let ico_str = ico.to_str().expect("图标路径需要有效 UTF-8").replace('\\', "\\\\");
        let rc_path = out.join("app.rc");
        let res_path = out.join("app.res");
        fs::write(&rc_path, format!("1 ICON \"{ico_str}\"\n")).expect("写入 app.rc 失败");

        let rc_exe = find_rc_exe().expect("找不到 Windows SDK rc.exe");
        let rc_status = Command::new(rc_exe)
            .args(["/nologo", "/fo"])
            .arg(&res_path)
            .arg(&rc_path)
            .status()
            .expect("运行 rc.exe 失败");
        assert!(rc_status.success(), "rc.exe 编译应用图标资源失败");
        println!("cargo:rustc-link-arg-bin=acrf-annotation-tool-gpui={}", res_path.display());
    }
}

fn copy_dir_incremental(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("创建输出 resources 目录失败");
    for entry in fs::read_dir(src).expect("读取 resources 目录失败") {
        let entry = entry.expect("读取目录项失败");
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_incremental(&path, &target);
        } else {
            let needs_copy = match (fs::metadata(&path), fs::metadata(&target)) {
                (Ok(sm), Ok(dm)) => {
                    sm.len() != dm.len()
                        || sm.modified().ok().zip(dm.modified().ok()).is_some_and(|(s, d)| s > d)
                }
                _ => true,
            };
            if needs_copy {
                fs::copy(&path, &target).expect("复制资源文件失败");
            }
        }
    }
}

fn find_rc_exe() -> Option<PathBuf> {
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc.exe"));
    }
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => "x64",
    };
    let kits_bin = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<PathBuf> = fs::read_dir(kits_bin)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.join(arch).join("rc.exe").is_file())
        .collect();
    versions.sort();
    versions.pop().map(|p| p.join(arch).join("rc.exe"))
}
