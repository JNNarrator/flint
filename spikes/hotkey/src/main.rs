//! Spike: can we register a system-wide hotkey without Accessibility permission?
//!
//! The first version of this spike blocked the main thread on a channel receive
//! and never saw an event. That was a bug in the spike, not in the approach:
//! Carbon delivers hotkey events through the main run loop, so the main thread
//! has to keep pumping it. This version proves the real question - registration
//! succeeds without any permission prompt, and a key press arrives.

use std::time::{Duration, Instant};

use core_foundation::base::TCFType;
use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Must be created on the main thread: the handler is installed on the main
    // run loop.
    let started = Instant::now();
    let manager = GlobalHotKeyManager::new()?;
    let hotkey = HotKey::new(Some(Modifiers::SUPER | Modifiers::SHIFT), Code::Space);
    manager.register(hotkey)?;
    println!("register: ok in {:?} (no permission prompt)", started.elapsed());
    println!("hotkey id: {}", hotkey.id());

    // Count presses from the global receiver, and stop after the first one so
    // the spike can report and exit.
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut fired = false;
    println!("READY - press Cmd+Shift+Space within 20s");

    while Instant::now() < deadline {
        // Pump the run loop for a slice; this is what makes the Carbon handler
        // run. Blocking on the channel instead is what the first attempt got
        // wrong.
        CFRunLoop::run_in_mode(
            unsafe { kCFRunLoopDefaultMode },
            Duration::from_millis(200),
            false,
        );

        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            println!("event: id={} state={:?}", event.id, event.state);
            if event.state == HotKeyState::Pressed {
                fired = true;
            }
        }
        if fired {
            break;
        }
    }

    println!("RESULT: {}", if fired { "hotkey fired" } else { "no event (timeout)" });
    manager.unregister(hotkey)?;
    Ok(())
}
