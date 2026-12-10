fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rerun-if-changed=src/ui/assets/microphone.ico");
        let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let resource = out.join("app.rc");
        let compiled = out.join("app.res");
        let icon = root.join("src/ui/assets/microphone.ico");
        std::fs::write(
            &resource,
            format!(
                "1 ICON \"{}\"\n",
                icon.display().to_string().replace('\\', "/")
            ),
        )
        .unwrap();
        let sdk = std::path::PathBuf::from(std::env::var_os("ProgramFiles(x86)").unwrap())
            .join("Windows Kits/10/bin");
        let mut compilers: Vec<_> = std::fs::read_dir(sdk)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("x64/rc.exe"))
            .filter(|path| path.is_file())
            .collect();
        compilers.sort();
        let compiler = compilers
            .last()
            .expect("Windows SDK resource compiler is required");
        assert!(
            std::process::Command::new(compiler)
                .arg("/nologo")
                .arg("/fo")
                .arg(&compiled)
                .arg(&resource)
                .status()
                .unwrap()
                .success(),
            "Resource compilation failed"
        );
        println!("cargo:rustc-link-arg={}", compiled.display());
        let manifest = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
            .join("app.manifest");
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
    }
}
