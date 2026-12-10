import XCTest
@testable import PunktfunkKit

final class DevicePanelTests: XCTestCase {
    /// An iPad is 264 pixels per inch and an iPad mini 326, whichever way the mini is told
    /// apart. An iPhone goes by its pixels to a point.
    func testPixelsPerInchFollowTheKindOfDevice() {
        func ppi(_ kind: DevicePanel.Kind, _ shortSide: Int, _ scale: Double, _ model: String) -> Double {
            DevicePanel.pixelsPerInch(kind: kind, shortSide: shortSide, scale: scale, model: model)
        }
        XCTAssertEqual(ppi(.pad, 2048, 2, "iPad13,8"), 264, "iPad Pro 12.9-inch")
        XCTAssertEqual(ppi(.pad, 1536, 2, "iPad7,5"), 264, "iPad, sixth generation")
        XCTAssertEqual(ppi(.pad, 1536, 2, "iPad11,1"), 326, "iPad mini 5 shares those pixels")
        XCTAssertEqual(ppi(.pad, 1488, 2, "iPad14,1"), 326, "iPad mini 6")
        XCTAssertEqual(ppi(.pad, 1488, 2, "iPad99,9"), 326, "a mini this table has not met")
        XCTAssertEqual(ppi(.phone, 828, 2, "iPhone12,1"), 326)
        XCTAssertEqual(ppi(.phone, 1179, 3, "iPhone16,1"), 460)
    }

    /// A picture filling an iPad Pro 12.9-inch is the panel's 263×197 mm. A window half as
    /// wide shows it half the size, and an upright phone counts as turned for a wide picture.
    func testThePictureSizeIsTheGlassItCovers() {
        func size(
            _ mode: (width: UInt32, height: UInt32), over covered: (width: Int, height: Int),
            ppi: Double, wholeScreen: Bool = true
        ) -> [UInt16] {
            let turned = DevicePanel.turned(covered, for: mode, wholeScreen: wholeScreen)
            let s = DevicePanel.pictureSizeMM(mode: mode, covered: turned, fit: .fit, ppi: ppi)
            return [s.width, s.height]
        }
        XCTAssertEqual(size((2732, 2048), over: (2732, 2048), ppi: 264), [263, 197])
        XCTAssertEqual(size((1366, 1024), over: (2732, 2048), ppi: 264), [263, 197], "render scale 0.5")
        XCTAssertEqual(size((2732, 2048), over: (2048, 2732), ppi: 264), [263, 197], "held upright")
        XCTAssertEqual(
            size((2732, 2048), over: (1366, 2048), ppi: 264, wholeScreen: false), [131, 99],
            "a window half the screen stays as it is")
        XCTAssertEqual(size((2266, 1488), over: (2266, 1488), ppi: 326), [177, 116], "iPad mini")
        XCTAssertEqual(size((2556, 1178), over: (1179, 2556), ppi: 460), [141, 65], "iPhone, upright")
        XCTAssertEqual(size((2732, 2048), over: (0, 0), ppi: 264), [0, 0])
        XCTAssertEqual(size((2732, 2048), over: (2732, 2048), ppi: 0), [0, 0])
    }

    /// The whole panel is turned as the picture is: with a picture that has the whole screen,
    /// and as the device is held under a window. A picture on a monitor, whose size is
    /// unknown, states no panel.
    func testTheWholePanelIsTurnedAsThePicture() {
        func size(
            _ held: (width: Int, height: Int), for mode: (width: UInt32, height: UInt32),
            ppi: Double, wholeScreen: Bool = true
        ) -> [UInt16] {
            let s = DevicePanel.panelSizeMM(
                DevicePanel.turned(held, for: mode, wholeScreen: wholeScreen), ppi: ppi)
            return [s.width, s.height]
        }
        XCTAssertEqual(size((2732, 2048), for: (2732, 2048), ppi: 264), [263, 197])
        XCTAssertEqual(size((2048, 2732), for: (2732, 2048), ppi: 264), [263, 197], "held upright")
        XCTAssertEqual(
            size((2732, 2048), for: (1366, 2048), ppi: 264, wholeScreen: false), [263, 197],
            "a window half the screen leaves the panel as it is held")
        XCTAssertEqual(size((1179, 2556), for: (2556, 1178), ppi: 460), [141, 65], "iPhone, upright")
        XCTAssertEqual(size((2732, 2048), for: (2732, 2048), ppi: 0), [0, 0])
        XCTAssertEqual(size((0, 0), for: (2732, 2048), ppi: 264), [0, 0])
        let onMonitor = PictureMM((0, 0), monitor: (263, 197))
        XCTAssertEqual([onMonitor.monitor.width, onMonitor.monitor.height], [0, 0])
    }
}
