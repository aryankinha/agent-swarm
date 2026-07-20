import AgentSwarmCore
import AppKit
import SwiftUI

struct RootView: View {
    @EnvironmentObject private var model: AppModel
    @State private var columnVisibility: NavigationSplitViewVisibility = .all

    var body: some View {
        NavigationSplitView(columnVisibility: $columnVisibility) {
            SidebarView(selectProject: presentProjectPicker)
                .navigationSplitViewColumnWidth(min: 210, ideal: 240, max: 280)
        } content: {
            mainContent
                .navigationSplitViewColumnWidth(min: 560, ideal: 820)
        } detail: {
            detailContent
                .navigationSplitViewColumnWidth(min: 320, ideal: 390, max: 500)
        }
        .toolbar {
            ToolbarItemGroup(placement: .primaryAction) {
                ConnectionBadge(connection: model.connection)

                Button {
                    Task { await model.runReadyTasks() }
                } label: {
                    Label("Run Ready Tasks", systemImage: "play.fill")
                }
                .disabled(
                    model.projectURL == nil
                        || model.snapshot == nil
                        || model.isRunning
                        || !model.tasks.contains(where: { $0.status == .ready })
                )
                .help("Dispatch one bounded batch of READY tasks")

                Button {
                    Task { await model.refresh() }
                } label: {
                    Label("Refresh", systemImage: "arrow.clockwise")
                }
                .disabled(model.projectURL == nil || model.isRefreshing)
                .help("Refresh local backend state")

                Button(action: presentProjectPicker) {
                    Label("Choose Project", systemImage: "folder")
                }
                .help("Choose the only project AgentSwarm may access")
            }
        }
        .task {
            await model.restoreAndRefresh()
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(5))
                await model.refresh(silent: true)
            }
        }
        .alert(
            "AgentSwarm",
            isPresented: Binding(
                get: { model.presentedError != nil },
                set: { if !$0 { model.presentedError = nil } }
            )
        ) {
            Button("OK", role: .cancel) { model.presentedError = nil }
        } message: {
            Text(model.presentedError ?? "Unknown error")
        }
    }

    @ViewBuilder
    private var mainContent: some View {
        if model.projectURL == nil {
            ContentUnavailableView {
                Label("Choose a project", systemImage: "folder.badge.plus")
            } description: {
                Text("AgentSwarm works inside one project at a time. Folder access is saved as a security-scoped bookmark on this Mac.")
            } actions: {
                Button("Choose Project…", action: presentProjectPicker)
                    .buttonStyle(.borderedProminent)
            }
        } else if model.snapshot == nil {
            ContentUnavailableView {
                Label("Waiting for local backend", systemImage: "bolt.horizontal.circle")
            } description: {
                Text("Start AgentSwarm for the selected project on 127.0.0.1:18790, then refresh.")
            } actions: {
                Button("Refresh") {
                    Task { await model.refresh() }
                }
            }
        } else {
            switch model.section {
            case .board:
                TaskBoardView(
                    tasks: model.tasks,
                    selection: $model.selectedTaskID
                )
            case .memory:
                MemoryView(snapshot: model.snapshot!)
            }
        }
    }

    @ViewBuilder
    private var detailContent: some View {
        switch model.section {
        case .board:
            if let task = model.selectedTask {
                TaskDetailView(
                    task: task,
                    verification: model.verificationState(for: task.id)
                )
                .task(id: task.id) {
                    await model.loadVerification(for: task)
                }
            } else {
                ContentUnavailableView(
                    "Select a task",
                    systemImage: "checklist",
                    description: Text("Inspect its contract, failure reason, and verification evidence.")
                )
            }
        case .memory:
            ProjectSecurityView(projectURL: model.projectURL, health: model.health)
        }
    }

    private func presentProjectPicker() {
        let panel = NSOpenPanel()
        panel.title = "Choose the AgentSwarm project"
        panel.message = "AgentSwarm will retain access to this folder only."
        panel.prompt = "Choose Project"
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = false
        panel.resolvesAliases = true

        guard panel.runModal() == .OK, let url = panel.url else { return }
        Task { await model.selectProject(url) }
    }
}

private struct ConnectionBadge: View {
    let connection: BackendConnection

    var body: some View {
        HStack(spacing: 6) {
            Circle()
                .fill(color)
                .frame(width: 7, height: 7)
            Text(connection.label)
                .font(.caption)
                .foregroundStyle(.secondary)
        }
        .padding(.horizontal, 9)
        .padding(.vertical, 5)
        .background(.thinMaterial, in: Capsule())
        .help(helpText)
    }

    private var color: Color {
        switch connection {
        case .checking: .secondary
        case .connected: .green
        case .offline: .red
        }
    }

    private var helpText: String {
        switch connection {
        case .checking:
            "Checking http://127.0.0.1:18790"
        case let .connected(health):
            "Backend \(health.version ?? "version unknown") on loopback"
        case let .offline(error):
            error
        }
    }
}
