[繁體中文](README.md) | [English](README_EN.md)
# RY MangaReader

致敬MangaMeeyaCE，透過生成式AI以Rust語言及egui製作，用來看圖、壓縮檔及影片的閱讀器

**RY MangaReader** is a comic, image, PDF, and video reader for Windows x64, written in Rust with egui.

It supports folders, ZIP/CBZ, RAR/CBR, and 7z/CB7 archives. FFmpeg (LGPL build) and SDL2 are statically linked. See the [License](#license) section and `THIRD_PARTY_NOTICES.md` for third-party licenses.

## 功能特色

- 支援 JPEG（.jpg、.jpeg、.jpe、.jfif）、PNG、GIF、BMP、WebP、AVIF、TIFF（.tif、.tiff）、JPEG XL（.jxl）與 ICO 圖片。
- 支援 PDF 閱讀，逐頁繪製並提供縮圖預覽。
- 支援 WebM、FLV、MPG/MPEG、MKV、AVI、WMV、RMVB、MP4、MOV 等影片格式（使用 FFmpeg 解碼）。
- 支援資料夾、ZIP / CBZ、RAR / CBR、7z / CB7。
- 左側提供樹狀資料夾與檔案清單，右側提供縮圖瀏覽。
- 檔案可依檔名、類型、修改日期遞增或遞減排序。
- 設定與閱讀進度會自動儲存。
- 支援單頁、雙頁閱讀、封面單獨顯示及左右閱讀方向切換。
- 支援[直向連續捲動](#直向連續捲動)，左側頁面目錄會跟隨目前頁碼。
- 支援圖片與 GIF、動態 WebP 動畫播放。
- 支援影片播放、音量調整、快進與快退。

### 資料儲存位置

- 設定與閱讀進度：`%APPDATA%\RY_MangaReader\state.txt`
- 縮圖磁碟快取：`%LOCALAPPDATA%\RY_MangaReader\thumbnail_cache`
  - 容量上限 3 GB。
  - 可從「檔案 → 刪除縮圖暫存檔」清除。
- RAR / 7z 解壓縮暫存檔：位於 `%TEMP%` 底下名稱以 `RY_MangaReader-` 開頭的隨機資料夾。
  - 關閉書籍或結束程式時會清除。

## 下載與安裝

前往 GitHub Releases 頁面下載最新版本。

**Windows x64**

1. 下載 `RY_MangaReader-2.0.0-Windows-x64.zip`。
2. 解壓縮 ZIP 檔案。
3. 執行 `RY_MangaReader.exe`。

需要安裝 Microsoft Visual C++ 可轉散布套件（x64）。如果開啟時提示缺少 `VCRUNTIME140.dll`，請先安裝該套件。

RY_MangaReader-2.0.1-Windows-x64.zip 

SHA-256: 153DF0EDA2FBFEC6ECB566E7A6E9F7D8E73330E3A864B0D20C4B229DDAD3C189

## 畫面介紹

以下為 macOS 實機擷圖，沿用 R-Yong 原版 README 的 `HeadPatSanaEveryday` 示範圖集。[原版畫面](https://github.com/ch010060/RY_MangaReader/blob/8a8e4d1320e16017c23d4ab2b14fe0bb144dd10c/README.md#畫面介紹)

![縮圖瀏覽介面，顯示 HeadPatSanaEveryday 圖集](assets/screenshots/thumbnail-browser.png)

![單圖閱讀介面，左側清單選取 lastday.png](assets/screenshots/single-image-reader.png)

### 左上：樹狀資料夾

- 顯示資料夾結構。
- 點選資料夾即可切換，右側顯示該資料夾的縮圖。

### 左下：目前資料夾內容

- 顯示圖片、PDF、壓縮檔與子資料夾。
- 點選檔案即可開啟，點選資料夾即可進入。
- `..` 可返回上一層。
- 開啟壓縮檔後，清單會改為顯示壓縮檔內的檔案，點選即可跳到指定頁面。
- 在壓縮檔內選擇 `..`，即可關閉壓縮檔並返回縮圖瀏覽。
- 上方可切換排序方式。

### 右側：縮圖與閱讀畫面

未開啟檔案時顯示縮圖，支援圖片、影片、PDF、壓縮檔與資料夾。

- 影片縮圖取第一個影格。
- PDF 縮圖顯示第一頁。
- 資料夾縮圖使用其中第一張圖片。
- 雙擊縮圖即可開啟檔案或進入資料夾。
- 滑鼠移至縮圖上方會顯示日期與檔案大小。
- 右上角可調整縮圖大小。

開啟檔案後，右側會切換為閱讀或影片播放畫面。

## 操作方式

| 按鍵 / 操作 | 功能 |
|---|---|
| `→` / 空白鍵 | 下一頁；雙頁模式時前進一組 |
| `←` | 上一頁；雙頁模式時退回一組 |
| `↑` / `↓`（直向連續捲動） | 上一頁 / 下一頁 |
| `Shift + ←` / `Shift + →` | 移動一頁或一組，依單頁 / 雙頁模式而定 |
| `PageDown` / `PageUp` | 向前 / 向後跳 10 頁；在書內首末頁停止 |
| `Home` / `End` | 第一頁 / 最後一頁 |
| `Ctrl + G`（Windows）／`⌘G`（macOS）或點底部頁碼 | 輸入目前作品的頁碼，按 `Enter` 跳轉，`Esc` 取消。輸入超過總頁數會先提示，確認後跳到末頁 |
| 點滑鼠左 / 右鍵（逐頁閱讀） | 預設上一頁 / 下一頁，可到「檢視 → 滑鼠翻頁按鍵」對調 |
| 左鍵點擊圖片（直向連續捲動） | 點閱讀區上半部的圖片回上一頁，下半部到下一頁。右鍵不翻頁 |
| `←` `→` `↑` `↓`（縮圖瀏覽時） | 移動選取項目，並自動捲動 |
| `Space`（縮圖瀏覽時） | 在目前視窗快速預覽選取的圖片。再按 `Space` 或 `Esc` 回到原選取與捲動位置 |
| `Enter`（縮圖瀏覽時） | 開啟選取的檔案 |
| `Home` / `End`（縮圖瀏覽時） | 選取第一個 / 最後一個項目 |
| `Backspace` | 閱讀圖片、壓縮檔或資料夾時：關閉並返回縮圖；縮圖瀏覽時：返回上一層資料夾，並選取剛離開的資料夾 |
| `F5` | 重新整理資料夾 |
| `S` | 雙頁並排開關（預設單頁顯示） |
| `R` | 雙頁排列方向（由右至左 / 由左至右），只影響兩頁左右位置 |
| `C` | 封面單獨顯示開關；雙頁模式時封面獨立顯示，旁側補白頁 |
| `1` / `2` / `3` | 符合視窗 / 符合寬度 / 原始大小 |
| `F11` | 全螢幕 |
| `I` | 開啟／關閉全螢幕檔案資訊，設定會記住 |
| `Ctrl + Cmd + F`（macOS） | 全螢幕（Mac 鍵盤的 F11 預設為媒體鍵或「顯示桌面」） |
| `Ctrl + O` | 開啟檔案 |
| `P` | 開啟圖片、壓縮檔或資料夾後：自動播放 / 暫停 / 繼續（正向）。反向播放時按下會切換為正向播放 |
| `Ctrl + P` | 反向自動播放 / 暫停 / 繼續。正向播放時按下會切換為反向播放 |
| `Ctrl + ←` / `Ctrl + →` | 切換到上一個 / 下一個檔案、資料夾或影片；按住不放不會連續跳過 |

### 影片播放操作

- `←` / `→`：每次快退 / 快進 1 秒；按住會連續移動。
- `↑` / `↓`：調整音量。
- 底部音量滑桿：調整音量。
- 空白鍵或點擊影片畫面：暫停 / 繼續。
- 在影片畫面上滾動滑鼠滾輪：調整音量（往上增加、往下減少）。
- 底部進度條：拖曳跳轉播放位置。
- `|<` / `>|`：切換同一資料夾的上一部 / 下一部影片。

影片音量會在切換影片時保留，重新開啟程式後也會記住。

**注意：影片不支援直接從壓縮檔內播放。**

### 其他閱讀行為

- 「檢視 → 顯示檔案資訊」預設開啟。全螢幕閱讀時會顯示頁碼、檔名和可取得的檔案資訊。圖片顯示原始像素尺寸與當前倍率，雙頁各自顯示。影片的詳細診斷可用 `Ctrl + I`（macOS 可用 `Cmd + I`）。
- 「檢視 → 縮放演算法」可選擇雙線性（預設）、雙三次（Bicubic）或 Lanczos3。高品質縮放在背景處理靜態頁面，等待期間先顯示雙線性預覽。動畫及超過材質尺寸上限的縮放維持雙線性。
- 「檢視 → 旋轉頁面」可向左或向右旋轉 90°，或重設角度。角度套用到目前開啟的作品，重新開啟或換作品後恢復原方向。
- 「檢視」中的「自動亮度」和「自動對比」可各自開關，預設皆關閉。自動亮度會提亮偏暗的頁面，自動對比會拉開明暗。這些設定只改變閱讀畫面，縮放演算法和兩個校正開關都會記住。
- 橫向頁面（寬大於高）會自動單獨顯示。
- 閱讀進度、上次瀏覽的資料夾、雙頁模式、封面顯示、雙頁排列方向、滑鼠翻頁按鍵、縮放及排序設定都會記錄。

## 連續閱讀

### 直向連續捲動

開啟圖片、漫畫壓縮檔或 PDF 後，選擇「檢視 → 閱讀模式 → 直向連續捲動」。頁面依閱讀區寬度垂直排列，可用滾輪或拖曳圖片捲動。選擇「逐頁閱讀」即可切回單頁或雙頁檢視，並使用固定縮放。

- 左側「頁面目錄」預設顯示「縮圖」，也可切換成「清單」。點選項目即可跳到該頁。若目錄已隱藏，可在「檢視 → 顯示側邊欄」開啟。
- 「檢視 → 跳到頁面…」會把指定頁的頂端對齊閱讀區，左側目錄會同步定位。逐頁模式也可用此功能，雙頁模式會顯示包含指定頁的那一組。
- 從作品中間頁開啟或續讀時，目錄會定位並反白目前頁面。捲動或翻頁時，反白會隨頁碼更新。續讀也會恢復上次的頁內捲動位置。
- 如果開啟「讀完換作品時」的「標記已讀」或「移到回收桶」，重新開啟符合條件的作品會從第一頁開始，以便追蹤本輪是否讀完。
- 左鍵翻頁以可見閱讀區的中央為分界，長圖捲到中段也能用。
- `↑` 或 `←` 回上一頁，`↓`、`→` 或空白鍵到下一頁。`PageUp` / `PageDown` 可跳 10 頁，`Home` / `End` 可到首末頁。

### 跨作品翻頁

- 讀到最後一頁再按「下一頁」，會自動開啟下一個壓縮檔 / 資料夾，並從第一頁開始。
- 在第一頁按「上一頁」，會開啟上一個壓縮檔 / 資料夾，並從該來源第一頁開始。
- 下一個項目的順序與目前排序設定一致：
  - 閱讀壓縮檔時，切換同一資料夾內的其他壓縮檔。
  - 閱讀資料夾時，切換同一層的其他資料夾。
- 沒有圖片的資料夾或壓縮檔會自動跳過。
- 已經是第一個或最後一個時，狀態列會提示。
- 為避免按住按鍵時連續跳過多本，兩次切換之間設有約 0.5 秒間隔。

### 讀完換作品時

「檢視 → 讀完換作品時」提供三種選項：

- **無動作（預設）**：沿用一般翻頁與續讀。
- **標記已讀**：作品縮圖右上角顯示「已讀」，可右鍵選擇「取消已讀」。標記保存在 `state.txt`，重開程式後仍可載入。縮圖載入時會比對作品資訊，例如檔案大小與修改時間。
- **移到回收桶**：移動整個作品，包含資料夾內的附帶檔案。若來源有變動或系統回收桶無法使用，會保留原檔。

作品可以是單一 ZIP／RAR／7z 漫畫壓縮檔，或沒有子資料夾的圖片資料夾。本輪每頁都曾實際顯示後，在末頁按「下一頁」或 `Ctrl + →`，等下一部圖片作品成功顯示才會執行動作。含有影片、PDF 或其他壓縮檔的資料夾仍可作為下一部圖片作品開啟，但程式會保留該資料夾。途中返回縮圖、另開作品或關閉程式，會重置本輪進度。自動播放換作品不會觸發這項功能。

## 排序說明

排序會同時套用到左側清單、縮圖，以及「資料夾 / 單張圖片」的翻頁順序。

- 可依檔名、類型或修改日期排序。
- 每種排序方式都支援遞增與遞減。
- 類型以副檔名判斷，同類型再依檔名排序。
- 資料夾永遠排在檔案前面。
- ZIP / RAR / 7z 內部的頁面一律依檔名自然排序，例如 `page2` 會排在 `page10` 前面。

## 限制

### 壓縮檔

- RAR / 7z 的縮圖取壓縮檔內的第一張圖片，依壓縮檔內部順序判斷，不一定等於排序後的第一張。
- 如果壓縮檔很大，或前面有很大的非圖片檔，縮圖可能需要較長時間才會出現。
- 尚未支援加密（有密碼）的壓縮檔、分卷壓縮，以及 LZH / CAB。
- 壓縮檔內的影片不支援播放。

### 圖片與動畫

- GIF 動畫會自動播放，翻頁時從頭播放。
- 為避免耗盡記憶體，畫格過多或尺寸過大的 GIF 只會播放前面一段，最多約 300 格。
- GIF 與動態 WebP 支援動畫播放。
- 多頁 TIFF 和動畫 JPEG XL 目前可預覽第一張，這類檔案所在的作品不會觸發讀完後的標記或回收。
- 自動播放會等目前頁面的動畫播放完畢後再切換。
- 縮圖中的動畫只顯示第一格。

### PDF

- PDF 使用純 Rust 繪圖。
- 目前不支援有密碼的 PDF。
- 少數 PDF 的進階透明效果或非內嵌字型可能顯示不完整。
- 單一 PDF 檔案上限為 256 MiB，最多 20,000 頁。
- 頁面會在背景繪製，長寬最多 4096 像素。

### 影片

- 影片解碼使用內建靜態連結的精簡 FFmpeg。
- 僅包含 FFmpeg 自帶的解碼器，不含 libvpx、dav1d 等第三方函式庫。
- 因此部分編碼格式可能無法播放，例如 AV1。
- 實際播放能力取決於影片所使用的編碼格式與內建解碼器。

### 無網路功能
- 本軟體為純單機應用程式，所有操作均在使用者本機裝置上進行
- 使用者不需要也不能提供帳號或密碼。
- 軟體不具備網路內容瀏覽功能，無法連線觀看線上漫畫、圖片或影片
- 僅支援開啟及閱讀儲存在本機裝置中的檔案。

## 建置

### 開發環境

- Rust：https://rustup.rs
- Windows x64：另需 Visual Studio Build Tools，安裝「使用 C++ 的桌面開發」工作負載（RAR 支援需要）。

### FFmpeg 與 SDL2

- Windows x64 使用 FFmpeg 7.1.5 靜態連結。
- FFmpeg 採 LGPL 2.1-or-later 授權建置，未啟用 GPL、nonfree 及 version3。
- SDL2 由 `egui-video` 的 bundled 設定建置。
- Windows 建置使用 vcpkg 的 `x64-windows-static-md` triplet 與 FFmpeg overlay port。

完整建置步驟請參閱 `BUILDING.md`。

### macOS（arm64）

- 需求：Xcode Command Line Tools、Rust，以及 Homebrew 套件 `cmake`、`meson`、`ninja`、`nasm`、`pkgconf`。
- FFmpeg 7.1.5 由 `release/` 內的原始碼包編譯為靜態 LGPL 版本，與 Windows 相同未啟用 GPL、nonfree 及 version3。
- 可從 Finder 雙擊或「打開檔案的應用程式」開啟檔案。
- 與 Windows 的差異：目前未啟用硬體解碼（VideoToolbox）。
- 建置與打包：`./package-macos-arm64.sh`，輸出 `dist/macos/RY_MangaReader.app`。

詳細步驟請參閱 `BUILDING.md` 的 macOS 章節。

## 發佈與攜帶

FFmpeg 與 SDL2 已靜態連結。Windows x64 執行檔仍需要 Microsoft Visual C++ 可轉散布套件（例如 `VCRUNTIME140.dll`）。

散布程式時，請一併提供適用的授權文件及第三方聲明，詳見下方「授權」章節與 `THIRD_PARTY_NOTICES.md`。

### macOS

`.app` 只依賴 macOS 系統 framework，不需安裝 Homebrew 套件即可執行。使用 ad-hoc 簽章、未經 notarize，在其他 Mac 上第一次開啟需按右鍵 →「打開」。

## License

<!-- LICENSE:START -->
本專案以 Mozilla Public License 2.0 釋出（檔案層級的 copyleft，含專利授權條款）。

Copyright (c) 2026 R-Yong
<!-- LICENSE:END -->

MPL-2.0 僅適用於本專案程式碼。第三方元件仍依各自授權條款，請參閱 `THIRD_PARTY_NOTICES.md` 及隨附授權文件。

### FFmpeg

本軟體的 Windows x64 版本使用 FFmpeg 7.1.5 函式庫，包含：

- libavcodec
- libavformat
- libavutil
- libavfilter
- libavdevice
- libswscale
- libswresample

FFmpeg 採 LGPL 2.1-or-later 授權，以靜態連結方式包含於執行檔中。

本專案另有對應的 FFmpeg 7.1.5 原始碼 ZIP，供使用者取得及檢視。原始碼包與正式執行檔的逐項對應、靜態重新連結能力及 LGPL 散布合規，應以實際發布的原始碼、建置材料與授權文件為準；提供原始碼包本身不代表上述事項已全部驗證完成。

FFmpeg 並非由本專案開發；FFmpeg 是 Fabrice Bellard 的商標。

### 其他第三方元件

- This software is based in part on the work of the Independent JPEG Group.
- **UnRAR**：RAR 解壓縮使用 RARLAB 的 UnRAR 原始碼（經 `unrar` crate 編譯進來），可用於解壓縮，但不得用來重建 RAR 壓縮演算法；版權屬 Alexander Roshal。

使用的主要第三方套件與版本見 `THIRD_PARTY_NOTICES.md` 與 `SBOM.spdx.json`。各套件授權請以其各自的授權文件為準。

可使用以下工具產生套件授權清單：

```powershell
cargo install cargo-license
cargo license
```

或：

```powershell
cargo install cargo-about
```

主要第三方套件包括：

- **GUI**：egui、eframe
- **圖片**：image、jxl-oxide（JPEG XL）
- **壓縮檔**：zip、unrar、sevenz-rust2
- **檔案選擇**：rfd
- **日期與編碼**：chrono、encoding_rs
- **影片**：egui-video、ffmpeg-the-third、SDL2（音訊）

本專案是依功能自行設計與撰寫的閱讀器，不包含其他閱讀軟體的程式碼、圖示或素材。



