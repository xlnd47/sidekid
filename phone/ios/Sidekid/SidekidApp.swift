import SwiftUI

@main
struct SidekidApp: App {
    @State private var sidekid = Sidekid()
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        WindowGroup {
            Group {
                if sidekid.pairing == nil { PairView() } else { HomeView() }
            }
            .environment(sidekid)
            .preferredColorScheme(.dark)
            .tint(.lamp)
            // The list of calls of the iPhone.
            .onContinueUserActivity("INStartCallIntent") { _ in sidekid.callBack() }
            .onChange(of: phase, initial: true) { _, now in
                switch now {
                case .active: sidekid.connect()
                // During a call the line stays open, otherwise there is no reason for it.
                case .background: sidekid.rest()
                default: break
                }
            }
        }
    }
}

extension Color {
    static let night = Color(red: 0.059, green: 0.106, blue: 0.118)
    static let card = Color(red: 0.094, green: 0.161, blue: 0.176)
    static let button = Color(red: 0.169, green: 0.255, blue: 0.275)
    static let paper = Color(red: 0.918, green: 0.949, blue: 0.941)
    static let quiet = Color(red: 0.663, green: 0.737, blue: 0.733)
    static let lamp = Color(red: 1, green: 0.796, blue: 0.278)
    static let stop = Color(red: 1, green: 0.569, blue: 0.4)
}
