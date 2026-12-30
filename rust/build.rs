//! Compile the window and give the program its name and icon.

fn main() {
    slint_build::compile("ui/main.slint").expect("the window description is valid");
    #[cfg(windows)]
    {
        const ICON: &str = "../src/video_downloader/assets/VideoDownloader.ico";
        println!("cargo::rerun-if-changed={ICON}");
        let mut resource = winresource::WindowsResource::new();
        // The taskbar shows this description next to the icon.
        resource.set_icon(ICON).set("FileDescription", "VideoDownloader").set("ProductName", "VideoDownloader");
        resource.compile().expect("the Windows resource compiler is available");
    }
}
