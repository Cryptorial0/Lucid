fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icon.ico");
        res.set("ProductName", "Lucid");
        res.set("FileDescription", "Lucid Launcher");
        res.set("OriginalFilename", "lucid.exe");
        res.compile().expect("failed to embed Windows resources");
    }
}
