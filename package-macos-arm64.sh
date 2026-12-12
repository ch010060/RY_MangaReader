#!/usr/bin/env bash
# macOS arm64 建置與打包：靜態 LGPL FFmpeg 7.1.5 → cargo build → dist/macos/RY_MangaReader.app
# 對應 package-windows.ps1；步驟說明見 BUILDING.md 的 macOS 章節。
set -euo pipefail
cd "$(dirname "$0")"

ROOT="$PWD"
FF_VERSION="7.1.5"
FF_ZIP="$ROOT/release/ffmpeg-${FF_VERSION}-source-for-RY_MangaReader.zip"
FF_WORK="$ROOT/.ffmpeg-build"
FF_SRC="$FF_WORK/ffmpeg-${FF_VERSION}-source-for-RY_MangaReader/ffmpeg-source-clean"
FF_OBJ="$FF_WORK/obj"
FF_PREFIX="$FF_WORK/install"
OUT="$ROOT/dist/macos"
APP="$OUT/RY_MangaReader.app"

# 0. 前置檢查：缺什麼一次列出來就停
missing=()
for t in cargo unzip make cmake meson ninja nasm pkg-config codesign otool; do
    command -v "$t" >/dev/null || missing+=("$t")
done
if ((${#missing[@]})); then
    echo "缺少工具：${missing[*]}" >&2
    echo "安裝：xcode-select --install；brew install cmake meson ninja nasm pkgconf；Rust 見 https://rustup.rs" >&2
    exit 1
fi
[[ "$(uname -m)" == "arm64" ]] || { echo "此腳本只驗證過 Apple Silicon (arm64)" >&2; exit 1; }

# 1. 舊快取可能只有軟體解碼。重建成功且清除舊連結後才建立標記。
ff_stamp="$FF_PREFIX/.videotoolbox-$FF_VERSION"
has_videotoolbox() {
    grep -q '^#define CONFIG_VIDEOTOOLBOX 1$' "$FF_OBJ/config.h" &&
    grep -q '^#define CONFIG_H264_VIDEOTOOLBOX_HWACCEL 1$' "$FF_OBJ/config_components.h" &&
    grep -q '^#define CONFIG_HEVC_VIDEOTOOLBOX_HWACCEL 1$' "$FF_OBJ/config_components.h" &&
    grep -q '^#define CONFIG_VP9_VIDEOTOOLBOX_HWACCEL 1$' "$FF_OBJ/config_components.h"
}
ff_rebuilt=0
if [[ ! -f "$FF_PREFIX/lib/libavcodec.a" || ! -f "$ff_stamp" ]] || ! has_videotoolbox; then
    echo "==> 編譯 FFmpeg ${FF_VERSION}（靜態、LGPL）"
    ff_rebuilt=1
    rm -f "$ff_stamp"
    mkdir -p "$FF_WORK"
    unzip -q -o "$FF_ZIP" -d "$FF_WORK"
    # zip 不保留執行權限
    chmod +x "$FF_SRC/configure"
    find "$FF_SRC" -name '*.sh' -exec chmod +x {} +
    # 沒有 VERSION 檔時，version.sh 會抓到外層 repo 的 git describe 當成 FFmpeg 版本
    echo "$FF_VERSION" > "$FF_SRC/VERSION"
    mkdir -p "$FF_OBJ"
    (
        cd "$FF_OBJ"
        "$FF_SRC/configure" --prefix="$FF_PREFIX" \
            --enable-static --disable-shared --enable-pic \
            --disable-doc --disable-programs --disable-autodetect --enable-pthreads --enable-videotoolbox \
            --disable-postproc --disable-gpl --disable-version3 --disable-nonfree
        has_videotoolbox || { echo "FFmpeg 缺少 VideoToolbox H.264 / HEVC / VP9 解碼支援" >&2; exit 1; }
        make -j"$(sysctl -n hw.ncpu)"
        make install
    )
fi

# 2. 編譯程式
echo "==> cargo build --release"
export PKG_CONFIG_PATH="$FF_PREFIX/lib/pkgconfig"
export FFMPEG_DIR="$FF_PREFIX"
export CMAKE_POLICY_VERSION_MINIMUM="${CMAKE_POLICY_VERSION_MINIMUM:-3.5}"
# cargo 不追蹤 .a 的變動；FFmpeg 重編後不清掉會沿用舊的連結結果
if ((ff_rebuilt)); then
    cargo clean --release -p ffmpeg-sys-the-third
    touch "$ff_stamp"
fi
cargo build --release

# 3. 打包 .app（ad-hoc 簽章）
echo "==> 打包 $APP"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/RY_MangaReader "$APP/Contents/MacOS/"
cp assets/AppIcon.icns "$APP/Contents/Resources/"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
    <key>CFBundleExecutable</key><string>RY_MangaReader</string>
    <key>CFBundleIdentifier</key><string>page.hololive.ry-mangareader</string>
    <key>CFBundleName</key><string>RY MangaReader</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$VERSION</string>
    <key>CFBundleVersion</key><string>$VERSION</string>
    <key>CFBundleIconFile</key><string>AppIcon</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>NSHighResolutionCapable</key><true/>
    <!-- 讓 App 出現在 Finder 的「打開檔案的應用程式」；Alternate 表示不搶預設開啟程式 -->
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key><string>RY MangaReader Document</string>
            <key>CFBundleTypeRole</key><string>Viewer</string>
            <key>LSHandlerRank</key><string>Alternate</string>
            <key>LSItemContentTypes</key>
            <array>
                <string>public.image</string>
                <string>public.audiovisual-content</string>
                <string>com.adobe.pdf</string>
                <string>public.zip-archive</string>
                <string>com.rarlab.rar-archive</string>
                <string>org.7-zip.7-zip-archive</string>
                <string>public.folder</string>
            </array>
        </dict>
        <dict>
            <!-- 系統沒有對應 UTI 的副檔名 -->
            <key>CFBundleTypeName</key><string>Comic Book Archive / Video</string>
            <key>CFBundleTypeRole</key><string>Viewer</string>
            <key>LSHandlerRank</key><string>Alternate</string>
            <key>CFBundleTypeExtensions</key>
            <array>
                <string>cbz</string><string>cbr</string><string>cb7</string>
                <string>mkv</string><string>webm</string><string>flv</string><string>rmvb</string>
            </array>
        </dict>
    </array>
</dict></plist>
PLIST
codesign --force --sign - "$APP"

# 4. 驗證：FFmpeg 必須是 LGPL；執行檔不能依賴 Homebrew 的動態函式庫
echo "==> 驗證"
fail=0
for flag in GPL VERSION3 NONFREE; do
    grep -q "^#define CONFIG_${flag} 0" "$FF_OBJ/config.h" || { echo "FFmpeg 啟用了 ${flag}" >&2; fail=1; }
done
if otool -L "$APP/Contents/MacOS/RY_MangaReader" | grep -q '/opt/homebrew\|/usr/local'; then
    echo "執行檔依賴 Homebrew 動態函式庫：" >&2
    otool -L "$APP/Contents/MacOS/RY_MangaReader" | grep '/opt/homebrew\|/usr/local' >&2
    fail=1
fi
((fail == 0)) || exit 1

# 5. 發布用資料：SHA256 與 FFmpeg 授權佐證
(cd "$APP/Contents/MacOS" && shasum -a 256 RY_MangaReader) > "$OUT/SHA256.txt"
{
    echo "FFmpeg version: $(sed -n 's/.*FFMPEG_VERSION "\(.*\)"/\1/p' "$FF_PREFIX/include/libavutil/ffversion.h")"
    echo "License : $(sed -n 's/.*FFMPEG_LICENSE "\(.*\)"/\1/p' "$FF_OBJ/config.h")"
    echo "Configure: $(sed -n 's/.*FFMPEG_CONFIGURATION "\(.*\)"/\1/p' "$FF_OBJ/config.h")"
} > "$OUT/ffmpeg-license-evidence.txt"

cat "$OUT/ffmpeg-license-evidence.txt"
echo "SHA256: $(cut -d' ' -f1 "$OUT/SHA256.txt")"
echo "完成：$APP"
