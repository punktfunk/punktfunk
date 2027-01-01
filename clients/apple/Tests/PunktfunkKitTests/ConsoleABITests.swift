import XCTest

#if canImport(Metal)
import Metal
import PunktfunkCore
@testable import PunktfunkKit

/// The console's C ABI end to end, the way the Swift host drives it: built over this process's
/// Metal device and queue, drawing into a texture Swift owns.
final class ConsoleABITests: XCTestCase {
    private var device: MTLDevice!
    private var queue: MTLCommandQueue!
    private var console: OpaquePointer!

    override func setUpWithError() throws {
        guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue() else {
            throw XCTSkip("no Metal device available in this environment")
        }
        self.device = device
        self.queue = queue
        console = try XCTUnwrap(
            punktfunk_console_new(
                #"{"device_name": "Test", "gpu_cache_bytes": 0, "settings": {}}"#,
                Unmanaged.passUnretained(device).toOpaque(),
                Unmanaged.passUnretained(queue).toOpaque()))
    }

    override func tearDown() {
        punktfunk_console_free(console)
        console = nil
    }

    /// Home, drawn into an offscreen BGRA texture and read back after Skia's submit.
    func testDrawsHomeIntoATexture() throws {
        let (width, height) = (640, 360)
        let desc = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm, width: width, height: height, mipmapped: false)
        desc.usage = [.renderTarget, .shaderRead]
        desc.storageMode = .private
        let texture = try XCTUnwrap(device.makeTexture(descriptor: desc))
        XCTAssertTrue(
            punktfunk_console_frame(
                console, Unmanaged.passUnretained(texture).toOpaque(), UInt32(width),
                UInt32(height), PunktfunkInsets(), 0))

        // Skia's work is on `queue`; a blit committed after it reads the finished frame.
        let bytesPerRow = width * 4
        let buffer = try XCTUnwrap(
            device.makeBuffer(length: bytesPerRow * height, options: .storageModeShared))
        let commands = try XCTUnwrap(queue.makeCommandBuffer())
        let blit = try XCTUnwrap(commands.makeBlitCommandEncoder())
        blit.copy(
            from: texture, sourceSlice: 0, sourceLevel: 0, sourceOrigin: MTLOrigin(),
            sourceSize: MTLSize(width: width, height: height, depth: 1), to: buffer,
            destinationOffset: 0, destinationBytesPerRow: bytesPerRow,
            destinationBytesPerImage: bytesPerRow * height)
        blit.endEncoding()
        commands.commit()
        commands.waitUntilCompleted()
        let pixels = UnsafeBufferPointer(
            start: buffer.contents().bindMemory(to: UInt32.self, capacity: width * height),
            count: width * height)
        XCTAssertGreaterThan(Set(pixels).count, 100, "Home paints a backdrop and text, not a flat fill")
    }

    /// What a TV binds its Menu button on: on a tab the press is the system's, and on a card
    /// or a screen deeper it is the console's. Screens arrive and leave on a spring, so this
    /// runs the frames that carry it, the way the display link does.
    func testRootIsWhereBackLeaves() throws {
        let texture = try offscreen(width: 320, height: 180)
        XCTAssertFalse(punktfunk_console_at_root(console), "a focused card is under its tab")
        // With no hosts, focus starts on Add Host; OK opens it, so Back has somewhere to go.
        XCTAssertTrue(punktfunk_console_menu(console, 4, 1))
        draw(texture, frames: 20)
        XCTAssertFalse(punktfunk_console_at_root(console), "a pushed screen is not the root")
        // Backing out can take more than one press — a field may claim the first — so what
        // matters is that Back stays the console's until it is home again.
        for _ in 0..<4 where !punktfunk_console_at_root(console) {
            XCTAssertTrue(punktfunk_console_menu(console, 5, 1), "Back is the console's here")
            draw(texture, frames: 20)
        }
        XCTAssertTrue(punktfunk_console_at_root(console), "Back walks back to the root")
    }

    /// The format this platform's console layer holds, which is what the glass hands over.
    func testDrawsIntoTheLayerFormat() throws {
        let texture = try offscreen(width: 320, height: 180, format: consoleDrawable)
        XCTAssertTrue(
            punktfunk_console_frame(
                console, Unmanaged.passUnretained(texture).toOpaque(), UInt32(texture.width),
                UInt32(texture.height), PunktfunkInsets(), 0),
            "Skia wraps a \(consoleDrawable.rawValue) drawable")
    }

    /// A console that is not idle wants every frame, and an empty command bus hands over nothing.
    func testABusyConsoleWantsFramesAndAnEmptyBusDrainsNothing() throws {
        let texture = try offscreen(width: 320, height: 180)
        XCTAssertTrue(punktfunk_console_wants_frame(console, 320, 180), "nothing drawn yet")
        draw(texture, frames: 1)
        XCTAssertTrue(punktfunk_console_wants_frame(console, 320, 180), "idle only after a minute without input")
        XCTAssertTrue(punktfunk_console_wants_frame(console, 640, 360), "a new size draws")
        XCTAssertNil(punktfunk_console_drain_cmds(console))
    }

    private func offscreen(
        width: Int, height: Int, format: MTLPixelFormat = .bgra8Unorm
    ) throws -> MTLTexture {
        let desc = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: format, width: width, height: height, mipmapped: false)
        desc.usage = [.renderTarget, .shaderRead]
        desc.storageMode = .private
        return try XCTUnwrap(device.makeTexture(descriptor: desc))
    }

    /// Frames at roughly a display's cadence: the springs advance on the clock, not on calls.
    private func draw(_ texture: MTLTexture, frames: Int) {
        for _ in 0..<frames {
            _ = punktfunk_console_frame(
                console, Unmanaged.passUnretained(texture).toOpaque(),
                UInt32(texture.width), UInt32(texture.height), PunktfunkInsets(), 0)
            Thread.sleep(forTimeInterval: 1.0 / 60)
        }
    }

    /// What the console raised since the last call.
    private func raised() -> [String] {
        var events: [String] = []
        while let raw = punktfunk_console_next_event(console) {
            events.append(String(cString: raw))
            punktfunk_console_string_free(raw)
        }
        return events
    }

    /// ⧉ and the triggers do nothing on a page with no use for them, as an unknown code does.
    /// None of them is the system's. All that a new console raises over them is what has focus,
    /// once, for VoiceOver.
    func testAKeyThePageHasNoUseForIsStillTheConsoles() {
        let page: [ConsoleBridge.Menu] = [.view, .pageBack, .pageForward]
        for code in page.map(\.rawValue) + [99] {
            XCTAssertTrue(punktfunk_console_menu(console, code, 1), "code \(code)")
        }
        let events = raised()
        XCTAssertEqual(events.count, 1, "events: \(events)")
        XCTAssertTrue(events.allSatisfy { $0.hasPrefix(#"{"announce":"#) }, "events: \(events)")
        XCTAssertFalse(punktfunk_console_at_root(console), "focus stays on the card")
    }

    /// A pad's Back on a card climbs to its tab, and Back there raises no Quit: where the app
    /// can quit the console asks first, and where it cannot the press is the system's
    /// (`at_root` hands Menu to tvOS).
    func testBackClimbsToTheTabAndRaisesNoQuit() {
        XCTAssertTrue(punktfunk_console_menu(console, 5, 1), "Back on a card is the console's")
        XCTAssertTrue(punktfunk_console_at_root(console), "and lands on the tab")
        XCTAssertTrue(punktfunk_console_menu(console, 5, 1))
        let events = raised()
        XCTAssertFalse(events.contains(#"{"action":"Quit"}"#), "events: \(events)")
    }

    #if os(macOS)
    /// The Mac view owns a mouse-moved tracking area: AppKit delivers hover nowhere else.
    @MainActor
    func testTheMacViewTracksMouseMoves() throws {
        let bridge = try XCTUnwrap(ConsoleBridge(
            options: #"{"device_name": "Test", "gpu_cache_bytes": 0, "settings": {}}"#,
            device: device, queue: queue))
        let view = ConsoleMetalView(bridge: bridge, device: device, queue: queue, delegate: nil)
        view.updateTrackingAreas()
        XCTAssertTrue(view.trackingAreas.contains { $0.options.contains(.mouseMoved) })
    }
    #endif

    /// A Mac's window opens a second side for the keyboard, and its console's map answers through
    /// the bridge; every other Apple device keeps one side.
    @MainActor
    func testOnlyAMacWindowSplits() throws {
        let mac = SidesBridge(mac: true)
        mac.step(["event": "size", "w": 800, "h": 600])
        let opened = try XCTUnwrap(mac.step(["event": "open"]))
        XCTAssertEqual(opened.sides.map(\.rect), [[0, 0, 400, 600], [400, 0, 400, 600]])
        XCTAssertEqual(opened.opened?.side, 1)
        XCTAssertNil(opened.rest)
        let bridge = try XCTUnwrap(ConsoleBridge(
            options: #"{"device_name": "Test", "gpu_cache_bytes": 0, "settings": {}}"#,
            device: device, queue: queue))
        bridge.setSides(mac, side: 0)
        bridge.openMap(mac, for: .keyboard)
        XCTAssertEqual(bridge.mapWho, .keyboard)
        XCTAssertNil(bridge.takeMap(mac), "nothing answered yet")
        let one = SidesBridge(mac: false)
        XCTAssertEqual(one.step(["event": "open"])?.sides.count, 1)
        XCTAssertNotNil(SidesBridge.words?.title)
    }

    /// A map over a stream hears only the controller it was opened for, by its wire pad; a
    /// map for the keyboard hears any Back, and one whose controller rests hears nothing.
    func testAMapHearsOnlyTheControllerItWasOpenedFor() {
        let rows: [(ConsoleBridge.MapWho, UInt32?, UInt32?, Bool)] = [
            (.pad(7), 1, 1, true),
            (.pad(7), 0, 1, false),
            (.pad(7), nil, 1, false),
            (.pad(7), 1, nil, false),
            (.keyboard, 1, 1, false),
            (.none, 0, 0, false),
        ]
        for (who, press, index, hears) in rows {
            XCTAssertEqual(who.hears(press: press, index: index), hears, "\(who) \(String(describing: press))")
        }
        XCTAssertTrue(ConsoleBridge.MapWho.keyboard.hears(press: 1, index: nil, back: true))
        XCTAssertFalse(ConsoleBridge.MapWho.pad(7).hears(press: 0, index: 1, back: true))
    }

    /// With nothing typed into its prompt, the console hands over nothing and writes nothing;
    /// a NULL buffer is refused, not written through.
    @MainActor
    func testAConsoleWithNoPasswordHandsOverNothing() throws {
        var buffer = [UInt8](repeating: 7, count: Int(PUNKTFUNK_CONSOLE_UNLOCK_MAX))
        var stay = true
        XCTAssertEqual(punktfunk_console_take_unlock(console, &buffer, UInt(buffer.count), &stay), 0)
        XCTAssertTrue(buffer.allSatisfy { $0 == 7 } && stay)
        XCTAssertEqual(punktfunk_console_take_unlock(console, nil, 0, nil), 0)
        let bridge = try XCTUnwrap(ConsoleBridge(
            options: #"{"device_name": "Test", "gpu_cache_bytes": 0, "settings": {}}"#,
            device: device, queue: queue))
        XCTAssertNil(bridge.takeUnlock())
    }

    /// The last reference can drop off the main thread: a detached task keeps the model alive
    /// across a hop. The handle is still freed on main, and nothing traps.
    @MainActor
    func testTheLastReleaseOffTheMainThreadFreesOnMain() async throws {
        let device = try XCTUnwrap(device)
        let queue = try XCTUnwrap(queue)
        let built = await Task.detached { () -> Bool in
            let bridge = await MainActor.run {
                ConsoleBridge(
                    options: #"{"device_name": "Test", "gpu_cache_bytes": 0, "settings": {}}"#,
                    device: device, queue: queue)
            }
            return bridge != nil
        }.value
        XCTAssertTrue(built)
        // The deinit's hop to main runs once this test yields it.
        await Task.yield()
    }
}
#endif
