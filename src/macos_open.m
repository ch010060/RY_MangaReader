// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// macOS：從 Finder 雙擊、「打開檔案的應用程式」、拖到 Dock 圖示開檔時，
// 系統送的是 Apple Event（odoc），不是命令列參數。winit 不處理這個事件，
// 所以在 applicationWillFinishLaunching 時自己接手，把路徑交給 Rust。
#import <Cocoa/Cocoa.h>
#include <stdbool.h>
#include <string.h>

bool ry_trash_item(const char *path) {
    @autoreleasepool {
        NSString *name = [[NSFileManager defaultManager]
            stringWithFileSystemRepresentation:path length:strlen(path)];
        if (name == nil) {
            return false;
        }
        return [[NSFileManager defaultManager] trashItemAtURL:[NSURL fileURLWithPath:name]
            resultingItemURL:NULL error:NULL];
    }
}

typedef void (*ry_open_cb)(const char *path);
static ry_open_cb g_cb;

@interface RYOpenHandler : NSObject
@end

@implementation RYOpenHandler
- (void)handleOpen:(NSAppleEventDescriptor *)event withReply:(NSAppleEventDescriptor *)reply {
    NSAppleEventDescriptor *list = [event paramDescriptorForKeyword:keyDirectObject];
    for (NSInteger i = 1; i <= [list numberOfItems]; i++) {
        // 系統可能送 bookmark / alias / file URL，fileURLValue 都能轉成路徑
        NSURL *url = [[list descriptorAtIndex:i] fileURLValue];
        if (url.isFileURL && g_cb) g_cb(url.path.fileSystemRepresentation);
    }
}
@end

void ry_install_open_handler(ry_open_cb cb) {
    static RYOpenHandler *handler;
    g_cb = cb;
    handler = [RYOpenHandler new];
    // AppKit 會在這之前裝好自己的預設 handler，所以要在 WillFinishLaunching 時覆蓋
    [[NSNotificationCenter defaultCenter]
        addObserverForName:NSApplicationWillFinishLaunchingNotification
                    object:nil
                     queue:nil
                usingBlock:^(__unused NSNotification *note) {
                    [[NSAppleEventManager sharedAppleEventManager]
                        setEventHandler:handler
                            andSelector:@selector(handleOpen:withReply:)
                          forEventClass:kCoreEventClass
                             andEventID:kAEOpenDocuments];
                }];
}
