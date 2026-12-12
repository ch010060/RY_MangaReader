// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// 把 assets/icon.ico 與版本資訊嵌進 Windows 的 exe：
// 檔案總管、桌面捷徑看到的圖示，以及「內容 → 詳細資料」裡的產品名稱都來自這裡
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    link_static_ffmpeg_system_libs();
    compile_macos_helpers();

    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "RY MangaReader");
        res.set("FileDescription", "RY MangaReader");
        res.set("OriginalFilename", "RY_MangaReader.exe");
        res.set("FileVersion", "2.0.0.0");
        res.set("ProductVersion", "2.0");
        res.set("LegalCopyright", "Copyright (c) 2026 R-Yong");
        if let Err(e) = res.compile() {
            // 嵌入失敗（例如沒有 Windows SDK）不影響程式本身，只是 exe 會是預設圖示
            println!("cargo:warning=無法嵌入 exe 圖示 / 版本資訊：{e}");
        }
    }
}

/// macOS：Finder 開檔事件、記憶體估算與 Image I/O 縮圖。
fn compile_macos_helpers() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rerun-if-changed=src/macos_open.m");
    println!("cargo:rerun-if-changed=src/macos_memory.m");
    println!("cargo:rerun-if-changed=src/jpeg_thumb/thumbnail.m");
    cc::Build::new()
        .file("src/macos_open.m")
        .file("src/macos_memory.m")
        .file("src/jpeg_thumb/thumbnail.m")
        .flag("-fobjc-arc")
        .compile("ry_macos_helpers");
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rustc-link-lib=framework=ImageIO");
    println!("cargo:rustc-link-lib=framework=CoreGraphics");
}

/// 靜態連結 FFmpeg 後，它用到的 Windows 系統函式庫要由我們自己補連結（vcpkg crate 不會自動帶）。
/// 這些都是 Windows SDK 內建的 .lib，多連結不會有副作用。
/// 若連結時還有 unresolved external symbol，把缺少的函式庫名稱加進這份清單即可。
fn link_static_ffmpeg_system_libs() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    for lib in [
        "ws2_32", "secur32", "bcrypt", "ncrypt", "crypt32", "ole32", "oleaut32", "user32", "gdi32",
        "advapi32", "shell32", "shlwapi", "psapi", "strmiids", "uuid", "mfuuid", "mfplat", "vfw32",
    ] {
        println!("cargo:rustc-link-lib={lib}");
    }
}
