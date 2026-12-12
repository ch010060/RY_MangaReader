// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#import <Foundation/Foundation.h>
#import <ImageIO/ImageIO.h>
#import <CoreGraphics/CoreGraphics.h>

bool ry_jpeg_thumbnail(const uint8_t *bytes, size_t len, uint32_t width, uint32_t height,
                       uint8_t *output, uint32_t outWidth, uint32_t outHeight) {
    @autoreleasepool {
        NSData *data = [NSData dataWithBytesNoCopy:(void *)bytes length:len freeWhenDone:NO];
        CGImageSourceRef src = CGImageSourceCreateWithData((__bridge CFDataRef)data, NULL);
        if (!src) return false;

        // Only decode when both readers agree on the format and bounded dimensions.
        NSDictionary *props = CFBridgingRelease(CGImageSourceCopyPropertiesAtIndex(src, 0, NULL));
        if (![(__bridge NSString *)CGImageSourceGetType(src) isEqualToString:@"public.jpeg"] ||
            [props[(id)kCGImagePropertyPixelWidth] unsignedLongLongValue] != width ||
            [props[(id)kCGImagePropertyPixelHeight] unsignedLongLongValue] != height) {
            CFRelease(src);
            return false;
        }
        // Ignore embedded previews and EXIF orientation, like the full JPEG reader.
        NSDictionary *options = @{
            (id)kCGImageSourceCreateThumbnailFromImageAlways: @YES,
            (id)kCGImageSourceCreateThumbnailWithTransform: @NO,
            (id)kCGImageSourceThumbnailMaxPixelSize: @(MAX(outWidth, outHeight)),
            (id)kCGImageSourceShouldCacheImmediately: @YES,
        };
        CGImageRef image = CGImageSourceCreateThumbnailAtIndex(src, 0, (__bridge CFDictionaryRef)options);
        CFRelease(src);
        if (!image) return false;

        CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        CGContextRef ctx = space ? CGBitmapContextCreate(output, outWidth, outHeight, 8,
            (size_t)outWidth * 4, space, kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big) : NULL;
        if (space) CGColorSpaceRelease(space);
        if (!ctx) {
            CGImageRelease(image);
            return false;
        }
        CGContextDrawImage(ctx, CGRectMake(0, 0, outWidth, outHeight), image);
        CGContextRelease(ctx);
        CGImageRelease(image);
        return true;
    }
}
