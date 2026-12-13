# 建置說明（BUILDING）

本 fork 支援 Windows x64 與 macOS arm64。FFmpeg 發布狀態及尚待驗證的 source bundle / relink 資訊見 `docs/FFmpeg_LICENSING.md`。本機 Windows 證據對應 FFmpeg 7.1.5 靜態建置；GPL、version3、nonfree 未啟用，發布時須附實際 evidence，不可只依本文件文字判斷。**請勿**安裝含 `gpl`、`x264`、`x265` 的 feature。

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

### D3D11VA

Windows 使用現有 FFmpeg 的 D3D11VA 和預設 DXGI 顯示卡，不需要安裝 CUDA Toolkit 或額外打包 NVIDIA DLL。對一般範圍的 4:2:0 影片，H.264 支援 8 位元，HEVC 和 VP9 支援 8 或 10 位元。全範圍色彩和其他格式沿用軟解。裝置或解碼器無法初始化時會改用軟解。播放中硬解失敗時，播放器會嘗試從前一個關鍵畫格追到原播放位置。

可用下列 PowerShell 指令檢查實際解碼格式，關閉播放器後查看記錄。若要對照軟解，啟動前另設 `$env:RY_DISABLE_D3D11VA = '1'`。結束測試後移除這兩個環境變數。

```powershell
$env:RY_VIDEO_DIAGNOSTICS = '1'
Start-Process .\dist\windows\RY_MangaReader.exe -ArgumentList '"C:\test\video.mkv"' -RedirectStandardError .\video.log -Wait
Get-Content .\video.log -TotalCount 10
Remove-Item Env:RY_VIDEO_DIAGNOSTICS, Env:RY_DISABLE_D3D11VA -ErrorAction SilentlyContinue
```

`decoder=D3D11` 表示實際收到硬解畫格，`pixels=NV12` 或 `P010LE` 是從 GPU 讀回的格式。可在工作管理員對照該程序的 Video Decode 使用率。`present_ms` 是播放器送往介面的時間戳記，無法證明每一幀都已顯示在螢幕上。

### 選用的 Windows 直向捲動診斷

建好相依套件後，執行 `cargo build --release --locked --features wheel-trace`。將環境變數 `RY_WHEEL_TRACE` 設為尚不存在、可寫入的檔案路徑，再啟動 `target/release/RY_MangaReader.exe`。正常關閉後讀取紀錄。一般發布建置不包含此功能。

每列開頭為診斷開始後的微秒數。其後的 `wheel` 列記錄 Windows 原始滾輪量和是否辨識為滑鼠。`frame` 列依序記錄直向視窗頂端邏輯座標、頁面索引、是否向上預讀、可見頁數、已繪製頁數、使用高品質貼圖的頁數和是否使用滑鼠加速路徑。計時止於建立繪圖指令，未涵蓋實體螢幕顯示。測試後請移除該環境變數。

## macOS（arm64，靜態 FFmpeg 7.1.5）

需求：Xcode Command Line Tools（`xcode-select --install`）、Rust（rustup），以及：

```bash
brew install cmake meson ninja nasm pkgconf
```

建置與打包：

```bash
./package-macos-arm64.sh
```

腳本步驟：

1. 將 `release/ffmpeg-7.1.5-source-for-RY_MangaReader.zip` 解壓到 `.ffmpeg-build/`，編譯為靜態 LGPL FFmpeg。舊版軟解快取會自動重建一次，之後會重用已啟用 VideoToolbox 的版本。
2. 以 `PKG_CONFIG_PATH`、`FFMPEG_DIR`、`CMAKE_POLICY_VERSION_MINIMUM=3.5` 執行 `cargo build --release`。若步驟 1 重編了 FFmpeg，會先 `cargo clean --release -p ffmpeg-sys-the-third`，避免沿用舊的連結結果。
3. 打包為 `dist/macos/RY_MangaReader.app`（ad-hoc 簽章）。
4. 驗證 FFmpeg 未啟用 GPL、version3、nonfree，且執行檔不依賴 Homebrew 動態函式庫；任一項不符即中止。
5. 輸出 `SHA256.txt` 與 `ffmpeg-license-evidence.txt`。

#### VideoToolbox

macOS 使用 `--disable-autodetect --enable-pthreads --enable-videotoolbox`。播放 H.264、HEVC、VP9 時，會先檢查裝置支援，僅對相容的 8 位元或 10 位元 4:2:0 片源嘗試 VideoToolbox。全範圍色彩、其他色度格式和其他編碼仍由 FFmpeg 軟解。硬解畫格會優先以唯讀方式映射，無法映射時嘗試複製。解碼或轉換失敗時，播放器會嘗試重新開啟軟解並從前一個關鍵畫格追到播放位置。

如需比對，請將下方路徑換成同一支測試影片，分別執行兩次。環境變數僅套用到該次啟動。

```bash
app=dist/macos/RY_MangaReader.app/Contents/MacOS/RY_MangaReader
RY_VIDEO_DIAGNOSTICS=1 "$app" "/path/to/video.mp4"
RY_VIDEO_DIAGNOSTICS=1 RY_DISABLE_VIDEOTOOLBOX=1 "$app" "/path/to/video.mp4"
```

`decoder=VIDEOTOOLBOX` 表示播放器實際收到了 VideoToolbox 畫格。`pixels` 是送入色彩轉換的像素格式。`present_ms` 是播放器送往介面的影片時間戳記，無法用來判斷螢幕是否顯示了每一幀。平時不用設定這些變數。

腳本已處理的已知問題：

- zip 不保留執行權限，`configure` 與 `*.sh` 需要 `chmod +x`。
- `.ffmpeg-build/` 位於本 repo 內，FFmpeg 的 `version.sh` 會取用外層 repo 的 `git describe` 作為版本字串；腳本會寫入 `VERSION` 檔固定為 `7.1.5`。

已驗證環境：macOS 27.2.1、Apple Silicon、rustc 1.95.0。

## 重現檢查清單

- [ ] `Cargo.lock` 隨原始碼提供（鎖定 514 個套件版本）
- [ ] FFmpeg 版本、tag、configure 參數、修補檔、`ffmpeg-license-evidence.txt`
- [ ] vcpkg revision（Windows；無法可靠取得時明確標記缺失）
- [ ] 發布二進位的 SHA256
