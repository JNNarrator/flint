// macOS 27 AppKit bug workaround: _NSTouchBarFinderObservation invalidate.
//
// The touch bar finder removes KVO observers in -invalidate; after a window
// teardown / activation churn the observer is sometimes no longer registered
// and removeObserver: raises NSRangeException, which AppKit does not catch
// and the process aborts. Swallow that exception at this one call site:
// the finder is done with this observation either way.
//
// Built only on macOS (see build.rs); the Rust side calls
// flint_install_touchbar_guard() once at startup.

#import <Foundation/Foundation.h>
#import <objc/runtime.h>
#import <stdio.h>

static IMP flint_original_invalidate;

static void flint_safe_invalidate(id self, SEL _cmd) {
    @try {
        ((void (*)(id, SEL))flint_original_invalidate)(self, _cmd);
    } @catch (NSException *exception) {
        (void)exception;
        fprintf(stderr, "flint: ignored touch bar observation exception\n");
    }
}

int flint_install_touchbar_guard(void) {
    Class cls = NSClassFromString(@"_NSTouchBarFinderObservation");
    if (cls == Nil) {
        return 0;
    }
    Method method = class_getInstanceMethod(cls, @selector(invalidate));
    if (method == NULL) {
        return 0;
    }
    IMP current = method_getImplementation(method);
    if (current == (IMP)flint_safe_invalidate) {
        return 1;
    }
    flint_original_invalidate = current;
    method_setImplementation(method, (IMP)flint_safe_invalidate);
    return 1;
}
