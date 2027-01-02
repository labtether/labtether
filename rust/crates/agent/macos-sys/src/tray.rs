//! An icon in the menu bar with a menu on the right click, for an app without a Dock icon.
//! Everything here belongs to the main thread; away from it the functions do nothing.
//!
//! Places are in points from the top left corner of the first display, with `y` downwards.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSApplicationDidBecomeActiveNotification, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventType, NSMenu, NSMenuItem, NSPanel, NSSquareStatusItemLength,
    NSStatusBar, NSStatusBarButton, NSStatusItem,
};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSNotificationCenter,
    NSNotificationSuspensionBehavior, NSPoint, NSRect, NSString,
};

pub use crate::tray_icon::Icon;
use crate::tray_icon::picture;
pub use crate::tray_place::{Place, Screen, screens};
use crate::tray_place::{from_top, on_screen_of};

/// How long the menu waits for the end of the click that opens it, and how often it looks.
const LONGEST_CLICK: Duration = Duration::from_secs(1);
const CLICK_STEP: f64 = 0.03;
/// How many seconds an entry of the menu waits for the app to be in front.
const LONGEST_WAY_TO_FRONT: f64 = 0.5;
/// A new icon is somewhere else until macOS has put it between the others. It is at home when it
/// was at the same place for so many looks, or after the longest time.
const LOOKS: u8 = 4;
const BETWEEN_LOOKS: f64 = 0.1;
const LONGEST_WAY_HOME: Duration = Duration::from_secs(3);
/// Points between the icon and its menu.
const MENU_GAP: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    /// A click on the icon, which is there.
    Pressed(Place),
    /// An entry of the menu, counted from 0.
    Chosen(usize),
    /// A start of this app asked for the one that has the icon, which is at its place.
    Called,
}

pub struct Entry {
    pub title: &'static str,
    /// The key that goes with Cmd while the menu is open. Empty for none.
    pub key: &'static str,
    /// The app is in front before the entry is told. A window that opens earlier stays without
    /// the keyboard.
    pub opens_window: bool,
}

struct Inside {
    act: Box<dyn Fn(Act)>,
    item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    open_windows: Vec<bool>,
    /// An entry that waits for the app to be in front.
    waiting: Cell<Option<usize>>,
    /// The click that opens the menu.
    pressed_at: Cell<Option<Instant>>,
    since: Instant,
    /// Where the icon was at the last look, and how often in a row.
    seen: Cell<(Option<Place>, u8)>,
}

define_class!(
    // SAFETY: `NSObject` asks nothing of the classes below it, and `Target` has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Inside]
    struct Target;

    impl Target {
        #[unsafe(method(pressed:))]
        fn pressed(&self, _: Option<&AnyObject>) {
            self.icon_was_pressed();
        }

        #[unsafe(method(chosen:))]
        fn chosen(&self, entry: &NSMenuItem) {
            if let Ok(number) = usize::try_from(entry.tag()) {
                self.entry_was_chosen(number);
            }
        }

        #[unsafe(method(late))]
        fn late(&self) {
            self.tell_waiting();
        }

        #[unsafe(method(active:))]
        fn active(&self, _: &NSNotification) {
            give_keyboard_to_window(self.mtm());
            self.tell_waiting();
        }

        #[unsafe(method(called:))]
        fn called(&self, _: &NSNotification) {
            self.ivars().seen.set((None, 0));
            self.look_at_icon();
        }

        #[unsafe(method(menu))]
        fn menu(&self) {
            self.open_menu();
        }

        #[unsafe(method(look))]
        fn look(&self) {
            self.look_at_icon();
        }
    }
);

impl Target {
    fn entry_was_chosen(&self, number: usize) {
        let (inside, app) = (self.ivars(), NSApplication::sharedApplication(self.mtm()));
        inside.waiting.set(Some(number));
        if app.isActive() || inside.open_windows.get(number) != Some(&true) {
            return self.tell_waiting();
        }
        to_front(self.mtm());
        let nothing = None::<&AnyObject>;
        // SAFETY: `late` is a method above, and the run loop keeps this object until then.
        unsafe {
            msg_send![self, performSelector: sel!(late), withObject: nothing, afterDelay: LONGEST_WAY_TO_FRONT]
        }
    }

    /// The menu opens when the click is over. Inside of the click, macOS never hears of its end
    /// and loses the next one.
    fn open_menu_soon(&self) {
        let nothing = None::<&AnyObject>;
        // SAFETY: `menu` is a method above, and the run loop keeps this object until then.
        unsafe {
            msg_send![self, performSelector: sel!(menu), withObject: nothing, afterDelay: CLICK_STEP]
        }
    }

    fn open_menu(&self) {
        let (inside, mtm) = (self.ivars(), self.mtm());
        let Some(pressed_at) = inside.pressed_at.get() else {
            return;
        };
        if NSEvent::pressedMouseButtons() != 0 && pressed_at.elapsed() < LONGEST_CLICK {
            return self.open_menu_soon();
        }
        inside.pressed_at.set(None);
        let Some(button) = inside.item.button(mtm) else {
            return;
        };
        button.highlight(true);
        let under = NSPoint::new(0.0, button.bounds().size.height + MENU_GAP);
        let menu = &inside.menu;
        menu.popUpMenuPositioningItem_atLocation_inView(None, under, Some(&button));
        button.highlight(false);
    }

    fn look_at_icon(&self) {
        let inside = self.ivars();
        let (last, times) = inside.seen.get();
        let now = icon_place();
        let times = if now.is_some() && now == last {
            times + 1
        } else {
            1
        };
        if times >= LOOKS || inside.since.elapsed() > LONGEST_WAY_HOME {
            return (inside.act)(Act::Called);
        }
        inside.seen.set((now, times));
        let nothing = None::<&AnyObject>;
        // SAFETY: `look` is a method above, and the run loop keeps this object until then.
        unsafe {
            msg_send![self, performSelector: sel!(look), withObject: nothing, afterDelay: BETWEEN_LOOKS]
        }
    }

    fn tell_waiting(&self) {
        if let Some(number) = self.ivars().waiting.take() {
            (self.ivars().act)(Act::Chosen(number));
        }
    }

    fn icon_was_pressed(&self) {
        let (inside, mtm) = (self.ivars(), self.mtm());
        let Some(button) = inside.item.button(mtm) else {
            return;
        };
        let event = NSApplication::sharedApplication(mtm).currentEvent();
        let kind = event.as_ref().map(|event| event.r#type());
        let with_control = event.as_ref().is_some_and(|event| {
            let held = event.modifierFlags();
            held.contains(NSEventModifierFlags::Control)
        });
        let is_mouse = matches!(
            kind,
            Some(NSEventType::LeftMouseDown | NSEventType::RightMouseDown)
        );
        if kind == Some(NSEventType::RightMouseDown) || (is_mouse && with_control) {
            close_panel();
            self.ivars().pressed_at.set(Some(Instant::now()));
            return self.open_menu_soon();
        }
        let Some(place) = place_of(&button, mtm) else {
            return;
        };
        let pointer = is_mouse.then(|| {
            from_top(
                NSRect {
                    origin: NSEvent::mouseLocation(),
                    ..NSRect::ZERO
                },
                mtm,
            )
        });
        let place = match pointer {
            Some(at) => on_screen_of(place, (at.x, at.y), &screens()),
            None => place,
        };
        (inside.act)(Act::Pressed(place));
    }
}

#[allow(deprecated)] // The new call leaves it to the other app whether this one comes to the front.
fn to_front(mtm: MainThreadMarker) {
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
}

/// For after a question of macOS, which leaves another app in front. From any thread.
pub fn come_back() {
    DispatchQueue::main().exec_async(|| {
        if let Some(mtm) = MainThreadMarker::new() {
            to_front(mtm);
        }
    });
}

/// A window that opens while this app is not in front yet stays without the keyboard, also when
/// the app is in front a moment later.
fn give_keyboard_to_window(mtm: MainThreadMarker) {
    let windows = NSApplication::sharedApplication(mtm).windows();
    let window = windows.iter().find(|window| {
        window.isVisible()
            && window.canBecomeMainWindow()
            && !window.isKindOfClass(NSPanel::class())
    });
    if let Some(window) = window.filter(|window| !window.isKeyWindow()) {
        window.makeKeyAndOrderFront(None);
    }
}

thread_local! {
    static BUTTON: RefCell<Option<Weak<NSStatusBarButton>>> = const { RefCell::new(None) };
}

/// The icon is in the menu bar until this is dropped.
pub struct Tray {
    target: Retained<Target>,
    /// Sees the clicks in other programs.
    monitor: Option<Retained<AnyObject>>,
}

impl Tray {
    /// `call_name` is what [`call`] uses. `None` away from the main thread, or when macOS gives
    /// no icon.
    pub fn new(entries: &[Entry], call_name: &str, act: impl Fn(Act) + 'static) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
        let button = item.button(mtm)?;
        let inside = Inside {
            act: Box::new(act),
            item,
            menu: NSMenu::new(mtm),
            open_windows: entries.iter().map(|entry| entry.opens_window).collect(),
            waiting: Cell::new(None),
            pressed_at: Cell::new(None),
            since: Instant::now(),
            seen: Cell::new((None, 0)),
        };
        let target = Target::alloc(mtm).set_ivars(inside);
        // SAFETY: `init` of `NSObject` takes nothing and gives this object back.
        let target: Retained<Target> = unsafe { msg_send![super(target), init] };
        for (number, entry) in entries.iter().enumerate() {
            let line = menu_item(entry, number, &target, mtm);
            target.ivars().menu.addItem(&line);
        }
        // SAFETY: the target has the method below, and `Tray` keeps it as long as the icon.
        unsafe { button.setTarget(Some(&target)) };
        // SAFETY: `pressed:` takes one object, as actions do.
        unsafe { button.setAction(Some(sel!(pressed:))) };
        // On the way down, like the other icons there.
        button.sendActionOn(NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown);
        BUTTON.set(Some(Weak::from_retained(&button)));
        let center = NSDistributedNotificationCenter::defaultCenter();
        // SAFETY: `called:` takes a notification. The center forgets an observer that is gone.
        unsafe {
            center.addObserver_selector_name_object_suspensionBehavior(
                &target,
                sel!(called:),
                Some(&NSString::from_str(call_name)),
                None,
                // Otherwise an app that is not in front hears of it later.
                NSNotificationSuspensionBehavior::DeliverImmediately,
            );
        }
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: a constant of AppKit that is there as long as the program.
        let active = unsafe { NSApplicationDidBecomeActiveNotification };
        // SAFETY: `active:` takes a notification. The center forgets an observer that is gone.
        unsafe {
            center.addObserver_selector_name_object(&target, sel!(active:), Some(active), None);
        }
        let presses =
            NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        // A click in the menu bar takes the keyboard from nobody, so the panel would stay.
        let close = RcBlock::new(|_: NonNull<NSEvent>| close_panel());
        let monitor = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(presses, &close);
        Some(Self { target, monitor })
    }

    /// Changes the icon, and the words under the pointer and for VoiceOver.
    pub fn show(&self, icon: Icon, words: &str) {
        let Some(button) = self.target.ivars().item.button(self.target.mtm()) else {
            return;
        };
        let words = NSString::from_str(words);
        button.setImage(Some(&picture(icon)));
        button.setToolTip(Some(&words));
        button.setAccessibilityLabel(Some(&words));
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if let Some(monitor) = &self.monitor {
            // SAFETY: this is the monitor that macOS gave, and it is taken away once.
            unsafe { NSEvent::removeMonitor(monitor) };
        }
        NSStatusBar::systemStatusBar().removeStatusItem(&self.target.ivars().item);
    }
}

fn menu_item(
    entry: &Entry,
    number: usize,
    target: &Target,
    mtm: MainThreadMarker,
) -> Retained<NSMenuItem> {
    let (title, key) = (
        NSString::from_str(entry.title),
        NSString::from_str(entry.key),
    );
    let action = Some(sel!(chosen:));
    let line = NSMenuItem::alloc(mtm);
    // SAFETY: `chosen:` takes the entry that was chosen.
    let line =
        unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(line, &title, action, &key) };
    // SAFETY: the target has the method above. It owns the menu, so it lives longer.
    unsafe { line.setTarget(Some(target)) };
    line.setTag(number as isize);
    line
}

/// Asks the app that has the icon already to show itself. Programs of this person can do that too,
/// so it must not do more than a click does.
pub fn call(name: &str) {
    let center = NSDistributedNotificationCenter::defaultCenter();
    let name = NSString::from_str(name);
    // SAFETY: there is no dictionary whose types could be wrong.
    unsafe {
        center.postNotificationName_object_userInfo_deliverImmediately(&name, None, None, true);
    }
}

/// Takes a panel of this app that has the keyboard off the screen. It hears that the keyboard is
/// gone, as after a click in another window.
pub fn close_panel() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let window = NSApplication::sharedApplication(mtm).keyWindow();
    if let Some(panel) = window.and_then(|window| window.downcast::<NSPanel>().ok()) {
        panel.orderOut(None);
    }
}

/// Where the icon is, once macOS has put it into the menu bar.
pub fn icon_place() -> Option<Place> {
    let mtm = MainThreadMarker::new()?;
    let button = BUTTON.with_borrow(|button| button.as_ref().and_then(Weak::load))?;
    let place = place_of(&button, mtm)?;
    let (x, y) = place.middle();
    screens()
        .iter()
        .any(|screen| screen.whole.holds(x, y))
        .then_some(place)
}

fn place_of(button: &NSStatusBarButton, mtm: MainThreadMarker) -> Option<Place> {
    let window = button.window()?;
    let in_window = button.convertRect_toView(button.bounds(), None);
    Some(from_top(window.convertRectToScreen(in_window), mtm))
}
