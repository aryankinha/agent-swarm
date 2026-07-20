import AgentSwarmCore
import Combine
import Foundation

enum AppSection: String, CaseIterable, Identifiable {
    case board
    case memory

    var id: String { rawValue }

    var title: String {
        switch self {
        case .board: "Task board"
        case .memory: "Memory & vision"
        }
    }

    var symbol: String {
        switch self {
        case .board: "rectangle.3.group"
        case .memory: "doc.text.magnifyingglass"
        }
    }
}

enum BackendConnection: Equatable {
    case checking
    case connected(BackendHealth)
    case offline(String)

    var label: String {
        switch self {
        case .checking: "Checking local service"
        case .connected: "Local service connected"
        case .offline: "Local service offline"
        }
    }
}

enum VerificationState: Equatable {
    case notRequested
    case loading
    case available(VerificationReport)
    case unavailable
    case failed(String)
}

@MainActor
final class AppModel: ObservableObject {
    @Published var section: AppSection = .board
    @Published private(set) var projectURL: URL?
    @Published private(set) var snapshot: ProjectSnapshot?
    @Published private(set) var connection: BackendConnection = .checking
    @Published private(set) var isRefreshing = false
    @Published private(set) var isRunning = false
    @Published var selectedTaskID: String?
    @Published private(set) var verification: [String: VerificationState] = [:]
    @Published var presentedError: String?

    private let backend: any BackendServing
    private let bookmarks: ProjectBookmarkStore
    private var securityScopedURL: URL?
    private var securityScopeStarted = false
    private var didRestore = false
    private var projectGeneration: UInt64 = 0
    private var refreshSequence: UInt64 = 0
    private var refreshingProject: URL?
    private var runSequence: UInt64 = 0
    private var verificationSequence: UInt64 = 0
    private var verificationRequests: [String: UInt64] = [:]

    init(
        backend: (any BackendServing)? = nil,
        bookmarks: ProjectBookmarkStore = ProjectBookmarkStore()
    ) {
        self.backend = backend ?? (try! BackendClient())
        self.bookmarks = bookmarks
    }

    var tasks: [SwarmTask] {
        snapshot?.tasks ?? []
    }

    var selectedTask: SwarmTask? {
        guard let selectedTaskID else { return nil }
        return tasks.first { $0.id == selectedTaskID }
    }

    var health: BackendHealth? {
        guard case let .connected(health) = connection else { return nil }
        return health
    }

    func restoreAndRefresh() async {
        guard !didRestore else { return }
        didRestore = true
        do {
            if let url = try bookmarks.restore() {
                try activate(url, persist: false)
            }
        } catch {
            bookmarks.clear()
            presentedError = error.localizedDescription
        }
        await refresh(silent: true)
    }

    func selectProject(_ url: URL) async {
        do {
            try activate(url, persist: true)
            await refresh(silent: false)
        } catch {
            presentedError = error.localizedDescription
        }
    }

    func forgetProject() {
        projectGeneration &+= 1
        refreshSequence &+= 1
        runSequence &+= 1
        releaseSecurityScope()
        bookmarks.clear()
        projectURL = nil
        snapshot = nil
        selectedTaskID = nil
        verification = [:]
        connection = .checking
        isRefreshing = false
        refreshingProject = nil
        isRunning = false
        verificationRequests = [:]
    }

    func refresh(
        silent: Bool = false,
        reloadSelectedVerification: Bool = false
    ) async {
        guard let projectURL else {
            connection = .checking
            return
        }
        if isRefreshing,
           let refreshingProject,
           Self.sameProject(refreshingProject, projectURL),
           !reloadSelectedVerification
        {
            return
        }

        let generation = projectGeneration
        refreshSequence &+= 1
        let sequence = refreshSequence
        isRefreshing = true
        refreshingProject = projectURL
        defer {
            if sequence == refreshSequence {
                isRefreshing = false
                refreshingProject = nil
            }
        }

        do {
            async let health = backend.health()
            async let state = backend.snapshot(projectRoot: projectURL)
            let (resolvedHealth, resolvedState) = try await (health, state)
            guard generation == projectGeneration,
                  sequence == refreshSequence,
                  self.projectURL.map({ Self.sameProject($0, projectURL) }) == true
            else {
                return
            }
            guard ProjectIdentity.matches(
                selectedProject: projectURL,
                backendRoot: resolvedState.root
            ) else {
                throw BackendClientError.invalidPayload(
                    "The local service is attached to \(resolvedState.root), not the selected project. Restart agentswarm serve with --project \(projectURL.path)."
                )
            }

            var previousTasks: [String: SwarmTask] = [:]
            for task in snapshot?.tasks ?? [] {
                previousTasks[task.id] = task
            }
            let currentTaskIDs = Set(resolvedState.tasks.map(\.id))
            var verificationReloads = Set(
                resolvedState.tasks.compactMap { task in
                    previousTasks[task.id] == task ? nil : task.id
                }
            )
            if reloadSelectedVerification,
               let selectedTaskID,
               currentTaskIDs.contains(selectedTaskID)
            {
                verificationReloads.insert(selectedTaskID)
            }
            verification = verification.filter { taskID, _ in
                currentTaskIDs.contains(taskID) && !verificationReloads.contains(taskID)
            }
            verificationRequests = verificationRequests.filter { taskID, _ in
                currentTaskIDs.contains(taskID) && !verificationReloads.contains(taskID)
            }

            connection = .connected(resolvedHealth)
            snapshot = resolvedState

            if let selectedTaskID,
               !resolvedState.tasks.contains(where: { $0.id == selectedTaskID })
            {
                self.selectedTaskID = nil
            }

            if let selectedTaskID,
               verificationReloads.contains(selectedTaskID),
               let selectedTask = resolvedState.tasks.first(where: { $0.id == selectedTaskID })
            {
                await loadVerification(for: selectedTask)
            }
        } catch {
            guard generation == projectGeneration,
                  sequence == refreshSequence,
                  self.projectURL.map({ Self.sameProject($0, projectURL) }) == true
            else {
                return
            }
            connection = .offline(error.localizedDescription)
            if !silent {
                presentedError = error.localizedDescription
            }
        }
    }

    func loadVerification(for task: SwarmTask) async {
        guard let projectURL else { return }
        if case .loading = verification[task.id] { return }
        let generation = projectGeneration
        verificationSequence &+= 1
        let sequence = verificationSequence
        verificationRequests[task.id] = sequence
        verification[task.id] = .loading
        do {
            let report = try await backend.verification(taskID: task.id, projectRoot: projectURL)
            guard generation == projectGeneration,
                  self.projectURL.map({ Self.sameProject($0, projectURL) }) == true,
                  verificationRequests[task.id] == sequence,
                  snapshot?.tasks.first(where: { $0.id == task.id }) == task
            else {
                return
            }
            if let report {
                guard report.taskId == task.id else {
                    throw BackendClientError.invalidPayload(
                        "Verification response identified task \(report.taskId), not requested task \(task.id)."
                    )
                }
                verification[task.id] = .available(report)
            } else {
                verification[task.id] = .unavailable
            }
        } catch {
            guard generation == projectGeneration,
                  self.projectURL.map({ Self.sameProject($0, projectURL) }) == true,
                  verificationRequests[task.id] == sequence,
                  snapshot?.tasks.first(where: { $0.id == task.id }) == task
            else {
                return
            }
            verification[task.id] = .failed(error.localizedDescription)
        }
    }

    func runReadyTasks() async {
        guard let projectURL, !isRunning else { return }
        let generation = projectGeneration
        runSequence &+= 1
        let sequence = runSequence
        isRunning = true
        defer {
            if sequence == runSequence {
                isRunning = false
            }
        }
        do {
            let summary = try await backend.runOnce(projectRoot: projectURL)
            guard generation == projectGeneration,
                  sequence == runSequence,
                  self.projectURL.map({ Self.sameProject($0, projectURL) }) == true
            else {
                return
            }
            await refresh(silent: true, reloadSelectedVerification: true)
            guard generation == projectGeneration,
                  sequence == runSequence,
                  self.projectURL.map({ Self.sameProject($0, projectURL) }) == true
            else {
                return
            }
            if summary.failed > 0 {
                presentedError = "The batch completed with \(summary.failed) failed task(s). Inspect their evidence before retrying."
            }
        } catch {
            guard generation == projectGeneration,
                  sequence == runSequence,
                  self.projectURL.map({ Self.sameProject($0, projectURL) }) == true
            else {
                return
            }
            presentedError = error.localizedDescription
        }
    }

    func verificationState(for taskID: String) -> VerificationState {
        verification[taskID] ?? .notRequested
    }

    func activate(_ url: URL, persist: Bool) throws {
        let standardized = url.standardizedFileURL
        let newScopeStarted = standardized.startAccessingSecurityScopedResource()
        do {
            let values = try standardized.resourceValues(forKeys: [.isDirectoryKey])
            guard values.isDirectory == true else {
                throw ProjectBookmarkError.notDirectory
            }
            if persist {
                try bookmarks.save(standardized)
            }
        } catch {
            if newScopeStarted {
                standardized.stopAccessingSecurityScopedResource()
            }
            throw error
        }

        projectGeneration &+= 1
        refreshSequence &+= 1
        runSequence &+= 1
        isRefreshing = false
        refreshingProject = nil
        isRunning = false
        releaseSecurityScope()
        securityScopeStarted = newScopeStarted
        securityScopedURL = standardized
        projectURL = standardized
        snapshot = nil
        selectedTaskID = nil
        verification = [:]
        verificationRequests = [:]
    }

    private static func sameProject(_ left: URL, _ right: URL) -> Bool {
        left.standardizedFileURL.resolvingSymlinksInPath().path
            == right.standardizedFileURL.resolvingSymlinksInPath().path
    }

    private func releaseSecurityScope() {
        if securityScopeStarted {
            securityScopedURL?.stopAccessingSecurityScopedResource()
        }
        securityScopedURL = nil
        securityScopeStarted = false
    }
}
