import SwiftUI

@main
struct AgentSwarmApp: App {
    @StateObject private var model = AppModel()

    var body: some Scene {
        WindowGroup("AgentSwarm") {
            RootView()
                .environmentObject(model)
                .frame(minWidth: 1_050, minHeight: 680)
        }
        .defaultSize(width: 1_420, height: 860)
        .windowToolbarStyle(.unified(showsTitle: false))
    }
}
