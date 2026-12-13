[繁體中文](README.md) | [English](README_EN.md)
# RY MangaReader

A comic, image, PDF, and video reader for Windows x64, written in Rust with egui.

RY MangaReader supports folders, ZIP/CBZ, RAR/CBR, and 7z/CB7 archives. FFmpeg (LGPL build) and SDL2 are statically linked. See the [License](#license) section and `THIRD_PARTY_NOTICES.md` for third-party license information.

## Features

- Supports JPG, PNG, GIF, BMP, WebP, and still AVIF images.
- Supports PDF reading with page-by-page rendering and thumbnail previews.
- Supports video formats including WebM, FLV, MPG/MPEG, MKV, AVI, WMV, RMVB, MP4, and MOV, using FFmpeg for decoding.
- Supports folders and ZIP / CBZ, RAR / CBR, and 7z / CB7 archives.
- Folder tree and file list on the left, with thumbnail browsing on the right.
- Sort files by name, type, or modification date, in ascending or descending order.
- Automatically saves settings and reading progress.
- Supports single-page and double-page viewing, separate cover display, and left-to-right / right-to-left page arrangement.
- Supports [continuous vertical scrolling](#continuous-vertical-scroll) with a page sidebar that follows the current page.
- Supports image viewing and animated GIF / animated WebP playback.
- Supports video playback, volume control, seeking, and fast forward / rewind.

### Data Storage Locations

- Settings and reading progress: `%APPDATA%\RY_MangaReader\state.txt`
- Thumbnail disk cache: `%LOCALAPPDATA%\RY_MangaReader\thumbnail_cache`
  - Maximum size: 3 GB.
  - Can be cleared from **File → Delete Thumbnail Cache**.
- Images from solid RAR and 7z blocks are cached in memory and spill to a temporary file as needed. The cache is released when the book closes and its readers finish. The full extraction fallback uses a randomly named folder beginning with `RY_MangaReader-` in the system temporary directory.
  - These folders are removed when the archive is closed or the application exits.

## Download and Installation

Go to the GitHub Releases page and download the latest version.

**Windows x64**

1. Download `RY_MangaReader-2.0.0-Windows-x64.zip`.
2. Extract the ZIP archive.
3. Run `RY_MangaReader.exe`.

The Microsoft Visual C++ Redistributable (x64) is required. If the application reports that `VCRUNTIME140.dll` is missing, install the redistributable first.

RY_MangaReader-2.0.1-Windows-x64.zip 

SHA-256: 153DF0EDA2FBFEC6ECB566E7A6E9F7D8E73330E3A864B0D20C4B229DDAD3C189

## User Interface

These macOS screenshots use the `HeadPatSanaEveryday` gallery from R-Yong's original README. [Original screenshots](https://github.com/ch010060/RY_MangaReader/blob/8a8e4d1320e16017c23d4ab2b14fe0bb144dd10c/README_EN.md#user-interface)

![Thumbnail browser showing the HeadPatSanaEveryday gallery](assets/screenshots/thumbnail-browser.png)

![Single-image reader with lastday.png selected in the sidebar](assets/screenshots/single-image-reader.png)

### Upper Left: Folder Tree

- Displays the folder hierarchy.
- Select a folder to switch to it and show its thumbnails on the right.

### Lower Left: Current Folder Contents

- Displays images, PDFs, archives, and subfolders.
- Select a file to open it, or select a folder to enter it.
- Select `..` to go up one directory.
- When an archive is open, this list displays the files inside the archive. Select an item to jump to that page.
- Select `..` while browsing an archive to close it and return to thumbnail browsing.
- Sorting options are available at the top of the list.

### Right Side: Thumbnails and Reading View

When no file is open, the right side displays thumbnails for images, videos, PDFs, archives, and folders.

- Video thumbnails use the first frame.
- PDF thumbnails show the first page.
- Folder thumbnails use the first image found inside the folder.
- Double-click a thumbnail to open the file or enter the folder.
- Hover over a thumbnail to see its modification date and file size.
- Adjust thumbnail size using the control in the upper-right corner.

When a file is opened, the right side switches to the reading or video playback view.

## Controls

| Key / Action | Function |
|---|---|
| `→` / Space | Next page; advances one spread in double-page mode |
| `←` | Previous page; goes back one spread in double-page mode |
| `↑` / `↓` (continuous vertical scroll) | Previous page / next page |
| `Shift + ←` / `Shift + →` | Move one page or one spread, depending on the current viewing mode |
| `PageDown` / `PageUp` | Move forward / backward by 10 pages; stops at the first or last page |
| `Home` / `End` | First page / last page |
| `Ctrl + G` (Windows), `⌘G` (macOS), or click the page counter | Enter a page number in the current book. Press `Enter` to jump or `Esc` to cancel. A number above the page count shows a notice and opens the last page on confirmation |
| Click the left / right mouse button (paged reading) | Previous page / next page by default. Swap under **Settings → Mouse page buttons**. |
| Left-click an image (continuous vertical scroll) | Click within the upper half of the reading area for the previous page, or the lower half for the next page. Right-click has no page-turn action. |
| `←` `→` `↑` `↓` (thumbnail browsing) | Move the selection; the view scrolls automatically |
| `Space` (thumbnail browsing) | Preview images, image folders, ZIP/CBZ, RAR/CBR, 7z/CB7 or PDF. Use ← / → to browse pages. Press Space or Esc to return to the same selection and scroll position. Previewing leaves reading progress and completion actions untouched. |
| `Tab` (fullscreen reading) | Open the page overview at the current page. Select with arrows or Home / End, press Space to preview, click a thumbnail or press Enter to jump, or cancel with Tab or Esc. |
| `Space` (page overview) | Preview the selection and use the arrow keys to browse individual pages. Space or Esc returns to the overview, Tab returns to the original reading position, and Enter jumps to the previewed page. Previewing leaves reading progress and completion tracking unchanged. |
| `Alt + ←` / `Alt + →` (use `Option` on macOS) | Go back or forward in jump history. Continuous mode also restores the position within the page. |
| `Enter` (thumbnail browsing) | Open the selected file |
| `Home` / `End` (thumbnail browsing) | Select the first / last item |
| `Backspace` | While viewing an image, archive, or folder: close it and return to thumbnails. While browsing thumbnails: go to the parent folder and select the folder just left |
| `F5` | Refresh the current folder |
| `S` | Toggle double-page view (single-page view is the default) |
| `R` | Change double-page arrangement (right-to-left / left-to-right); affects only the left-right placement of the two pages |
| `C` | Toggle separate cover display; in double-page mode, the cover is displayed alone with a blank page beside it |
| `1` / `2` / `3` | Fit to window / fit to width / original size |
| `F11` | Toggle fullscreen |
| `I` | In fullscreen reading, cycle through brief page numbers, pinned details and off. In windowed mode, toggle **Show file info** |
| Page slider | Hover or drag to preview a page number. Pause briefly for a thumbnail. Release to jump, or press `Esc` while dragging to stay on the current page |
| `Ctrl + Cmd + F` (macOS) | Toggle fullscreen (on Mac keyboards, F11 is a media key or Show Desktop by default) |
| `Ctrl + O` | Open file |
| `P` | After opening an image, archive, or folder: start / pause / resume forward slideshow. If reverse playback is active, pressing `P` switches to forward playback |
| `Ctrl + P` | Start / pause / resume reverse slideshow. If forward playback is active, pressing `Ctrl + P` switches to reverse playback |
| `Ctrl + ←` / `Ctrl + →` | Switch to the previous / next file, folder, or video. Holding the keys does not repeatedly skip items |

### Video Playback Controls

- `←` / `→`: Rewind / fast-forward by 1 second per press; holding the key continues seeking.
- `↑` / `↓`: Adjust volume.
- Bottom volume slider: Adjust volume.
- Space or clicking the video: Pause / resume playback.
- Scroll the mouse wheel over the video: Adjust volume (scroll up to increase, down to decrease).
- Bottom progress bar: Drag to seek.
- `|<` / `>|`: Switch to the previous / next video in the same folder.

Video volume is retained when switching between videos and is remembered after restarting the application.

**Note: Videos cannot be played directly from inside archives.**

### View and Settings

- **View → Reading mode & layout** groups paged and continuous reading, cover display and spread direction. Press `S` to toggle spreads directly.
- **View → Page zoom** groups fit modes and fixed percentages. Continuous mode fits the width and disables paged-only controls.
- **View → Image adjustments** lets you toggle trimming, brightness and contrast and choose a moiré reduction mode. The parent menu shows the number enabled.
- **Settings** contains mouse page buttons, completion actions, resampling, preloading, thumbnail workers and language.
- **Settings → After finishing a work** offers Do nothing, Mark as read and Move to Trash. Enabling Move to Trash requires confirmation. Cancel or press Esc to keep the previous setting. After every page has been viewed and the reader successfully advances from the last page to another work, this option moves the entire eligible work, including accompanying files, to the Trash.

### Other Reading Behavior

- Jump history tracks page numbers, overview and sidebar selections, slider jumps, PageUp / PageDown, and Home / End. Ordinary turns and scrolling leave it unchanged. It keeps up to 64 locations and clears when you close or switch books or change the page order in a folder.
- Spreads meet without a simulated spine. Fit window and fit width match the heights of the pages while preserving their proportions. With trimming enabled, the reader aligns the top and bottom margins and removes verified white padding along the join. Original size and fixed zoom retain each page's scale.
- **View → Image adjustments → Gamma** adjusts midtones. Choose 0.90 to darken, 1.10 or 1.20 to lighten, or 1.00 to disable gamma correction. Preloaded and directly opened pages use the same brightness, contrast and gamma correction before moiré reduction and scaling.
- **Settings → Resampling** offers Bilinear (default), Bicubic, and Lanczos3. Bicubic and Lanczos3 pre-scale static pages in the background at the current display size. Both filters use SIMD acceleration when available and fall back to the original implementation otherwise. Animations and targets over the texture size limit use bilinear filtering.
- **View → Image adjustments → Reduce manga moiré** targets dense halftones in static grayscale comics. The default is **Off**. Books with the old option enabled keep **Fixed strength**. **Adaptive** adjusts smoothing by output scale and local screen confidence, applying more at smaller sizes and preserving more detail near native size. Dense screens still receive smoothing. Some fine lines or textures may become lighter.
- All three scaling filters support adaptive mode. Preloading and direct opening share the same steps. The reader trims margins and applies brightness, contrast and gamma before analyzing screen patterns. It reuses the analysis across resizes and accounts for rotation, cropping and physical output dimensions. Initial rendering requires extra work. Even bilinear mode keeps a resize source for detected screens within the existing cache budget. The source files remain unchanged.
- In paged mode, the reader waits for the entire first page or spread to be ready. When jumping to a nonadjacent page, the previous view stays visible until the destination is ready. If a fast turn to an adjacent page outruns preloading, the reader keeps bilinear quality for that visit to avoid a second change in halftone patterns.
- **Settings → Pages to preload** defaults to 5 pages. Choose 1, 2, 3, 5, 8, or 10. The reader remembers this setting. In paged mode, turning back prioritizes earlier pages. Turning forward or jumping to a page resumes forward preloading. The reader completes spreads and tries to keep the adjacent group in the opposite direction ready. Page controls and spread order stay the same.
- In continuous mode, the reader loads visible pages first, then preloads in the direction you scroll and tries to keep one page ready on the other side. Scrolling back up prioritizes earlier pages. Small movements do not repeatedly switch direction. On Windows, recognized mouse wheel notches use adaptive smoothing and immediately reprioritize preloading when you reverse direction. Touchpad, fractional and unidentified input keep their usual scrolling behavior.
- Both modes use spare cache space to keep the five most recently viewed static pages and their completed high-quality resizes ready for backtracking. The reader keeps spreads together, up to six pages. Memory limits may reduce preloading or shorten the history. This cache lasts only while the book is open and does not affect reading completion.
- **View → Show file info** is on by default and remembers your choice. In fullscreen reading, the page number fades after about a second. Turning off file info hides the page number too. Pinning details shows the filename, dimensions and zoom for each page when available. Leaving fullscreen clears the pin.
- The pointer hides after two seconds of inactivity in fullscreen reading. Move the mouse to show it again.

- In double-page mode, landscape pages appear alone. Pairing resumes on the next page. To correct a misaligned spread, press Tab in fullscreen and right-click a thumbnail to **Group from this page**. **Reset page grouping** clears manual adjustments for the book.
- When a page or spread overflows the reading area in paged mode, drag with the left mouse button to pan. Both mouse buttons stop turning pages while the image overflows. Arrow keys still turn pages. Middle-click to toggle the magnifier, which changes sides near the edges.
- When turning pages quickly in double-page mode, the reader remembers turns while it checks the pairing and prioritizes loading the spread you stop on. Jumping to a page or switching books cancels pending turns.
- The reader checks page orientation in the background and saves a local index for recent books to speed up jumps and resume reading. Changes in file metadata or page order invalidate the index. Clearing reading history removes it.
- **View → Image adjustments → Trim white margins** is off by default. It removes near-white borders from static pages while retaining a small margin. Animations and source files remain unchanged.
- Choose defaults while browsing thumbnails. Each book remembers its reading mode, spread layout, page order, cover, zoom, trimming, resampling, moiré reduction, automatic brightness and contrast, and gamma. Images in one folder share settings. **View → Reading mode & layout → Reset reading settings for this book** restores defaults and clears manual grouping. Clearing reading history also removes per-book settings.
- When the reader moves a completed book to the Recycle Bin or Trash, it removes its settings, grouping adjustments, orientation index and progress only after the OS confirms success. A failed move or a read mark preserves the settings and manual grouping.
- Reading progress, the last browsed folder, double-page mode, cover display, spread order, mouse page buttons, zoom, and sorting preferences are saved.

## Continuous Reading

### Continuous Vertical Scroll

Open an image, comic archive, or PDF and choose **View → Reading mode & layout → Continuous Vertical Scroll**. Pages are stacked vertically and fit to the width of the reading area. Scroll with the mouse wheel or by dragging the image. Choose **Paged** to return to single-page or double-page viewing and use fixed zoom.

- The **Pages** sidebar defaults to **Thumbnails**. When only part of the current page fits, a blue outline tracks the visible area as you scroll. Click a spot in the thumbnail to view that part of the page. Click the page number below it or an entry in **List** to jump to the top of the page. If the sidebar is hidden, choose **View → Show Sidebar**.
- **View → Go to Page…** aligns the selected page with the top of the reading area and updates the sidebar. It also works in paged mode, where double-page view opens the spread containing the selected page.
- When opening at a specific page or resuming a book, the sidebar highlights that page and brings it into view. The highlight follows as you scroll or turn pages. Resuming also restores the position within the page.
- With **Mark as read** or **Move to Trash** enabled, eligible books reopen at the first page so the reader can track whether you finish them in the current session.
- The midpoint of the visible reading area divides the left-click zones, even when partway down a tall image.
- Press `↑` or `←` for the previous page, or `↓`, `→`, or Space for the next page. Use `PageUp` / `PageDown` to jump 10 pages and `Home` / `End` to go to the first or last page.

### Switching Between Books

- At the last page, pressing **Next Page** automatically opens the next archive / folder and starts from its first page.
- At the first page, pressing **Previous Page** opens the previous archive / folder and starts from that source's first page.
- The order of next / previous sources follows the current sorting settings:
  - When reading an archive, navigation switches between archives in the same folder.
  - When reading a folder, navigation switches between other folders at the same directory level.
- Folders and archives that contain no images are skipped automatically.
- The status bar displays a message when the first or last item has been reached.
- A delay of approximately 0.5 seconds is applied between source switches to prevent holding a key from skipping through multiple books.

## Sorting

Sorting is applied consistently to the left-side file list, thumbnails, and page order when browsing folders or individual images.

- Sort by name, type, or modification date.
- Each sorting method supports ascending and descending order.
- Type is determined by file extension; files of the same type are then sorted by name.
- Folders are always listed before files.
- Pages inside ZIP / RAR / 7z archives are sorted naturally by filename. For example, `page2` comes before `page10`.

## Known Limitations

### Archives

- The reader indexes archives in the background. ZIP/CBZ page loading, thumbnails and spread detection share one index per open book. Single-volume non-solid RAR/CBR and 7z/CB7 archives normally load pages on demand without extracting the whole book to disk.
- On Windows and macOS the reader adjusts decoding concurrency to CPU capacity, available memory and image size. Visible pages take priority over nearby pages. Double-page jumps batch orientation checks in non-solid RAR archives and can process independent 7z blocks in parallel.
- The memory cache for solid blocks adapts to installed and available memory, up to 1 GiB. When memory is low the reader can use temporary disk storage directly.
- For solid compression, reading starts at the beginning of the requested block. Pages appear as they become available. Jumping or resuming near the end of a block can take longer. Double-page mode may also need to check the orientation of earlier pages.
- RAR and 7z archives have a 4 GiB limit on total uncompressed data. Each archive is limited to 256 MiB per image, 20,000 images and 50,000 entries.
- RAR / 7z thumbnails use the first image in the archive's internal order. This may differ from the first image after sorting.
- Thumbnail generation may take longer for large archives or when large non-image files appear before the first image.
- Password-protected archives, split archives, LZH, and CAB are not currently supported.
- Videos inside archives cannot be played.

### Images and Animation

- GIF animations play automatically and restart from the beginning when changing pages.
- To prevent excessive memory use, GIFs with too many frames or very large dimensions are only played partially, up to approximately 300 frames.
- Animated GIF and animated WebP playback are supported.
- Slideshow playback waits for the current page's animation to finish before moving to the next page.
- Animated thumbnails display only the first frame.

### PDF

- PDF rendering is implemented in pure Rust.
- Password-protected PDFs are not currently supported.
- Some advanced transparency effects or non-embedded fonts may not render correctly.
- Maximum PDF file size: 256 MiB.
- Maximum number of pages: 20,000.
- Pages are rendered in the background, with a maximum width or height of 4096 pixels.

### Video

- Video decoding uses a minimal FFmpeg build statically linked into the application.
- The build includes only FFmpeg's built-in decoders and does not include third-party libraries such as libvpx or dav1d.
- As a result, some video codecs may not be playable; for example, AV1 may not be supported.
- Actual playback support depends on the video's encoding format and the decoders included in the build.

### Offline Operation and Network Limitations

This software is a standalone, offline application. All operations are performed locally on the user's device, and no user account or password is provided or required. It does not support online content browsing or streaming, and cannot access comics, images, or videos hosted on the internet. It only supports opening and viewing files stored locally on the user's device.

## Building

### Development Environment

- Rust: https://rustup.rs
- Windows x64: Visual Studio Build Tools are also required. Install the **Desktop development with C++** workload (required for RAR support).

### FFmpeg and SDL2

- Windows x64 uses FFmpeg 7.1.5 with static linking.
- Windows uses D3D11VA for compatible H.264, HEVC and VP9 streams. Full-range video and unsupported formats use software decoding. If hardware decoding fails, the player retries in software at the current position. [Diagnostics and software override](BUILDING.md#d3d11va)
- FFmpeg is built under the LGPL 2.1-or-later license, with GPL, nonfree, and version3 components disabled.
- SDL2 is built using the bundled configuration provided by `egui-video`.
- Windows builds use the vcpkg `x64-windows-static-md` triplet and an FFmpeg overlay port.

For complete build instructions, see `BUILDING.md`.

### macOS (arm64)

- Requirements: Xcode Command Line Tools, Rust, and the Homebrew packages `cmake`, `meson`, `ninja`, `nasm`, and `pkgconf`.
- FFmpeg 7.1.5 is compiled from the source bundle in `release/` as a static LGPL build. As on Windows, GPL, nonfree, and version3 components are disabled.
- Files can be opened from Finder by double-clicking or with **Open With**.
- Playback automatically uses VideoToolbox for compatible H.264, HEVC and VP9 streams on supported Macs. Full-range video and unsupported formats use software decoding. If hardware decoding fails, the player retries in software at the current position. [Diagnostics and software override](BUILDING.md#videotoolbox)
- Build and package: `./package-macos-arm64.sh`, which produces `dist/macos/RY_MangaReader.app`.

See the macOS section of `BUILDING.md` for details.

## Distribution

FFmpeg and SDL2 are statically linked. The Windows x64 executable still requires the Microsoft Visual C++ Redistributable (for example, `VCRUNTIME140.dll`).

When redistributing the application, include the applicable license files and third-party notices. See the [License](#license) section and `THIRD_PARTY_NOTICES.md`.

### macOS

The `.app` depends only on macOS system frameworks; no Homebrew packages are needed to run it. It is ad-hoc signed and not notarized, so on another Mac, open it the first time with right-click → **Open**.

## License

<!-- LICENSE:START -->
This project is licensed under the Mozilla Public License 2.0 (MPL-2.0), which provides file-level copyleft and includes patent license provisions.

Copyright (c) 2026 R-Yong
<!-- LICENSE:END -->

MPL-2.0 applies only to this project's own source code. Third-party components remain subject to their respective licenses. See `THIRD_PARTY_NOTICES.md` and the accompanying license files.

### FFmpeg

The Windows x64 version of this software uses FFmpeg 7.1.5 libraries, including:

- libavcodec
- libavformat
- libavutil
- libavfilter
- libavdevice
- libswscale
- libswresample

FFmpeg is licensed under LGPL 2.1-or-later and is statically linked into the executable.

A corresponding FFmpeg 7.1.5 source ZIP is provided separately for users to obtain and inspect. Verification that the source package corresponds to the released executable, the ability to relink the application, and compliance with LGPL distribution requirements should be assessed against the actual released source, build materials, and license documents. Providing the source package alone does not mean that all of these matters have been fully verified.

FFmpeg is not developed by this project. FFmpeg is a trademark of Fabrice Bellard.

### Other Third-Party Components

- This software is based in part on the work of the Independent JPEG Group.
- **UnRAR**: RAR extraction uses RARLAB's UnRAR source code, compiled through the `unrar` crate. It may be used for extraction, but must not be used to recreate the RAR compression algorithm. Copyright belongs to Alexander Roshal.

The main third-party packages and their versions are listed in `THIRD_PARTY_NOTICES.md` and `SBOM.spdx.json`. Refer to each package's own license for its applicable terms.

You can generate a package license list using:

```powershell
cargo install cargo-license
cargo license
```

Or:

```powershell
cargo install cargo-about
```

Major third-party packages include:

- **GUI**: egui, eframe
- **Images**: image
- **Archives**: zip, unrar, sevenz-rust2
- **File dialogs**: rfd
- **Date and encoding**: chrono, encoding_rs
- **Video**: egui-video, ffmpeg-the-third, SDL2 (audio)

This reader was independently designed and written based on its intended functionality. It does not include code, icons, or assets from other reading applications.


