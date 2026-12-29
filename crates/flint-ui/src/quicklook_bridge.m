// Objective-C bridge for QLPreviewPanel — callable from Rust via FFI.
// One data-source object lives until the panel closes; the shared panel drives
// display. Note: QLPreviewPanel can dismiss itself (Esc, app resigning active),
// so `flint_quicklook_is_open` reads the panel's real visibility, not a flag.

#import <Foundation/Foundation.h>
#import <QuickLookUI/QuickLookUI.h>

@interface SpikeDataSource : NSObject <QLPreviewPanelDataSource>
@property(nonatomic, copy) NSArray<NSURL *> *urls;
@end

@implementation SpikeDataSource
- (NSInteger)numberOfPreviewItemsInPreviewPanel:(nullable QLPreviewPanel *)panel {
    return self.urls.count;
}
- (id <QLPreviewItem>)previewPanel:(QLPreviewPanel *)panel previewItemAtIndex:(NSInteger)index {
    return [self.urls objectAtIndexedSubscript:index];
}
@end

static SpikeDataSource *_ds = nil;

void flint_quicklook_open(const char *path) {
    SpikeDataSource *ds = [[SpikeDataSource alloc] init];
    ds.urls = @[[[NSURL alloc] initFileURLWithPath:[NSString stringWithUTF8String:path]]];
    _ds = ds;

    QLPreviewPanel *panel = [QLPreviewPanel sharedPreviewPanel];
    if (!panel) return;
    panel.dataSource = ds;
    [panel reloadData];
    [panel makeKeyAndOrderFront:nil];
}

void flint_quicklook_close(void) {
    if (![QLPreviewPanel sharedPreviewPanelExists]) return;
    [[QLPreviewPanel sharedPreviewPanel] orderOut:nil];
    _ds = nil;
}

BOOL flint_quicklook_is_open(void) {
    if (![QLPreviewPanel sharedPreviewPanelExists]) return NO;
    return [QLPreviewPanel sharedPreviewPanel].isVisible;
}
