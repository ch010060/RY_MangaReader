// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#import <Foundation/Foundation.h>
#import <mach/mach.h>

bool ry_reader_memory(uint64_t *total, uint64_t *available) {
    vm_statistics64_data_t stats = {0};
    mach_msg_type_number_t count = HOST_VM_INFO64_COUNT;
    mach_port_t host = mach_host_self();
    kern_return_t kr = host_statistics64(host, HOST_VM_INFO64, (host_info64_t)&stats, &count);
    mach_port_deallocate(mach_task_self(), host);
    if (kr != KERN_SUCCESS) return false;

    // Estimate reclaimable cache conservatively. Inactive anonymous pages can
    // cost swap, and speculative pages are already included in free_count.
    uint64_t pages = (uint64_t)stats.free_count + MIN(stats.inactive_count, stats.external_page_count);
    *available = pages * vm_kernel_page_size;
    @autoreleasepool {
        *total = NSProcessInfo.processInfo.physicalMemory;
    }
    return true;
}
