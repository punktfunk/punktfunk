//! Virtual displays on this Mac's desktop, each for a few seconds. Runs only when asked:
//! `cargo test -p pf-vdisplay --test macos_displays -- --ignored [name]`.
//!
//! CoreGraphics keeps a process's view of the displays current only while an AppKit loop runs,
//! and a libtest binary runs none. Without one, a display made after another reads its size in
//! points and may never list. So this binary runs the loop on the main thread, as the host does,
//! and the checks on another thread.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use objc2_core_foundation::{
        kCFBooleanTrue, CFArray, CFBoolean, CFDictionary, CFRetained, CFString,
    };
    use objc2_core_graphics::{
        kCGDisplayShowDuplicateLowResolutionModes, CGDisplayBounds, CGDisplayCopyAllDisplayModes,
        CGDisplayCopyDisplayMode, CGDisplayIsActive, CGDisplayIsBuiltin, CGDisplayMirrorsDisplay,
        CGDisplayMode, CGDisplayModelNumber, CGDisplaySetDisplayMode, CGDisplayVendorNumber,
        CGGetOnlineDisplayList,
    };
    use pf_vdisplay::policy::Topology;
    use pf_vdisplay::{Compositor, DisplayKind, Glass, Mode, Screen, VirtualDisplay};

    type Check = (&'static str, fn());

    /// In run order. UHD displays come last: after a dense panel one once read its points.
    const CHECKS: [Check; 6] = [
        (
            "a_virtual_display_lives_exactly_as_long_as_its_output",
            a_virtual_display_lives_exactly_as_long_as_its_output,
        ),
        (
            "a_dense_panel_gets_two_pixels_to_a_point",
            a_dense_panel_gets_two_pixels_to_a_point,
        ),
        (
            "a_size_picked_in_system_settings_comes_back",
            a_size_picked_in_system_settings_comes_back,
        ),
        ("a_handheld_panel_comes_up", a_handheld_panel_comes_up),
        (
            "exclusive_mirrors_a_lit_builtin_panel",
            exclusive_mirrors_a_lit_builtin_panel,
        ),
        (
            "a_uhd_display_starts_extended_on_its_own",
            a_uhd_display_starts_extended_on_its_own,
        ),
    ];

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if !args
            .iter()
            .any(|a| a == "--ignored" || a == "--include-ignored")
        {
            println!("macos_displays: skipped; these add displays to the desktop. Pass --ignored.");
            return;
        }
        let names: Vec<String> = args.into_iter().filter(|a| !a.starts_with('-')).collect();
        let filter = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("pf_vdisplay=info"));
        let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
        std::thread::spawn(move || {
            let mut failed = 0;
            let picked = CHECKS
                .iter()
                .filter(|(name, _)| names.is_empty() || names.iter().any(|n| name.contains(n)));
            for (name, check) in picked {
                println!("check {name} ...");
                let ok = std::panic::catch_unwind(check).is_ok();
                failed += usize::from(!ok);
                println!("check {name} {}", if ok { "ok" } else { "FAILED" });
            }
            std::process::exit(if failed == 0 { 0 } else { 101 });
        });
        let mtm = objc2::MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        app.run();
    }

    fn mode(width: u32, height: u32, refresh_hz: u32) -> Mode {
        Mode {
            width,
            height,
            refresh_hz,
            refresh_mhz: refresh_hz * 1000,
        }
    }

    const KIND: DisplayKind = DisplayKind::Own(Compositor::MacOs);

    /// A fresh display manager that places its displays beside the others.
    fn extend() -> Box<dyn VirtualDisplay> {
        let mut screen = pf_vdisplay::open(Compositor::MacOs).expect("open");
        screen.set_topology(Some(Topology::Extend));
        screen
    }

    fn listed(id: u32) -> bool {
        let mut ids = [0u32; 32];
        let mut count = 0u32;
        // SAFETY: `ids` has room for 32 entries and `count` is a live local; the call keeps
        // neither pointer.
        unsafe { CGGetOnlineDisplayList(32, ids.as_mut_ptr(), &mut count) };
        ids[..count as usize].contains(&id)
    }

    /// Whether display `id` is a virtual display of the host's, by its vendor and product.
    fn ours(id: u32) -> bool {
        CGDisplayVendorNumber(id) == 0x7fff && CGDisplayModelNumber(id) == 0x5046
    }

    /// A built-in display kept online with its lid closed remains an exclusive mirror target.
    fn exclusive_mirrors_a_lit_builtin_panel() {
        let panel = pf_vdisplay::monitors::list(Compositor::MacOs)
            .expect("list displays")
            .into_iter()
            .find_map(|head| {
                let id = head.connector.parse::<u32>().ok()?;
                if !CGDisplayIsBuiltin(id) {
                    return None;
                }
                if CGDisplayIsActive(id) {
                    assert!(
                        head.enabled,
                        "the active built-in panel is available to capture"
                    );
                }
                Some(id)
            });
        let mut screen = pf_vdisplay::open(Compositor::MacOs).expect("open");
        screen.set_topology(Some(Topology::Exclusive));
        let start = std::time::Instant::now();
        let out = screen
            .create(&Screen::without_client(KIND, mode(3840, 2160, 120)))
            .expect("create");
        let id = out.cg_display.expect("display id");
        assert!(ours(id));
        if let Some(panel) = panel.filter(|&id| listed(id)) {
            assert_eq!(CGDisplayMirrorsDisplay(panel), id);
            println!("built-in panel mirrored after {:?}", start.elapsed());
        } else {
            println!("no built-in panel to mirror after {:?}", start.elapsed());
        }
        drop(out);
        assert!(!listed(id));
        if let Some(panel) = panel.filter(|&id| listed(id)) {
            assert_eq!(CGDisplayMirrorsDisplay(panel), 0);
        }
    }

    /// Makes a 1280x720 display, keeps it for the same mode, makes it again for the larger
    /// 1920x1080, changes that to 1600x900 in place, has a join share it, and checks each is
    /// gone once its last output drops.
    fn a_virtual_display_lives_exactly_as_long_as_its_output() {
        let at = |w, h| Screen::without_client(KIND, mode(w, h, 60));
        let mut screen = extend();
        let first = screen.create(&at(1280, 720)).expect("create");
        let id = first.cg_display.expect("display id");
        assert_eq!(first.preferred_mode.map(|m| (m.0, m.1)), Some((1280, 720)));
        assert!(ours(id), "the console hides it as one of ours");
        let again = screen.create(&at(1280, 720)).expect("same mode");
        assert_eq!(
            again.cg_display,
            Some(id),
            "the same mode keeps the display"
        );
        let bigger = screen.create(&at(1920, 1080)).expect("new mode");
        let id2 = bigger.cg_display.expect("display id");
        assert!(id2 != id && !listed(id), "a new mode replaces the display");
        assert_eq!(
            bigger.preferred_mode.map(|m| (m.0, m.1)),
            Some((1920, 1080))
        );
        let smaller = screen.create(&at(1600, 900)).expect("smaller mode");
        assert_eq!(
            smaller.cg_display,
            Some(id2),
            "a smaller mode keeps the display"
        );
        assert_eq!(
            smaller.preferred_mode.map(|m| (m.0, m.1)),
            Some((1600, 900))
        );
        let mut joiner = pf_vdisplay::open(Compositor::MacOs).expect("open");
        joiner.set_join_live(true);
        let joined = joiner.create(&at(1280, 720)).expect("join");
        assert_eq!(
            joined.cg_display,
            Some(id2),
            "a join shares the live display"
        );
        drop((first, again, bigger, smaller));
        assert!(listed(id2), "the joiner still holds it");
        drop(joined);
        assert!(!listed(id2));
    }

    /// Makes a display for a 10-inch tablet, picks the 150 % size as System Settings does, turns
    /// the tablet, then makes the display again: the stream keeps the tablet's size throughout,
    /// and the desktop the picked one. A 1080p display starts plain and offers a larger text.
    /// Saves scales in the host's config folder. Needs the SkyLight route.
    fn a_size_picked_in_system_settings_comes_back() {
        let points = |id: u32| {
            let size = CGDisplayBounds(id).size;
            (size.width as u32, size.height as u32)
        };
        let listed_modes = |id: u32| {
            // SAFETY: both are immutable constants, defined before any code runs.
            let (all, yes) = unsafe { (kCGDisplayShowDuplicateLowResolutionModes, kCFBooleanTrue) };
            let yes = yes.expect("a constant");
            let options = CFDictionary::<CFString, CFBoolean>::from_slices(&[all], &[yes]);
            // SAFETY: the options map a CFString to a CFBoolean, as the call documents.
            let modes = unsafe { CGDisplayCopyAllDisplayModes(id, Some(options.as_opaque())) };
            let modes = modes.expect("modes");
            // SAFETY: the call answers an array of CGDisplayMode.
            unsafe { CFRetained::cast_unchecked::<CFArray<CGDisplayMode>>(modes) }
        };
        let tablet = |width, height, mm| {
            let glass = Glass {
                picture: Some(mm),
                monitor: None,
            };
            Screen::resolve(KIND, mode(width, height, 60), Some([7; 32]), glass)
        };
        let (wide, tall) = (
            tablet(2560, 1600, (217, 136)),
            tablet(1600, 2560, (136, 217)),
        );
        let mut screen = extend();
        let first = screen.create(&wide).expect("create");
        let id = first.cg_display.expect("display id");
        assert_eq!(points(id), (1280, 800));
        let picked = (listed_modes(id).iter())
            .find(|m| CGDisplayMode::width(Some(m)) == 1707)
            .expect("the 150 % size is listed");
        // SAFETY: the mode is one this display lists.
        let err = unsafe { CGDisplaySetDisplayMode(id, Some(&picked), None) };
        assert_eq!(err.0, 0);
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(points(id), (1707, 1067));
        let turned = screen.create(&tall).expect("turn");
        let size = |out: &pf_vdisplay::VirtualOutput| out.preferred_mode.map(|m| (m.0, m.1));
        assert_eq!(size(&turned), Some((1600, 2560)));
        assert_eq!(points(turned.cg_display.expect("id")), (1067, 1707));
        drop((first, turned, screen));
        let again = extend().create(&wide).expect("create again");
        assert_eq!(size(&again), Some((2560, 1600)));
        assert_eq!(points(again.cg_display.expect("id")), (1707, 1067));
        drop(again);

        let hd = Screen::resolve(KIND, mode(1920, 1080, 60), Some([8; 32]), Glass::default());
        let hd = extend().create(&hd).expect("create");
        let id = hd.cg_display.expect("display id");
        let current = CGDisplayCopyDisplayMode(id).expect("a mode");
        assert_eq!(CGDisplayMode::pixel_width(Some(&current)), 1920, "plain");
        assert_eq!(points(id), (1920, 1080));
        assert!((listed_modes(id).iter()).any(|m| CGDisplayMode::width(Some(&m)) == 1280));
    }

    /// Makes displays as small as a handheld's 16:9 panel: each comes up as a display of its own.
    fn a_handheld_panel_comes_up() {
        for (width, height, picture) in [(1280, 720, (155, 87)), (1920, 1080, (133, 75))] {
            let glass = Glass {
                picture: Some(picture),
                monitor: None,
            };
            let asked = Screen::resolve(KIND, mode(width, height, 60), None, glass);
            let out = extend().create(&asked).expect("create");
            assert!(
                ours(out.cg_display.expect("display id")),
                "{width}x{height}"
            );
        }
    }

    /// Makes a 3840x2160 display at 120 Hz beside the others: it comes online as a display of
    /// the host's, mirroring none, rather than falling back to a mirror of another display.
    fn a_uhd_display_starts_extended_on_its_own() {
        let out = extend()
            .create(&Screen::without_client(KIND, mode(3840, 2160, 120)))
            .expect("create");
        let id = out.cg_display.expect("display id");
        assert!(ours(id), "a display of its own, not the mirror fallback");
        assert_eq!(out.preferred_mode.map(|m| (m.0, m.1)), Some((3840, 2160)));
        assert_eq!(CGDisplayMirrorsDisplay(id), 0, "extended, not mirroring");
        drop(out);
        assert!(!listed(id));
    }

    /// Makes a display for a 12.9-inch tablet, changes its mode in place, once for a smaller
    /// picture on the same glass, then makes one for a 27-inch 1080p monitor: a dense mode draws
    /// two pixels to a point, the others one. Needs the SkyLight route.
    fn a_dense_panel_gets_two_pixels_to_a_point() {
        // `screen`'s output at `width`x`height` for a picture `picture` millimetres large, its
        // pixels to a point and its points.
        let head = |screen: &mut Box<dyn VirtualDisplay>, picture, width, height| {
            let glass = Glass {
                picture: Some(picture),
                monitor: None,
            };
            let asked = Screen::resolve(KIND, mode(width, height, 60), None, glass);
            let out = screen.create(&asked).expect("create");
            let id = out.cg_display.expect("display id");
            assert_eq!(
                out.preferred_mode.map(|m| (m.0, m.1)),
                Some((width, height))
            );
            let current = CGDisplayCopyDisplayMode(id).expect("a mode");
            let scale = CGDisplayMode::pixel_width(Some(&current)) as f64
                / CGDisplayMode::width(Some(&current)) as f64;
            let points = CGDisplayBounds(id).size;
            (out, scale, (points.width as u32, points.height as u32))
        };
        let mut tablet = extend();
        let (first, scale, points) = head(&mut tablet, (262, 197), 2732, 2048);
        assert_eq!((scale, points), (2.0, (1366, 1024)));
        let (smaller, scale, points) = head(&mut tablet, (262, 197), 2048, 1536);
        assert_eq!(smaller.cg_display, first.cg_display, "changed in place");
        assert_eq!((scale, points), (2.0, (1024, 768)));
        // A window of 1600x1200 on that glass is as dense as the glass: at the first size the
        // same pixels read 1.
        let (window, scale, points) = head(&mut tablet, (153, 115), 1600, 1200);
        assert_eq!(window.cg_display, first.cg_display, "changed in place");
        assert_eq!((scale, points), (2.0, (800, 600)));
        let (coarse, scale, points) = head(&mut tablet, (262, 197), 1366, 1024);
        assert_eq!(coarse.cg_display, first.cg_display, "changed in place");
        assert_eq!((scale, points), (1.0, (1366, 1024)));
        drop((first, smaller, window, coarse));
        let (_desk, scale, points) = head(&mut extend(), (598, 336), 1920, 1080);
        assert_eq!((scale, points), (1.0, (1920, 1080)));
    }
}
