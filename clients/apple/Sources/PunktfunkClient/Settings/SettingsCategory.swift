// SettingsView's navigation and presentation helpers: the settings categories (the iPhone, iPad
// and Apple TV sidebars) and the iPad sheet sizing for split-view pages.

import PunktfunkKit
import SwiftUI

#if os(iOS) || os(visionOS) || os(tvOS)
/// The settings groups, mirroring the macOS preference tabs. On iPad each is a sidebar row that
/// drives the detail pane; on iPhone the same list collapses to pushed sub-pages; on a TV the rows
/// head the settings screen and focus picks one. Internal (not private) so the screenshot harness
/// can open SettingsView on a specific category.
enum SettingsCategory: String, CaseIterable, Identifiable {
    // General = session/app behavior, Display = everything about the picture (resolution,
    // quality, presentation, host output), Input = touch/keyboard/mouse, which a TV has none of.
    case general, display
    #if os(iOS) || os(visionOS)
    case input
    #endif
    case audio, controllers
    #if os(tvOS)
    case quickActions
    #endif
    case about

    var id: Self { self }

    var title: LocalizedStringResource {
        switch self {
        case .general: return L10n.prefsCategoryGeneral
        case .display: return L10n.prefsCategoryDisplay
        #if os(iOS) || os(visionOS)
        case .input: return L10n.prefsCategoryInput
        #endif
        case .audio: return L10n.prefsCategoryAudio
        case .controllers: return L10n.prefsCategoryControllers
        #if os(tvOS)
        case .quickActions: return L10n.prefsCategoryQuickActions
        #endif
        case .about: return L10n.prefsCategoryAbout
        }
    }

    var symbol: String {
        switch self {
        case .general: return "gearshape"
        case .display: return "display"
        #if os(iOS) || os(visionOS)
        case .input: return "keyboard"
        #endif
        case .audio: return "speaker.wave.2"
        case .controllers: return "gamecontroller"
        #if os(tvOS)
        case .quickActions: return "dial.medium"
        #endif
        case .about: return "info.circle"
        }
    }
}
#endif

#if os(iOS) || os(visionOS)
extension View {
    /// Present a sheet of sections large on iPad and Vision Pro, so its split view has room for
    /// the sidebar beside the page: a default form sheet collapses it to the iPhone push list.
    /// No-op on iPhone and on iOS 17 (no `presentationSizing`), where the push list is right.
    @ViewBuilder
    func settingsSheetSizing() -> some View {
        let idiom = UIDevice.current.userInterfaceIdiom
        if idiom == .pad || idiom == .vision, #available(iOS 18, *) {
            presentationSizing(.page)
        } else {
            self
        }
    }
}
#endif
