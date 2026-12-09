# 建置說明（BUILDING）

公開支援與發布平台為 Windows x64。macOS 僅供作者私人編譯與測試，不屬公開支援或下載平台；私人使用腳本仍保留於專案。FFmpeg 發布狀態及尚待驗證的 source bundle / relink 資訊見 `docs/FFmpeg_LICENSING.md`。本機 Windows 證據對應 FFmpeg 7.1.5 靜態建置；GPL、version3、nonfree 未啟用，發布時須附實際 evidence，不可只依本文件文字判斷。**請勿**安裝含 `gpl`、`x264`、`x265` 的 feature。

## 共通

- Rust（rustup）、`cargo build --release`
- 建置不需要網路以外的帳號；第一次會下載 crates 並編譯 SDL2（cmake，約數分鐘）
- 新版 CMake（4.x）需要 `CMAKE_POLICY_VERSION_MINIMUM=3.5`（腳本已設定）

## Windows（x64，靜態 FFmpeg 7.1.5）

需求：Visual Studio Build Tools（使用 C++ 的桌面開發）、LLVM（libclang）、CMake、Git、vcpkg（本文以 `C:\vcpkg-ffmpeg7` 為例）。

AVIF 解碼使用靜態連結的 libavif 和 dav1d。Cargo 以 CMake 建置 libavif，並以 Meson、Ninja 和 NASM 建置 dav1d。建置前確認 `meson.exe`、`ninja.exe`、`nasm.exe` 在目前的 `PATH`。Ninja 與 NASM 可使用 vcpkg 已下載的版本。

使用 overlay port 中鎖定的 FFmpeg 7.1.5；不要從其他 triplet 或安裝中的其他 FFmpeg 版本混用函式庫、設定或建置記錄：

```powershell
# 1. 複製 port 並改成 7.1.5
New-Item -ItemType Directory C:\vcpkg-overlay -Force
Copy-Item C:\vcpkg-ffmpeg7\ports\ffmpeg C:\vcpkg-overlay\ffmpeg -Recurse
#    編輯 C:\vcpkg-overlay\ffmpeg\vcpkg.json：version 改為 "7.1.5"，刪除 "port-version" 那一行
#    編輯 C:\vcpkg-overlay\ffmpeg\portfile.cmake：確認下載標籤是 REF n${VERSION}，並更新 SHA512

# 2. 取得新版原始碼的 SHA512（貼進 portfile.cmake 的 SHA512）
Invoke-WebRequest https://github.com/FFmpeg/FFmpeg/archive/refs/tags/n7.1.5.tar.gz -OutFile $env:TEMP\n7.1.5.tar.gz
(Get-FileHash -Algorithm SHA512 $env:TEMP\n7.1.5.tar.gz).Hash.ToLower()

# 3. 編譯靜態 FFmpeg（約 30 分鐘；features 用預設，不要加 gpl / x264 / x265）
C:\vcpkg-ffmpeg7\vcpkg remove ffmpeg:x64-windows-static-md
C:\vcpkg-ffmpeg7\vcpkg install ffmpeg:x64-windows-static-md --overlay-ports=C:\vcpkg-overlay

# 4. 編譯與打包程式
$env:VCPKG_ROOT = "C:\vcpkg-ffmpeg7"
cargo clean -p ffmpeg-sys-the-third      # 不清掉可能沿用舊的連結結果
.\package-windows.ps1
```

若 vcpkg 套用修補時出現 `patch failed`，通常是 7.1.5 已經包含該修補，從 `portfile.cmake` 的 `PATCHES` 清單移除那個檔案即可。

輸出：`dist\windows\RY_MangaReader.exe`、`SHA256.txt`、`ffmpeg-license-evidence.txt`（FFmpeg 授權佐證，**必須是 LGPL**）。

**驗證升級成功**：`findstr /m /c:"n7.1.5" dist\windows\RY_MangaReader.exe` 應該找得到，`n7.1.2` 應該找不到。

**可重現性**：發行時保存 vcpkg 的 commit（`git -C C:\vcpkg-ffmpeg7 rev-parse HEAD`）、overlay port 與修補檔，`tools\make-ffmpeg-source-bundle.ps1` 會一併打包。

macOS 建置腳本保留供作者私人使用；其輸出不屬本專案公開發布物，也不代表 macOS 支援狀態。

## 重現檢查清單

- [ ] `Cargo.lock` 隨原始碼提供（鎖定 514 個套件版本）
- [ ] FFmpeg 版本、tag、configure 參數、修補檔、`ffmpeg-license-evidence.txt`
- [ ] vcpkg revision（Windows；無法可靠取得時明確標記缺失）
- [ ] 發布二進位的 SHA256
